use fsx::MetadataSnapshot;
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, Metadata};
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
    mounts: Option<&'a MountTable>,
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
        // Bind mounts can share st_dev. Only skip exact-path lookups when
        // the same fresh table proves there are no nested mountpoints.
        mounts: mounts.nested_mountpoints(root).next().map(|_| mounts),
        device: root_metadata.dev(),
        hardlinks: HashSet::new(),
        warnings: Vec::new(),
    };
    let mut groups = BTreeMap::<Option<String>, Counts>::new();
    let mut metadata_reader = attribution::MetadataReader::default();
    let mut stack = Vec::new();
    groups.insert(None, Counts::default());
    let mut overhead = Counts::default();
    scanner.measure(
        &fsx::metadata_snapshot(&root_metadata),
        Scope::Scaffold,
        &mut overhead,
    );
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
        if scanner.is_nested_mount(&path, &fsx::metadata_snapshot(&metadata)) {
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
            scanner.measure(
                &fsx::metadata_snapshot(&metadata),
                Scope::Scaffold,
                &mut overhead,
            );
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
        stack: &mut Vec<(PathBuf, Scope)>,
    ) {
        debug_assert!(stack.is_empty());
        self.measure(&fsx::metadata_snapshot(&metadata), scope, counts);
        if !metadata.is_dir() {
            return;
        }
        stack.push((path, scope));
        let Ok(()) = fsx::scan::walk::walk_scoped::<_, std::convert::Infallible>(
            stack,
            |path, parent, result| {
                let metadata = match result {
                    Ok(m) => m,
                    Err(e) => {
                        self.error(path, &e, counts);
                        return Ok(None);
                    }
                };
                if self.is_nested_mount(path, &metadata) {
                    counts.skipped_mounts += 1;
                    return Ok(None);
                }
                let scaffold = matches!(parent, Scope::Run)
                    && match path.file_name().and_then(|name| name.to_str()) {
                        Some("payload") => metadata.kind.is_dir(),
                        Some("metadata.json" | "items.jsonl") => metadata.kind.is_file(),
                        _ => false,
                    };
                let scope = if scaffold {
                    Scope::Scaffold
                } else {
                    Scope::Content
                };
                self.measure(&metadata, scope, counts);
                Ok(Some(scope))
            },
        );
    }

    fn is_nested_mount(&self, path: &Path, metadata: &MetadataSnapshot) -> bool {
        metadata.kind != fsx::EntryKind::Symlink
            && (metadata.device != Some(self.device)
                || self
                    .mounts
                    .is_some_and(|table| table.is_known_mountpoint(path)))
    }

    fn measure(&mut self, metadata: &MetadataSnapshot, scope: Scope, counts: &mut Counts) {
        if matches!(scope, Scope::Content) {
            match metadata.kind {
                fsx::EntryKind::File => counts.files += 1,
                fsx::EntryKind::Directory => counts.folders += 1,
                fsx::EntryKind::Symlink => counts.symlinks += 1,
                fsx::EntryKind::Other => counts.other += 1,
            }
        }
        if metadata.charge_once(&mut self.hardlinks) {
            counts.apparent_bytes += metadata.logical_size;
            counts.disk_bytes += metadata.allocated_size;
        }
    }

    fn error(&mut self, path: &Path, error: &io::Error, counts: &mut Counts) {
        counts.errors += 1;
        if self.warnings.len() < 10 {
            self.warnings.push(format!("{}: {error}", path.display()));
        }
    }
}
