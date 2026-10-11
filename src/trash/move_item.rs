use std::collections::{HashMap, hash_map::Entry};
use std::ffi::{CStr, OsStr};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use chrono::Local;

use crate::cli::{Cli, InteractiveMode};
use crate::config::Config;
use crate::error::{AppError, Result};
use crate::permanent;
use crate::platform::{
    Directory, MountTable, PathCString, canonical_location_with_metadata, current_dir_into,
    rename_noreplace_at,
};
use crate::ui;

use super::metadata::Metadata;
use super::root;
use super::run::Run;

pub struct TrashSession<'a> {
    config: &'a Config,
    mounts: &'a MountTable,
    cli: &'a Cli,
    metadata: Metadata,
    run_name: String,
    runs: HashMap<&'a Path, Run>,
    current_directory: Option<Directory>,
    cwd_buffer: Vec<u8>,
    location: PathBuf,
    destination: PathBuf,
    source_name: PathCString,
    destination_name: PathCString,
}

impl<'a> TrashSession<'a> {
    pub fn new(
        config: &'a Config,
        mounts: &'a MountTable,
        cli: &'a Cli,
        metadata: Metadata,
        run_name: String,
    ) -> Self {
        Self {
            config,
            mounts,
            cli,
            metadata,
            run_name,
            runs: HashMap::new(),
            current_directory: None,
            cwd_buffer: Vec::new(),
            location: PathBuf::new(),
            destination: PathBuf::new(),
            source_name: PathCString::default(),
            destination_name: PathCString::default(),
        }
    }

    pub fn trash_one(&mut self, source: &OsStr) -> Result<()> {
        let source = Path::new(source);
        let basename = source_basename(source.as_os_str());
        let simple = is_current_directory_operand(source.as_os_str(), basename);
        if simple && self.current_directory.is_none() {
            self.current_directory = Directory::open(Path::new(".")).ok();
        }
        let source_directory = if simple {
            self.current_directory.as_ref()
        } else {
            None
        };
        let source_name = self
            .source_name
            .set(if source_directory.is_some() {
                basename
            } else {
                source.as_os_str()
            })
            .map_err(|error| {
                AppError::operation(format!(
                    "rm: cannot inspect '{}': {error}",
                    source.display()
                ))
            })?;
        let mut metadata = None;
        let inspected = match source_directory {
            Some(directory) => directory.is_symlink(source_name),
            None => fs::symlink_metadata(source).map(|value| {
                let symlink = value.file_type().is_symlink();
                metadata = Some(value);
                symlink
            }),
        };
        let is_symlink = match inspected {
            Ok(symlink) => symlink,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if self.cli.force {
                    return Ok(());
                }
                return Err(AppError::operation(format!(
                    "rm: cannot remove '{}': No such file or directory",
                    source.display()
                )));
            }
            Err(error) => {
                return Err(AppError::operation(format!(
                    "rm: cannot inspect '{}': {error}",
                    source.display()
                )));
            }
        };

        if matches!(basename.as_bytes(), b"." | b"..")
            || matches!(source.as_os_str().as_bytes(), b"." | b"..")
        {
            return Err(AppError::operation(format!(
                "rm: refusing to remove '{}'",
                source.display()
            )));
        }

        if self.cli.interactive == InteractiveMode::Always
            && !self.cli.force
            && !ui::confirm_target(&source.display().to_string())?
        {
            return Ok(());
        }

        let resolved = if source_directory.is_some() {
            // The process never chdirs. Fetch its live location, rather than caching
            // a pathname that could become stale if another process moves an ancestor.
            current_dir_into(&mut self.location, &mut self.cwd_buffer)
                .map(|()| self.location.push(basename))
        } else {
            canonical_location_with_metadata(
                source,
                metadata.as_ref().expect("path metadata was inspected"),
            )
            .map(|location| self.location = location)
        };
        resolved.map_err(|_| {
            AppError::operation(format!(
                "rm: cannot remove '{}': failed to determine mountpoint",
                source.display()
            ))
        })?;
        let location = &self.location;
        let mountpoint = self
            .mounts
            .mountpoint_ref_for_location(location)
            .map_err(|_| {
                AppError::operation(format!(
                    "rm: cannot remove '{}': failed to determine mountpoint",
                    source.display()
                ))
            })?;
        if !is_symlink && self.mounts.is_known_mountpoint(location) {
            return Err(AppError::operation(format!(
                "rm: refusing to trash filesystem mountpoint '{}' (mounted at '{}')",
                source.display(),
                mountpoint.display()
            )));
        }
        let entry = self.runs.entry(mountpoint);
        let inside_root = match &entry {
            Entry::Occupied(run) => location.starts_with(&run.get().canonical_root),
            Entry::Vacant(run) => is_inside_root(self.config, location, run.key()),
        };
        if inside_root {
            let expected_root = root::root_path(self.config, entry.key());
            return Err(AppError::operation(format!(
                "rm: refusing to trash path inside the trash root '{}' (root '{}')",
                source.display(),
                expected_root.display()
            )));
        }
        if basename.is_empty() {
            return Err(AppError::operation(format!(
                "rm: cannot remove '{}': invalid empty basename",
                source.display()
            )));
        }

