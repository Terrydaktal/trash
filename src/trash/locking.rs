use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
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
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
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
        Ok(Self { _file: file })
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
    Ok(Some(file))
}
