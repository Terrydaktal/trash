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
use crate::attribution::MetadataReader;

pub fn clean_apps(
    config: &Config,
    mounts: &MountTable,
    force: bool,
    applications: &[String],
) -> Result<()> {
    let app_list = applications.join(" ");
    let requested = applications.iter().cloned().collect::<HashSet<_>>();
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
    let mounts = MountTable::load()?;
    // --one-file-system cannot detect same-device bind mounts below a run.
    let mounted_runs = mounts
        .nested_mountpoints(&root.path)
        .filter_map(|mount| mount.strip_prefix(&root.path).ok()?.iter().next())
        .collect::<HashSet<_>>();

    let mut matches = super::selection::Selection::default();
    let mut scanner = MetadataReader::default();
    let mut identities = Vec::new();
    let entries = fs::read_dir(&root.path).map_err(|error| {
        AppError::operation(format!(
            "rm: cannot clean trash entries for apps '{app_list}': scan failed: {error}"
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            AppError::operation(format!(
                "rm: cannot clean trash entries for apps '{app_list}': scan failed: {error}"
            ))
        })?;
        let file_type = entry.file_type().map_err(|error| {
            AppError::operation(format!(
                "rm: cannot clean trash entries for apps '{app_list}': scan failed: {error}"
            ))
        })?;
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name();
        let Some(app) = scanner
            .application(&path, &mounts)
            .map_err(|e| AppError::operation(format!("rm: cannot attribute {path:?}: {e}")))?
        else {
            continue;
        };
        if requested.contains(&app) {
            if mounted_runs.contains(name.as_os_str()) {
                return Err(AppError::operation(format!(
                    "rm: refusing to clean trash run containing a mount '{}'; no entries deleted",
                    path.display()
                )));
            }
            let meta = entry
                .metadata()
                .map_err(|e| AppError::operation(e.to_string()))?;
            identities.push((meta.dev(), meta.ino(), app));
            matches.push(&name);
        }
    }

    if matches.is_empty() {
        return Ok(());
    }
    ui::confirm_cleanup(
        force,
        &format!(
            "WARNING: type '{app_list}' to permanently delete {} trash run(s): ",
            matches.len()
        ),
        &app_list,
    )?;
    let mounts = MountTable::load()?;
    for (path, (dev, ino, app)) in matches.paths(&root.path).zip(identities) {
        if mounts.is_known_mountpoint(&path)
            || mounts.nested_mountpoints(&path).next().is_some()
            || !path
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && m.dev() == dev && m.ino() == ino)
            || !matches!(scanner.application(&path, &mounts), Ok(Some(current)) if current==app)
        {
            return Err(AppError::operation(format!(
                "rm: selection changed at {path:?}; no entries deleted"
            )));
        }
    }
    if !permanent::remove_path_iter(&root.path, matches.paths(&root.path)) {
        return Err(AppError::operation(format!(
            "rm: cannot clean trash entries for apps '{app_list}': deletion failed"
        )));
    }
    Ok(())
}
