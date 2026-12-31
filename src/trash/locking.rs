use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use fs2::FileExt;

use crate::error::{AppError, Result};

#[derive(Debug, Clone, Copy)]
pub enum LockMode {
    Shared,
    Exclusive,
}

#[derive(Debug)]
pub struct TrashLock {
    _file: File,
}

impl TrashLock {
    pub fn read_only(root: &Path) -> Result<Option<Self>> {
        read_lock(root)
            .map(|file| file.map(|file| Self { _file: file }))
            .map_err(|error| {
                AppError::operation(format!(
                    "rm: cannot acquire read-only trash lock in {:?}: {error}",
                    root
                ))
            })
    }

    pub fn acquire(root: &Path, mode: LockMode) -> Result<Self> {
        let path = root.join(".trash.lock");
        if fs::symlink_metadata(&path)
            .map(|metadata| metadata.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Err(AppError::operation(format!(
                "rm: refusing trash lock '{}': it is a symlink",
                path.display()
            )));
        }
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&path)
            .map_err(|_| {
                AppError::operation(format!("rm: cannot open trash lock '{}'", path.display()))
            })?;
        let result = match mode {
            LockMode::Shared => FileExt::lock_shared(&file),
            LockMode::Exclusive => FileExt::lock_exclusive(&file),
        };
        result.map_err(|_| {
            let qualifier = match mode {
                LockMode::Shared => "",
                LockMode::Exclusive => "exclusive ",
            };
            AppError::operation(format!(
                "rm: cannot acquire {qualifier}trash lock '{}'",
                path.display()
            ))
        })?;
        // An administrator may have migrated the whole directory while we
        // waited on the legacy lock. Never use that lock at the new parent.
        if verify_lock(&file, &path).is_err() {
            return Err(AppError::operation(
                "rm: trash lock changed; retry the operation",
            ));
        }
        Ok(Self { _file: file })
    }
}

fn verify_lock(file: &File, path: &Path) -> io::Result<()> {
    let held = file.metadata()?;
    let current = fs::symlink_metadata(path)?;
    if current.is_file()
        && current.dev() == held.dev()
        && current.ino() == held.ino()
        && held.nlink() == 1
    {
        Ok(())
    } else {
        Err(io::Error::other("trash lock changed; retry the operation"))
    }
}

pub fn read_lock(root: &Path) -> io::Result<Option<File>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(root.join(".trash.lock"))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            ".trash.lock must be a regular file",
        ));
    }
    FileExt::lock_shared(&file)?;
    verify_lock(&file, &root.join(".trash.lock"))?;
    Ok(Some(file))
}