        let run = match entry {
            Entry::Occupied(run) => run.into_mut(),
            Entry::Vacant(entry) => {
                let run = Run::create(self.config, entry.key(), &self.run_name, &self.metadata)?;
                entry.insert(run)
            }
        };
        let destination = &mut self.destination;
        destination.clear();
        destination.push(&run.payload_dir);
        destination.push(basename);
        let mut moved = move_anchored(
            source,
            destination,
            source_directory,
            &run.payload_directory,
            source_name,
            &mut self.destination_name,
            basename,
        )?;
        let source_exists = || {
            source_directory.map_or_else(
                || path_exists(source),
                |directory| directory.exists(source_name),
            )
        };

        if !moved && !source_exists() {
            return Ok(());
        }
        if !moved && path_exists(destination) {
            for attempt in 1..=100 {
                let suffix = Local::now().format("%Y%m%d-%H%M%S-%f");
                let mut collision_name = basename.to_owned();
                collision_name.push(format!("-{suffix}-{}-{attempt}", std::process::id()));
                destination.clear();
                destination.push(&run.payload_dir);
                destination.push(&collision_name);
                moved = move_anchored(
                    source,
                    destination,
                    source_directory,
                    &run.payload_directory,
                    source_name,
                    &mut self.destination_name,
                    &collision_name,
                )?;
                if moved {
                    break;
                }
                if !source_exists() {
                    return Ok(());
                }
            }
        }
        if !moved {
            return Err(AppError::operation(format!(
                "rm: cannot move '{}' to trash",
                source.display()
            )));
        }

        run.record(source, destination)?;
        if self.cli.verbose {
            println!(
                "trashed '{}' -> '{}'",
                source.display(),
                destination.display()
            );
        }
        Ok(())
    }

    pub fn remove_empty_runs(&self) {
        let empty = self
            .runs
            .values()
            .filter(|run| run.is_empty())
            .map(|run| run.run_dir.clone())
            .collect::<Vec<_>>();
        if !empty.is_empty() {
            let _ = permanent::remove_paths(&empty);
        }
    }
}

fn is_inside_root(config: &Config, source_location: &Path, mountpoint: &Path) -> bool {
    let expected = root::root_path(config, mountpoint);
    let root = if expected.exists() {
        fs::canonicalize(&expected).ok()
    } else {
        expected
            .parent()
            .and_then(|parent| fs::canonicalize(parent).ok())
            .and_then(|parent| expected.file_name().map(|name| parent.join(name)))
    };
    root.is_some_and(|root| source_location.starts_with(root))
}

fn source_basename(source: &OsStr) -> &OsStr {
    let mut bytes = source.as_bytes();
    while bytes.ends_with(b"/") {
        bytes = &bytes[..bytes.len() - 1];
    }
    let basename = bytes
        .rsplit(|byte| *byte == b'/')
        .next()
        .unwrap_or_default();
    OsStr::from_bytes(basename)
}

fn is_current_directory_operand(source: &OsStr, basename: &OsStr) -> bool {
    let bytes = source.as_bytes();
    !matches!(basename.as_bytes(), b"" | b"." | b"..")
        && (bytes == basename.as_bytes() || bytes.strip_prefix(b"./") == Some(basename.as_bytes()))
}

fn path_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn move_anchored(
    source: &Path,
    destination: &Path,
    source_directory: Option<&Directory>,
    destination_directory: &Directory,
    source_name: &CStr,
    destination_buffer: &mut PathCString,
    basename: &OsStr,
) -> Result<bool> {
    let destination_name = destination_buffer.set(basename).map_err(|error| {
        AppError::operation(format!("rm: cannot move '{}': {error}", source.display()))
    })?;
    try_move_checked_with(
        source,
        destination,
        |_, _| {
            rename_noreplace_at(
                source_directory.map_or(libc::AT_FDCWD, Directory::fd),
                source_name,
                destination_directory.fd(),
                destination_name,
            )
        },
        || {
            source_directory.map_or_else(
                || path_exists(source),
                |directory| directory.exists(source_name),
            )
        },
    )
}

