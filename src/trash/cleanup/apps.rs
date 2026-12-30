use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;

use crate::config::Config;
use crate::error::{AppError, Result};
use crate::permanent;
use crate::platform::MountTable;
use crate::ui;

use super::super::locking::{LockMode, TrashLock};
use super::super::metadata;
use super::super::root;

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
    let mut scanner = metadata::MetadataScanner::default();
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
        let name_match = name_matches(&name, &requested);
        let metadata_match = if name_match {
            false
        } else {
            let metadata_path = path.join("metadata.json");
            fs::symlink_metadata(&metadata_path)
                .map(|value| value.is_file() && !value.file_type().is_symlink())
                .unwrap_or(false)
                && scanner.matches(&metadata_path, &requested)
        };
        if name_match || metadata_match {
            if mounted_runs.contains(name.as_os_str()) {
                return Err(AppError::operation(format!(
                    "rm: refusing to clean trash run containing a mount '{}'; no entries deleted",
                    path.display()
                )));
            }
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
    if !permanent::remove_path_iter(&root.path, matches.paths(&root.path)) {
        return Err(AppError::operation(format!(
            "rm: cannot clean trash entries for apps '{app_list}': deletion failed"
        )));
    }
    Ok(())
}

fn name_matches(name: &OsStr, requested: &HashSet<String>) -> bool {
    let Some(rest) = name.as_bytes().strip_prefix(b"(") else {
        return false;
    };
    let Some(end) = rest.iter().position(|byte| *byte == b')') else {
        return false;
    };
    std::str::from_utf8(&rest[..end]).is_ok_and(|application| requested.contains(application))
}

#[cfg(test)]
mod tests {
    use super::name_matches;
    use std::collections::HashSet;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn application_prefix_lookup_is_exact_and_ignores_suffix_encoding() {
        let requested = HashSet::from(["par".to_owned(), "agy".to_owned(), "unknown".to_owned()]);
        for name in [b"(par)run".as_slice(), b"(agy)\xff", b"(unknown)run"] {
            assert!(name_matches(OsStr::from_bytes(name), &requested));
        }
        for name in [b"(paru)run".as_slice(), b"(par", b"(\xff)run", b"par"] {
            assert!(!name_matches(OsStr::from_bytes(name), &requested));
        }
    }
}
