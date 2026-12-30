mod recovery;

use fsx::delete::{Directory, worker_budget};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::thread;

pub const DELETE_BATCH_SIZE: usize = 4_096;

// Only whole-root cleanup supplies disjoint siblings. Arbitrary path lists
// can contain overlapping ancestors and must keep their sequential ordering.
pub fn remove_siblings<'a>(
    root: &Path,
    names: impl Iterator<Item = &'a OsStr> + Send,
    count: usize,
) -> bool {
    if count == 0 {
        return true;
    }
    let budget = worker_budget(root);
    // Use one level of concurrency: broad roots distribute batches, while
    // small selections share a single pool across their subtrees.
    let workers = if count >= budget * 1024 { budget } else { 1 };
    let Ok(anchor) = Directory::open(root) else {
        return false;
    };
    remove_siblings_with(root, names, count, workers, |paths| {
        remove_paths_with(paths, |batch| {
            native(root, &anchor, batch, budget / workers, true)
        })
    })
}

fn remove_siblings_with<'a>(
    root: &Path,
    names: impl Iterator<Item = &'a OsStr> + Send,
    count: usize,
    workers: usize,
    remove: impl Fn(&[PathBuf]) -> bool + Sync,
) -> bool {
    let batch_size = count.div_ceil(workers).min(DELETE_BATCH_SIZE);
    let pending = Mutex::new(Some(names));
    let worker = || {
        let mut paths = Vec::with_capacity(batch_size);
        loop {
            let mut len = 0;
            {
                let mut pending = pending.lock().unwrap();
                let Some(names) = pending.as_mut() else {
                    return;
                };
                for name in names.take(batch_size) {
                    if paths.len() == len {
                        paths.push(PathBuf::new());
                    }
                    let path = &mut paths[len];
                    path.clear();
                    path.push(root);
                    path.push(name);
                    len += 1;
                }
            }
            if len == 0 {
                return;
            }
            if !remove(&paths[..len]) {
                // Let in-flight batches finish, but stop issuing new ones.
                *pending.lock().unwrap() = None;
                return;
            }
        }
    };
    thread::scope(|scope| {
        for _ in 1..workers {
            if thread::Builder::new().spawn_scoped(scope, worker).is_err() {
                break;
            }
        }
        worker();
    });
    pending.into_inner().unwrap().is_some()
}

pub fn remove_paths(paths: &[PathBuf]) -> bool {
    remove_paths_with(paths, remove_batch)
}

pub fn clean_paths(root: &Path, paths: &[PathBuf]) -> bool {
    let Ok(anchor) = Directory::open(root) else {
        return false;
    };
    let budget = worker_budget(root);
    // Exact operands can overlap. Never schedule them against one another.
    let mut ok = true;
    for path in paths {
        ok &= native(root, &anchor, std::slice::from_ref(path), budget, true);
    }
    ok
}

pub fn remove_path_iter(root: &Path, paths: impl IntoIterator<Item = PathBuf>) -> bool {
    let Ok(anchor) = Directory::open(root) else {
        return false;
    };
    let budget = worker_budget(root);
    remove_path_iter_with(paths, |batch| native(root, &anchor, batch, budget, false))
}

fn native(
    root: &Path,
    anchor: &Directory,
    batch: &[PathBuf],
    budget: usize,
    recover: bool,
) -> bool {
    let Ok(relative) = batch
        .iter()
        .map(|path| path.strip_prefix(root))
        .collect::<Result<Vec<_>, _>>()
    else {
        return false;
    };
    match anchor.remove_disjoint(relative, budget) {
        Ok(()) => true,
        Err(error) => {
            if recover && error.kind() == std::io::ErrorKind::PermissionDenied {
                match recovery::retry(root, batch) {
                    Ok(Some(success)) => return success,
                    Ok(None) => {}
                    Err(e) => eprintln!("rm: permission recovery failed: {e}"),
                }
            }
            eprintln!("rm: cannot remove entries under {root:?}: {error}");
            false
        }
    }
}

fn deletion(batch: &[PathBuf]) -> Command {
    deletion_with(Command::new("/bin/rm"), batch)
}

fn deletion_with(mut command: Command, batch: &[PathBuf]) -> Command {
    command.args(["--one-file-system", "-rf", "--"]).args(batch);
    command
}

fn remove_batch(batch: &[PathBuf]) -> bool {
    deletion(batch)
        .status()
        .is_ok_and(|status| status.success())
}

fn remove_path_iter_with(
    paths: impl IntoIterator<Item = PathBuf>,
    mut remove_batch: impl FnMut(&[PathBuf]) -> bool,
) -> bool {
    let mut succeeded = true;
    let byte_budget = argument_byte_budget();
    let mut batch = Vec::with_capacity(DELETE_BATCH_SIZE);
    let mut bytes = 128;
    for path in paths {
        let path_bytes = path.as_os_str().as_encoded_bytes().len() + 1;
        if !batch.is_empty()
            && (batch.len() == DELETE_BATCH_SIZE || bytes + path_bytes > byte_budget)
        {
            succeeded &= remove_batch(&batch);
            batch.clear();
            bytes = 128;
        }
        bytes += path_bytes;
        batch.push(path);
    }
    if !batch.is_empty() {
        succeeded &= remove_batch(&batch);
    }
    succeeded
}

