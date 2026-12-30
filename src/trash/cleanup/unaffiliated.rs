use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;

use crate::attribution;
use crate::config::Config;
use crate::error::{AppError, Result};
use crate::permanent;
use crate::platform::MountTable;
use crate::ui;

use super::super::locking::{LockMode, TrashLock};
use super::super::root;

pub fn clean_unaffiliated(config: &Config, mounts: &MountTable, force: bool) -> Result<()> {
    let cwd = std::env::current_dir().map_err(|_| {
        AppError::operation("rm: cannot clean trash: failed to determine current directory")
    })?;
    let mountpoint = mounts.mountpoint_for(&cwd).map_err(|error| {
        AppError::operation(format!(
            "rm: cannot clean trash: failed to determine mountpoint for '{}': {error}",
            cwd.display()
        ))
    })?;
    let Some(root) = root::existing(config, &mountpoint)? else {
        return Ok(());
    };
    let _lock = TrashLock::acquire(&root.path, LockMode::Exclusive)?;

    // Protect whole entries containing bind mounts too: rm's device check alone
    // cannot stop traversal into a same-device bind mount below a selected tree.
    let mounted_entries = mounts
        .nested_mountpoints(&root.path)
        .filter_map(|mount| mount.strip_prefix(&root.path).ok()?.components().next())
        .map(|component| root.path.join(component))
        .collect::<HashSet<_>>();
    let scan_error = |error| {
        AppError::operation(format!(
            "rm: cannot scan unaffiliated entries in '{}': {error}",
            root.path.display()
        ))
    };
    let mut targets = super::selection::Selection::default();
    let mut metadata_reader = attribution::MetadataReader::default();
    for entry in fs::read_dir(&root.path).map_err(scan_error)? {
        let entry = entry.map_err(scan_error)?;
        if matches!(
            entry.file_name().to_str(),
            Some(".trash.lock" | ".trash-root")
        ) {
            continue;
        }
        let path = entry.path();
        let metadata = entry.metadata().map_err(|error| {
            AppError::operation(format!("rm: cannot inspect '{}': {error}", path.display()))
        })?;
        if metadata.dev() != root.device || mounts.is_known_mountpoint(&path) {
            return Err(AppError::operation(format!(
                "rm: refusing to clean nested filesystem target '{}'",
                path.display()
            )));
        }
        if metadata.is_dir()
            && !metadata_reader
                .is_unaffiliated(&path, mounts)
                .map_err(|error| {
                    AppError::operation(format!(
                        "rm: cannot establish affiliation for '{}': {error}; no entries deleted",
                        path.display()
                    ))
                })?
        {
            continue;
        }
        if mounted_entries.contains(&path) {
            return Err(AppError::operation(format!(
                "rm: refusing to clean unaffiliated entry containing a nested mount '{}'",
                path.display()
            )));
        }
        targets.push(&entry.file_name());
    }
    if targets.is_empty() {
        return Ok(());
    }
    let expected = format!("DELETE {} UNAFFILIATED", targets.len());
    ui::confirm_cleanup(
        force,
        &format!(
            "WARNING: type '{expected}' to permanently delete {} unaffiliated entries and their contents from '{}': ",
            targets.len(),
            root.path.display()
        ),
        &expected,
    )?;
    if !permanent::remove_path_iter(&root.path, targets.paths(&root.path)) {
        return Err(AppError::operation(
            "rm: cannot clean one or more unaffiliated trash entries: deletion failed",
        ));
    }
    Ok(())
}
