use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashSet};
use std::fs::{self, Metadata, ReadDir};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::error::{AppError, Result};
use crate::platform::MountTable;

#[derive(Debug, Eq, PartialEq)]
pub struct Entry {
    pub disk_bytes: u64,
    pub path: PathBuf,
}

impl Ord for Entry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.disk_bytes
            .cmp(&other.disk_bytes)
            .then_with(|| other.path.cmp(&self.path))
    }
}

impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub fn largest(root: &Path, device: u64, mounts: &MountTable, count: usize) -> Result<Vec<Entry>> {
    if let Some(mount) = mounts.nested_mountpoints(root).next() {
        return Err(AppError::operation(format!(
            "rm: refusing largest-entry cleanup: nested mount {mount:?}; no entries deleted"
        )));
    }
    let mut selected = BinaryHeap::new();
    let mut scratch = Scratch::default();
    for entry in fs::read_dir(root).map_err(|error| scan_error(root, error))? {
        let entry = entry.map_err(|error| scan_error(root, error))?;
        if matches!(
            entry.file_name().to_str(),
            Some(".trash.lock" | ".trash-root")
        ) {
            continue;
        }
        let path = entry.path();
        let metadata = entry.metadata().map_err(|error| scan_error(&path, error))?;
        let disk_bytes = measure(&path, metadata, device, mounts, &mut scratch)?;
        retain_largest(&mut selected, Entry { disk_bytes, path }, count);
    }
    let mut selected = selected
        .into_iter()
        .map(|entry| entry.0)
        .collect::<Vec<_>>();
    selected.sort_unstable_by(|a, b| b.cmp(a));
    Ok(selected)
}

fn retain_largest(selected: &mut BinaryHeap<Reverse<Entry>>, entry: Entry, count: usize) {
    if selected.len() < count {
        selected.push(Reverse(entry));
    } else if let Some(mut smallest) = selected.peek_mut() {
        if entry > smallest.0 {
            *smallest = Reverse(entry);
        }
    }
}

#[derive(Default)]
struct Scratch {
    hardlinks: HashSet<(u64, u64)>,
    stack: Vec<(PathBuf, ReadDir)>,
}

impl Scratch {
    fn reset(&mut self) {
        self.stack.clear();
        // Clearing a huge hash table repeatedly is expensive; only retain modest tables.
        if self.hardlinks.capacity() > 16 * 1024 {
            self.hardlinks = HashSet::new();
        } else {
            self.hardlinks.clear();
        }
    }
}

fn measure(
    path: &Path,
    metadata: Metadata,
    device: u64,
    mounts: &MountTable,
    scratch: &mut Scratch,
) -> Result<u64> {
    scratch.reset();
    let mut bytes = 0_u64;
    let hardlinks = &mut scratch.hardlinks;
    let stack = &mut scratch.stack;
    let mut visit = |path: &Path, metadata: Metadata| -> Result<Option<ReadDir>> {
        if metadata.dev() != device || mounts.is_known_mountpoint(path) {
            return Err(AppError::operation(format!(
                "rm: refusing largest-entry cleanup: nested filesystem at {path:?}; no entries deleted"
            )));
        }
        if metadata.is_dir()
            || metadata.nlink() <= 1
            || hardlinks.insert((metadata.dev(), metadata.ino()))
        {
            bytes = metadata
                .blocks()
                .checked_mul(512)
                .and_then(|size| bytes.checked_add(size))
                .ok_or_else(|| {
                    AppError::operation(format!("rm: disk size overflow at {path:?}"))
                })?;
        }
        if metadata.is_dir() {
            fs::read_dir(path)
                .map(Some)
                .map_err(|error| scan_error(path, error))
        } else {
            Ok(None)
        }
    };
    if let Some(entries) = visit(path, metadata)? {
        stack.push((path.to_owned(), entries));
    }
    // Walk only the current branch. Never open file contents or follow symlinks.
    while let Some((parent, entries)) = stack.last_mut() {
        let Some(entry) = entries.next() else {
            stack.pop();
            continue;
        };
        let entry = entry.map_err(|error| scan_error(parent, error))?;
        let path = entry.path();
        let metadata = entry.metadata().map_err(|error| scan_error(&path, error))?;
        if let Some(entries) = visit(&path, metadata)? {
            stack.push((path, entries));
        }
    }
    Ok(bytes)
}

fn scan_error(path: &Path, error: io::Error) -> AppError {
    AppError::operation(format!(
        "rm: cannot size trash entry {path:?}: {error}; no entries deleted"
    ))
}

#[cfg(test)]
mod tests {
    use super::{Entry, Scratch, measure, retain_largest};
    use std::collections::BinaryHeap;
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;

    #[test]
    fn reused_sizing_scratch_resets_hardlinks_for_each_candidate() {
        let dir = std::env::temp_dir().join(format!("trash-sizing-test-{}", std::process::id()));
        let a = dir.join("a");
        let b = dir.join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(a.join("file"), b"shared data").unwrap();
        fs::hard_link(a.join("file"), a.join("duplicate")).unwrap();
        fs::hard_link(a.join("file"), b.join("file")).unwrap();
        let file_bytes = fs::metadata(a.join("file")).unwrap().blocks() * 512;
        let mounts = crate::platform::MountTable::load().unwrap();
        let mut scratch = Scratch::default();
        for path in [&a, &b, &a] {
            let metadata = fs::symlink_metadata(path).unwrap();
            let expected = metadata.blocks() * 512 + file_bytes;
            let device = metadata.dev();
            assert_eq!(
                measure(path, metadata, device, &mounts, &mut scratch).unwrap(),
                expected
            );
            assert!(scratch.stack.is_empty());
            assert_eq!(scratch.hardlinks.len(), 1);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sizing_scratch_discards_oversized_retained_hash_tables() {
        let mut scratch = Scratch::default();
        scratch.hardlinks.insert((1, 2));
        let capacity = scratch.hardlinks.capacity();
        scratch.reset();
        assert!(scratch.hardlinks.is_empty());
        assert_eq!(scratch.hardlinks.capacity(), capacity);
        scratch.hardlinks.reserve(32 * 1024);
        scratch.reset();
        assert_eq!(scratch.hardlinks.capacity(), 0);
    }

    #[test]
    fn bounded_heap_matches_full_sort_for_every_count_and_scan_order() {
        for count in [1, 2, 10, 100, usize::MAX] {
            for reverse in [false, true] {
                let indexes = (0..100).map(|i| if reverse { 99 - i } else { i });
                let mut expected = Vec::new();
                let mut heap = BinaryHeap::new();
                for i in indexes {
                    let entry = || Entry {
                        disk_bytes: (i * 37) % 23,
                        path: PathBuf::from(format!("/trash/{i:03}")),
                    };
                    expected.push(entry());
                    retain_largest(&mut heap, entry(), count);
                    assert!(heap.len() <= count);
                }
                expected.sort_unstable_by(|a, b| b.cmp(a));
                expected.truncate(count);
                let mut actual = heap.into_iter().map(|entry| entry.0).collect::<Vec<_>>();
                actual.sort_unstable_by(|a, b| b.cmp(a));
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn equal_sizes_prefer_lexically_smaller_paths() {
        let mut heap = BinaryHeap::new();
        for path in ["c", "a", "b"] {
            retain_largest(
                &mut heap,
                Entry {
                    disk_bytes: 1,
                    path: path.into(),
                },
                1,
            );
        }
        assert_eq!(heap.pop().unwrap().0.path, PathBuf::from("a"));
    }
}