#[cfg(test)]
fn try_move_with(
    source: &Path,
    destination: &Path,
    rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> Result<bool> {
    try_move_checked_with(source, destination, rename, || path_exists(source))
}

fn try_move_checked_with(
    source: &Path,
    destination: &Path,
    rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
    source_exists: impl Fn() -> bool,
) -> Result<bool> {
    match rename(source, destination) {
        Ok(()) => return Ok(!source_exists()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP)
            ) =>
        {
            if path_exists(destination) {
                return Ok(false);
            }
            match fs::rename(source, destination) {
                Ok(()) => return Ok(!source_exists()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
                Err(error) if error.raw_os_error() != Some(libc::EXDEV) => return Ok(false),
                Err(_) => {}
            }
        }
        Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {}
        Err(_) => return Ok(false),
    }

    // Android's safe trash location may not share a device with emulated
    // storage. Preserve the Bash implementation's mv fallback for that case.
    let status = Command::new("mv")
        .args(["-nT", "--"])
        .arg(source)
        .arg(destination)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    Ok(status.is_ok_and(|status| status.success()) && !source_exists())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;
    use std::io;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{
        is_current_directory_operand, source_basename, try_move_checked_with, try_move_with,
    };
    use std::os::unix::ffi::OsStrExt;

    static NEXT_TEST: AtomicUsize = AtomicUsize::new(0);

    fn test_dir() -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "trash-move-test-{}-{}",
            std::process::id(),
            NEXT_TEST.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn basename_trims_all_trailing_slashes() {
        assert_eq!(source_basename(OsStr::new("dir///")), "dir");
        assert_eq!(source_basename(OsStr::new("/")), "");
    }

    #[test]
    fn borrowed_basename_preserves_raw_bytes_without_copying() {
        let source = OsStr::from_bytes(b"parent/raw\xff///");
        let basename = source_basename(source);
        assert_eq!(basename.as_bytes(), b"raw\xff");
        assert_eq!(
            basename.as_bytes().as_ptr(),
            source.as_bytes()[7..].as_ptr()
        );
    }

    #[test]
    fn only_simple_current_directory_operands_use_the_shared_anchor() {
        for source in [b"file".as_slice(), b"./file", b".hidden", b"./raw\xff"] {
            let source = OsStr::from_bytes(source);
            assert!(is_current_directory_operand(
                source,
                source_basename(source)
            ));
        }
        for source in [
            "",
            ".",
            "..",
            "/",
            "file/",
            "dir/file",
            "./dir/file",
            "dir/../file",
            "././file",
            "/file",
        ] {
            let source = OsStr::new(source);
            assert!(!is_current_directory_operand(
                source,
                source_basename(source)
            ));
        }
    }

    #[test]
    fn reported_rename_success_still_requires_source_absence() {
        let mut checked = false;
        let result = try_move_checked_with(
            std::path::Path::new("source"),
            std::path::Path::new("destination"),
            |_, _| Ok(()),
            || true,
        )
        .unwrap();
        assert!(!result);
        let check = std::cell::Cell::new(false);
        assert!(
            try_move_checked_with(
                std::path::Path::new("source"),
                std::path::Path::new("destination"),
                |_, _| Ok(()),
                || {
                    check.set(true);
                    false
                }
            )
            .unwrap()
        );
        checked |= check.get();
        assert!(checked);
    }

    #[test]
    fn unsupported_renameat2_falls_back_to_standard_rename() {
        let dir = test_dir();
        let source = dir.join("source");
        let destination = dir.join("destination");
        fs::write(&source, b"data").unwrap();
        assert!(
            try_move_with(&source, &destination, |_, _| {
                Err(io::Error::from_raw_os_error(libc::ENOSYS))
            })
            .unwrap()
        );
        assert_eq!(fs::read(&destination).unwrap(), b"data");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cross_device_error_uses_mv_fallback() {
        let dir = test_dir();
        let source = dir.join("source");
        let destination = dir.join("destination");
        fs::write(&source, b"data").unwrap();
        assert!(
            try_move_with(&source, &destination, |_, _| {
                Err(io::Error::from_raw_os_error(libc::EXDEV))
            })
            .unwrap()
        );
        assert!(!source.exists());
        assert_eq!(fs::read(&destination).unwrap(), b"data");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_mv_fallback_leaves_source_in_place() {
        let dir = test_dir();
        let source = dir.join("source");
        let destination = dir.join("missing/destination");
        fs::write(&source, b"data").unwrap();
        assert!(
            !try_move_with(&source, &destination, |_, _| {
                Err(io::Error::from_raw_os_error(libc::EXDEV))
            })
            .unwrap()
        );
        assert!(source.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn collision_and_permission_failures_do_not_move_source() {
        for error_code in [libc::EEXIST, libc::EACCES] {
            let dir = test_dir();
            let source = dir.join("source");
            let destination = dir.join("destination");
            fs::write(&source, b"data").unwrap();
            assert!(
                !try_move_with(&source, &destination, |_, _| {
                    Err(io::Error::from_raw_os_error(error_code))
                })
                .unwrap()
            );
            assert!(source.exists());
            fs::remove_dir_all(dir).unwrap();
        }
    }
}
