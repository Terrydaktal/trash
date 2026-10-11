use std::collections::HashSet;
use std::ffi::CStr;
use std::fs;
use std::io;
use std::os::fd::RawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use crate::error::{AppError, Result};

#[derive(Debug)]
pub struct MountTable {
    mountpoints: Vec<PathBuf>,
    mountpoint_set: HashSet<PathBuf>,
}

impl MountTable {
    pub fn load() -> Result<Self> {
        let mountinfo = fs::read("/proc/self/mountinfo").map_err(|error| {
            AppError::operation(format!("rm: cannot read /proc/self/mountinfo: {error}"))
        })?;
        let mut mountpoints = mountinfo
            .split(|byte| *byte == b'\n')
            .filter_map(parse_mountpoint)
            .collect::<Vec<_>>();
        mountpoints.sort_by_key(|path| path.as_os_str().as_bytes().len());
        let mountpoint_set = mountpoints.iter().cloned().collect();
        Ok(Self {
            mountpoints,
            mountpoint_set,
        })
    }

    pub fn mountpoint_for(&self, path: &Path) -> io::Result<PathBuf> {
        let location = canonical_location(path)?;
        self.mountpoint_for_location(&location)
    }

    pub fn mountpoint_for_location(&self, location: &Path) -> io::Result<PathBuf> {
        self.mountpoint_ref_for_location(location)
            .map(Path::to_path_buf)
    }

    pub fn mountpoint_ref_for_location(&self, location: &Path) -> io::Result<&Path> {
        self.mountpoints
            .iter()
            .rev()
            .find(|mountpoint| location == *mountpoint || location.starts_with(mountpoint))
            .map(PathBuf::as_path)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no containing mountpoint"))
    }

    pub fn is_known_mountpoint(&self, absolute_path: &Path) -> bool {
        self.mountpoint_set.contains(absolute_path)
    }

    pub fn nested_mountpoints<'a>(&'a self, root: &'a Path) -> impl Iterator<Item = &'a Path> {
        self.mountpoints
            .iter()
            .map(PathBuf::as_path)
            .filter(move |path| *path != root && path.starts_with(root))
    }
}

pub fn canonical_location(path: &Path) -> io::Result<PathBuf> {
    let metadata = fs::symlink_metadata(path)?;
    canonical_location_with_metadata(path, &metadata)
}

pub fn canonical_location_with_metadata(
    path: &Path,
    metadata: &fs::Metadata,
) -> io::Result<PathBuf> {
    if metadata.file_type().is_symlink() {
        let parent = path
            .parent()
            .filter(|value| !value.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let file_name = path.file_name().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "symlink path has no file name")
        })?;
        return Ok(fs::canonicalize(parent)?.join(file_name));
    }
    fs::canonicalize(path)
}

fn parse_mountpoint(line: &[u8]) -> Option<PathBuf> {
    let field = line.split(|byte| *byte == b' ').nth(4)?;
    Some(PathBuf::from(std::ffi::OsString::from_vec(
        decode_mount_field(field),
    )))
}

fn decode_mount_field(field: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::with_capacity(field.len());
    let mut index = 0;
    while index < field.len() {
        if field[index] == b'\\'
            && index + 3 < field.len()
            && field[index + 1..index + 4]
                .iter()
                .all(|byte| matches!(byte, b'0'..=b'7'))
        {
            let value = (field[index + 1] - b'0') * 64
                + (field[index + 2] - b'0') * 8
                + (field[index + 3] - b'0');
            decoded.push(value);
            index += 4;
        } else {
            decoded.push(field[index]);
            index += 1;
        }
    }
    decoded
}

pub fn rename_noreplace_at(
    source_directory: RawFd,
    source: &CStr,
    destination_directory: RawFd,
    destination: &CStr,
) -> io::Result<()> {
    // SAFETY: both names are terminated and callers keep directory descriptors
    // alive for this call, or use AT_FDCWD for ordinary path resolution.
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            source_directory,
            source.as_ptr(),
            destination_directory,
            destination.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::{
        MountTable, canonical_location, canonical_location_with_metadata, decode_mount_field,
        parse_mountpoint,
    };

    #[test]
    fn resolved_locations_keep_symlinks_on_their_containing_filesystem() {
        let dir = std::env::temp_dir().join(format!("trash-location-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("file"), b"data").unwrap();
        std::os::unix::fs::symlink("file", dir.join("link")).unwrap();
        std::os::unix::fs::symlink("missing", dir.join("broken")).unwrap();
        let canonical_dir = fs::canonicalize(&dir).unwrap();
        let mounts = MountTable::load().unwrap();
        for name in ["file", "link", "broken"] {
            let path = dir.join(name);
            let metadata = fs::symlink_metadata(&path).unwrap();
            let location = canonical_location_with_metadata(&path, &metadata).unwrap();
            assert_eq!(location, canonical_dir.join(name));
            assert_eq!(location, canonical_location(&path).unwrap());
            assert_eq!(
                mounts.mountpoint_for(&path).unwrap(),
                mounts.mountpoint_for_location(&location).unwrap()
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nested_mounts_include_bind_mounts_but_not_sibling_prefixes() {
        let mountpoints = [
            "/",
            "/trash",
            "/trash/item/bind",
            "/trash/file",
            "/trash-other/bind",
        ]
        .map(PathBuf::from)
        .to_vec();
        let mounts = MountTable {
            mountpoint_set: mountpoints.iter().cloned().collect(),
            mountpoints,
        };
        let root = PathBuf::from("/trash");
        let nested = mounts.nested_mountpoints(&root).collect::<Vec<_>>();
        assert_eq!(
            nested,
            [
                PathBuf::from("/trash/item/bind"),
                PathBuf::from("/trash/file")
            ]
        );
    }

    #[test]
    fn mountinfo_escapes_are_decoded() {
        assert_eq!(
            decode_mount_field(br"/media/with\040space"),
            b"/media/with space"
        );
    }

    #[test]
    fn mountpoint_field_is_selected() {
        let line = b"36 25 0:32 / /mnt/test rw - tmpfs tmpfs rw";
        assert_eq!(parse_mountpoint(line), Some(PathBuf::from("/mnt/test")));
    }
}
