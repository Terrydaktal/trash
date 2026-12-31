use std::ffi::CStr;
use std::fs;
use std::io;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};

use crate::error::{AppError, Result};

#[derive(Debug)]
pub struct MountTable(fsx::mount::MountTable);

impl MountTable {
    pub fn load() -> Result<Self> {
        // Destructive operations must never reuse discovery snapshots.
        fsx::mount::MountTable::fresh().map(Self).map_err(|error| {
            AppError::operation(format!("rm: cannot read /proc/self/mountinfo: {error}"))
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
        self.0
            .containing(location)
            .map(|record| record.info.mount_point.as_path())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no containing mountpoint"))
    }
    pub fn is_known_mountpoint(&self, absolute_path: &Path) -> bool {
        self.0.exact(absolute_path).is_some()
    }
    pub fn nested_mountpoints<'a>(&'a self, root: &'a Path) -> impl Iterator<Item = &'a Path> {
        self.0.nested(root)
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

#[cfg(test)]
use fsx::mount::decode_mount_field;
#[cfg(test)]
use fsx::mount::parse_mountpoint;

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
        let mounts = MountTable(
            fsx::mount::MountTable::parse(
                b"1 1 0:1 / / rw - ext4 dev rw
2 1 0:2 / /trash rw - ext4 dev rw
3 2 0:2 /item /trash/item/bind rw - ext4 dev rw
4 2 0:2 /file /trash/file rw - ext4 dev rw
5 1 0:2 / /trash-other/bind rw - ext4 dev rw",
            )
            .unwrap(),
        );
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