fn remove_paths_with(paths: &[PathBuf], mut remove_batch: impl FnMut(&[PathBuf]) -> bool) -> bool {
    let mut succeeded = true;
    let byte_budget = argument_byte_budget();
    let mut start = 0;
    while start < paths.len() {
        let mut end = start;
        let mut bytes = 128;
        while end < paths.len() && end - start < DELETE_BATCH_SIZE {
            let path_bytes = paths[end].as_os_str().as_encoded_bytes().len() + 1;
            if end > start && bytes + path_bytes > byte_budget {
                break;
            }
            bytes += path_bytes;
            end += 1;
        }
        let batch = &paths[start..end];
        succeeded &= remove_batch(batch);
        start = end;
    }
    succeeded
}

fn argument_byte_budget() -> usize {
    // Reserve at least half of ARG_MAX for the inherited environment and command
    // overhead, and cap batches to keep memory and deletion latency predictable.
    // SAFETY: sysconf has no pointer arguments and _SC_ARG_MAX is a valid selector.
    let arg_max = unsafe { libc::sysconf(libc::_SC_ARG_MAX) };
    if arg_max > 0 {
        (arg_max as usize / 2).clamp(32 * 1024, 1024 * 1024)
    } else {
        64 * 1024
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use super::{
        DELETE_BATCH_SIZE, argument_byte_budget, remove_path_iter_with, remove_paths_with,
        remove_siblings_with,
    };

    #[test]
    fn parallel_batches_cover_each_sibling_once_including_partial_tail() {
        let root = Path::new("/trash");
        let names: Vec<_> = (0..DELETE_BATCH_SIZE * 5 + 1)
            .map(|i| OsString::from(format!("entry-{i}")))
            .collect();
        let seen = Mutex::new(Vec::new());
        assert!(remove_siblings_with(
            root,
            names.iter().map(OsString::as_os_str),
            names.len(),
            4,
            |batch| {
                assert!((1..=DELETE_BATCH_SIZE).contains(&batch.len()));
                seen.lock().unwrap().extend_from_slice(batch);
                true
            }
        ));
        let mut seen = seen.into_inner().unwrap();
        let mut expected: Vec<_> = names.iter().map(|name| root.join(name)).collect();
        seen.sort_unstable();
        expected.sort_unstable();
        assert_eq!(seen, expected);
    }

    #[test]
    fn failing_workers_stop_taking_batches_and_report_failure() {
        let count = DELETE_BATCH_SIZE * 8;
        let calls = Mutex::new(0);
        let name = OsString::from("sample");
        let names = std::iter::repeat_n(name.as_os_str(), count);
        assert!(!remove_siblings_with(
            Path::new("/trash"),
            names,
            count,
            4,
            |_| {
                *calls.lock().unwrap() += 1;
                false
            }
        ));
        assert!((1..=4).contains(&calls.into_inner().unwrap()));
    }

    #[test]
    fn iterator_gateway_preserves_slice_batches_and_continues_after_failure() {
        for length in [0, 1, DELETE_BATCH_SIZE, DELETE_BATCH_SIZE + 1] {
            let paths = (0..length)
                .map(|index| PathBuf::from(format!("/trash/{index}-{}", "x".repeat(250))))
                .collect::<Vec<_>>();
            let mut expected = Vec::new();
            let expected_status = remove_paths_with(&paths, |batch| {
                expected.push(batch.to_vec());
                expected.len() != 1
            });
            let mut actual = Vec::new();
            let actual_status = remove_path_iter_with(paths, |batch| {
                actual.push(batch.to_vec());
                actual.len() != 1
            });
            assert_eq!(actual_status, expected_status);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn iterator_gateway_keeps_oversized_single_paths_and_byte_boundaries() {
        let paths = (0..8)
            .map(|index| PathBuf::from(format!("{}-{index}", "x".repeat(200_000))))
            .collect::<Vec<_>>();
        let mut expected = Vec::new();
        assert!(remove_paths_with(&paths, |batch| {
            expected.push(batch.to_vec());
            true
        }));
        let mut actual = Vec::new();
        assert!(remove_path_iter_with(paths, |batch| {
            actual.push(batch.to_vec());
            true
        }));
        assert_eq!(actual, expected);
        assert!(actual.len() > 1);
    }

    #[test]
    fn deletion_budget_leaves_argument_headroom() {
        assert!(argument_byte_budget() >= 32 * 1024);
        assert!(argument_byte_budget() <= 1024 * 1024);
    }

    #[test]
    fn partial_batch_failures_are_reported_after_all_batches_run() {
        let paths = (0..DELETE_BATCH_SIZE + 1)
            .map(|index| PathBuf::from(format!("item-{index}")))
            .collect::<Vec<_>>();
        let mut batch_sizes = Vec::new();
        let succeeded = remove_paths_with(&paths, |batch| {
            batch_sizes.push(batch.len());
            batch_sizes.len() != 1
        });
        assert!(!succeeded);
        assert_eq!(batch_sizes, [DELETE_BATCH_SIZE, 1]);
    }

    #[test]
    fn argument_bytes_split_batches_before_path_count_limit() {
        let long_component = "x".repeat(200_000);
        let paths = (0..8)
            .map(|index| PathBuf::from(format!("{long_component}-{index}")))
            .collect::<Vec<_>>();
        let mut batches = 0;
        assert!(remove_paths_with(&paths, |_| {
            batches += 1;
            true
        }));
        assert!(batches > 1);
    }
}
