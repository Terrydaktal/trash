use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;

use crate::config::Config;
use crate::error::{AppError, Result};
use crate::permanent;
use crate::platform::MountTable;
use crate::ui;

use super::super::locking::{LockMode, TrashLock};
use super::super::root;
use super::selection::Selection;

pub fn clean_all(config: &Config, mounts: &MountTable, force: bool) -> Result<()> {
    let cwd = std::env::current_dir().map_err(|_| {
        AppError::operation("rm: cannot clean trash: failed to determine current directory")
    })?;
    let mountpoint = mounts.mountpoint_for(&cwd).map_err(|_| {
        AppError::operation(format!(
            "rm: cannot clean trash: failed to determine mountpoint for '{}'",
            cwd.display()
        ))
    })?;
    let Some(root) = root::existing(config, &mountpoint)? else {
        return Ok(());
    };
    let _lock = TrashLock::acquire(&root.path, LockMode::Exclusive)?;
    let root_text = root.path.display().to_string();
    ui::confirm_cleanup(
        force,
        &format!("WARNING: type '{root_text}' to permanently empty it: "),
        &root_text,
    )?;

    // Snapshot only names so deletion never invalidates the directory iterator.
    let scan_error = |error| {
        AppError::operation(format!(
            "rm: cannot scan trash at '{}': {error}",
            root.path.display()
        ))
    };
    let mut targets = Selection::default();
    let mut skipped = false;
    for entry in fs::read_dir(&root.path).map_err(scan_error)? {
        let entry = entry.map_err(scan_error)?;
        let name = entry.file_name();
        if matches!(name.to_str(), Some(".trash.lock" | ".trash-root")) {
            continue;
        }
        let metadata = entry.metadata().map_err(|error| {
            AppError::operation(format!(
                "rm: cannot inspect '{}': {error}",
                entry.path().display()
            ))
        })?;
        if metadata.dev() != root.device {
            skipped = true;
            continue;
        }
        targets.push(&name);
    }

    // Refresh after the prompt and scan. A same-device bind mount can be
    // anywhere below an entry, invisible to rm --one-file-system.
    let mounts = MountTable::load()?;
    let mounted = mounts
        .nested_mountpoints(&root.path)
        .filter_map(|mount| mount.strip_prefix(&root.path).ok()?.iter().next())
        .collect::<HashSet<_>>();
    let names = targets.names().filter(|name| !mounted.contains(name));
    let removed = permanent::remove_siblings(&root.path, names, targets.len());
    if !removed || skipped || !mounted.is_empty() {
        return Err(AppError::operation(format!(
            "rm: cannot clean trash at '{}': deletion failed",
            root.path.display()
        )));
    }
    Ok(())
}
