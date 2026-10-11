use std::collections::{BTreeMap, HashSet};
use std::fs::{self, Metadata, ReadDir};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::attribution;
use crate::platform::MountTable;
use crate::trash::read_lock;

#[derive(Debug, Default, Serialize)]
pub struct Counts {
    pub entries: u64,
    pub files: u64,
    pub folders: u64,
    pub symlinks: u64,
    pub other: u64,
    pub apparent_bytes: u64,
    pub disk_bytes: u64,
    pub errors: u64,
    pub skipped_mounts: u64,
}

impl Counts {
    fn add(&mut self, other: &Self) {
        self.entries += other.entries;
        self.files += other.files;
        self.folders += other.folders;
        self.symlinks += other.symlinks;
        self.other += other.other;
        self.apparent_bytes += other.apparent_bytes;
        self.disk_bytes += other.disk_bytes;
        self.errors += other.errors;
        self.skipped_mounts += other.skipped_mounts;
    }
}

#[derive(Debug, Serialize)]
pub struct Group {
    pub application: Option<String>,
    #[serde(flatten)]
    pub counts: Counts,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub root: String,
    pub complete: bool,
    pub applications: Vec<Group>,
    pub overhead: Counts,
    pub total: Counts,
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy)]
enum Scope {
    Content,
    Run,
    Scaffold,
}

struct Scanner<'a> {
    mounts: &'a MountTable,
    device: u64,
    hardlinks: HashSet<(u64, u64)>,
    warnings: Vec<String>,
}

pub fn scan(root: &Path, mounts: &MountTable) -> io::Result<Report> {
    let root_metadata = fs::symlink_metadata(root)?;
    if !root_metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "root must be a real directory",
        ));
    }
    let _lock = read_lock(root)?;
    let mut scanner = Scanner {
        mounts,
        device: root_metadata.dev(),
        hardlinks: HashSet::new(),
        warnings: Vec::new(),
    };
    let mut groups = BTreeMap::<Option<String>, Counts>::new();
    let mut metadata_reader = attribution::MetadataReader::default();
    let mut stack = Vec::new();
    groups.insert(None, Counts::default());
    let mut overhead = Counts::default();
    scanner.measure(&root_metadata, Scope::Scaffold, &mut overhead);
    for entry in fs::read_dir(root)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                scanner.error(root, &error, &mut overhead);
                continue;
            }
        };
        let path = entry.path();
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                let counts = groups.entry(None).or_default();
                counts.entries += 1;
                scanner.error(&path, &error, counts);
                continue;
            }
        };
        if scanner.is_nested_mount(&path, &metadata) {
            let counts = groups.entry(None).or_default();
            counts.entries += 1;
            counts.skipped_mounts += 1;
            continue;
        }
        if metadata.is_file()
            && matches!(
                entry.file_name().to_str(),
                Some(".trash.lock" | ".trash-root")
            )
        {
            scanner.measure(&metadata, Scope::Scaffold, &mut overhead);
            continue;
        }
        let attribution = if metadata.is_dir() {
            metadata_reader.inspect(&path, mounts)
        } else {
            attribution::Attribution {
                application: None,
                managed: false,
            }
        };
        let counts = groups.entry(attribution.application).or_default();
        counts.entries += 1;
        let scope = if attribution.managed {
            Scope::Run
        } else {
            Scope::Content
        };
        scanner.walk(path, metadata, scope, counts, &mut stack);
    }
    let mut total = Counts::default();
    total.add(&overhead);
    let mut applications = groups
        .into_iter()
        .map(|(application, counts)| {
            total.add(&counts);
            Group {
                application,
                counts,
            }
        })
        .collect::<Vec<_>>();
    applications.sort_by(|a, b| {
        b.counts
            .disk_bytes
            .cmp(&a.counts.disk_bytes)
            .then(a.application.cmp(&b.application))
    });
    Ok(Report {
        root: root.to_string_lossy().into_owned(),
        complete: total.errors == 0,
        applications,
        overhead,
        total,
        warnings: scanner.warnings,
    })
}

impl Scanner<'_> {
    fn walk(
        &mut self,
        path: PathBuf,
        metadata: Metadata,
        scope: Scope,
        counts: &mut Counts,
        stack: &mut Vec<(ReadDir, Scope, PathBuf)>,
    ) {
        debug_assert!(stack.is_empty());
        if let Some(entries) = self.visit(&path, &metadata, scope, counts) {
            stack.push((entries, scope, path));
        }
        // Retain only the directory iterators on the current branch, not every path.
        while let Some((entries, parent_scope, parent_path)) = stack.last_mut() {
            let Some(entry) = entries.next() else {
                stack.pop();
                continue;
            };
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    self.error(parent_path, &error, counts);
                    continue;
                }
            };
            let path = entry.path();
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error) => {
                    self.error(&path, &error, counts);
                    continue;
                }
            };
            let scaffold = matches!(parent_scope, Scope::Run)
                && ((entry.file_name() == "payload" && metadata.is_dir())
                    || (metadata.is_file()
                        && matches!(
                            entry.file_name().to_str(),
                            Some("metadata.json" | "items.jsonl")
                        )));
            let scope = if scaffold {
                Scope::Scaffold
            } else {
                Scope::Content
            };
            if let Some(entries) = self.visit(&path, &metadata, scope, counts) {
                stack.push((entries, scope, path));
            }
        }
    }

    fn visit(
        &mut self,
        path: &Path,
        metadata: &Metadata,
        scope: Scope,
        counts: &mut Counts,
    ) -> Option<ReadDir> {
        if self.is_nested_mount(path, metadata) {
            counts.skipped_mounts += 1;
            return None;
        }
        self.measure(metadata, scope, counts);
        if !metadata.is_dir() {
            return None;
        }
        match fs::read_dir(path) {
            Ok(entries) => Some(entries),
            Err(error) => {
                self.error(path, &error, counts);
                None
            }
        }
    }

    fn is_nested_mount(&self, path: &Path, metadata: &Metadata) -> bool {
        !metadata.file_type().is_symlink()
            && (metadata.dev() != self.device || self.mounts.is_known_mountpoint(path))
    }

    fn measure(&mut self, metadata: &Metadata, scope: Scope, counts: &mut Counts) {
        if matches!(scope, Scope::Content) {
            if metadata.is_file() {
                counts.files += 1;
            } else if metadata.is_dir() {
                counts.folders += 1;
            } else if metadata.file_type().is_symlink() {
                counts.symlinks += 1;
            } else {
                counts.other += 1;
            }
        }
        // Count every directory entry, but charge multiply-linked data only once.
        if !metadata.is_dir()
            && metadata.nlink() > 1
            && !self.hardlinks.insert((metadata.dev(), metadata.ino()))
        {
            return;
        }
        counts.apparent_bytes += metadata.len();
        counts.disk_bytes += metadata.blocks() * 512;
    }

    fn error(&mut self, path: &Path, error: &io::Error, counts: &mut Counts) {
        counts.errors += 1;
        if self.warnings.len() < 10 {
            self.warnings.push(format!("{}: {error}", path.display()));
        }
    }
}
