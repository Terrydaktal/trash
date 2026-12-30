use std::fs::{File, Permissions};
use std::io;
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use rustix::fs::{self, Dir, FileType, Mode, OFlags, ResolveFlags};

use crate::platform::MountTable;

use super::{deletion_with, remove_batch};

// None means no retry took place: report the original diagnostics.
pub(super) fn retry(root: &Path, batch: &[PathBuf]) -> io::Result<Option<bool>> {
    let anchor = File::from(fs::openat2(
        fs::CWD,
        root,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    // SAFETY: geteuid has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    let mut retry = Vec::new();
    let mut mapped = Vec::new();
    let mut repairs = Repairs {
        anchor,
        uid,
        subordinate: OnceLock::new(),
        changed: Vec::new(),
    };
    let mut unresolved = Vec::new();
    for path in batch {
        let Some(relative) = path
            .strip_prefix(root)
            .ok()
            .filter(|p| !p.as_os_str().is_empty())
        else {
            return Ok(None);
        };
        let before = repairs.changed.len();
        match repairs.repair(relative) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && repairs.changed.len() == before => {
                continue;
            }
            Err(e) => return Err(e),
            Ok(true) => mapped.push(path.clone()),
            Ok(false) if repairs.changed.len() == before => unresolved.push(path),
            Ok(false) => retry.push(path.clone()),
        }
    }
    if retry.is_empty() && mapped.is_empty() {
        return Ok(None);
    }
    let mounts = MountTable::load().map_err(|e| io::Error::other(e.message))?;
    if mounts.nested_mountpoints(root).any(|mount| {
        retry
            .iter()
            .chain(&mapped)
            .any(|path| mount.starts_with(path) || path.starts_with(mount))
    }) {
        return Ok(None);
    }
    for path in &unresolved {
        eprintln!("rm: cannot remove {path:?}: no eligible directory permissions to repair");
    }
    let ordinary_ok = retry.is_empty() || remove_batch(&retry);
    let mapped_ok = mapped.is_empty() || remove_mapped(&mapped)?;
    if !ordinary_ok || !mapped_ok {
        return Ok(Some(false));
    }
    repairs.changed.clear();
    Ok(Some(unresolved.is_empty()))
}

// Match util-linux --map-auto: only the first subordinate range is mapped.
// Never infer authority from a high UID or a container-looking pathname.
fn subordinate_range(uid: u32) -> Option<Range<u32>> {
    if uid == 0 {
        return None;
    }
    let output = Command::new("/usr/bin/getsubids")
        .env_clear()
        .arg(uid.to_string())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_range(uid, std::str::from_utf8(&output.stdout).ok()?)
}

fn parse_range(uid: u32, output: &str) -> Option<Range<u32>> {
    let mut fields = output.lines().next()?.split_whitespace();
    if fields.next()? != "0:" || fields.next()?.parse::<u32>().ok()? != uid {
        return None;
    }
    let start = fields.next()?.parse::<u32>().ok()?;
    let count = fields.next()?.parse::<u32>().ok()?;
    if start == 0 || count == 0 || fields.next().is_some() {
        return None;
    }
    Some(start..start.checked_add(count)?)
}

fn remove_mapped(paths: &[PathBuf]) -> io::Result<bool> {
    // The mapping helpers independently enforce the caller's allocated IDs.
    // No shell, host root, chown, or lookup of executables on the caller's PATH.
    let mut command = Command::new("/usr/bin/unshare");
    command.env_clear().env("PATH", "/usr/bin:/bin").args([
        "--map-auto",
        "--map-root-user",
        "--",
        "/bin/rm",
    ]);
    Ok(deletion_with(command, paths).status()?.success())
}

struct Repair {
    path: PathBuf,
    inode: u64,
    original: u32,
}

struct Repairs {
    anchor: File,
    uid: u32,
    subordinate: OnceLock<Option<Range<u32>>>,
    changed: Vec<Repair>,
}

impl Repairs {
    fn open(&self, path: &Path) -> rustix::io::Result<File> {
        // Resolve every component beneath the same root without crossing even
        // same-device bind mounts. Check and modify the same open descriptor.
        fs::openat2(
            &self.anchor,
            path,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )
        .map(File::from)
    }

    fn repair(&mut self, target: &Path) -> io::Result<bool> {
        let mut pending = vec![target.to_owned()];
        let mut mapped = false;
        while let Some(path) = pending.pop() {
            let directory = match self.open(&path) {
                Ok(directory) => directory,
                Err(
                    rustix::io::Errno::NOTDIR | rustix::io::Errno::LOOP | rustix::io::Errno::ACCESS,
                ) => continue,
                Err(error) => return Err(error.into()),
            };
            let meta = directory.metadata()?;
            if meta.uid() != self.uid {
                mapped |= self
                    .subordinate
                    .get_or_init(|| subordinate_range(self.uid))
                    .as_ref()
                    .is_some_and(|range| range.contains(&meta.uid()));
                continue;
            }
            let directory = match readable(&directory) {
                Ok(dir) => dir,
                Err(rustix::io::Errno::ACCESS) => continue,
                Err(error) => return Err(error.into()),
            };
            let mut nonempty = false;
            for entry in Dir::read_from(&directory)? {
                let entry = entry?;
                let name = entry.file_name().to_bytes();
                if matches!(name, b"." | b"..") {
                    continue;
                }
                nonempty = true;
                if matches!(entry.file_type(), FileType::Directory | FileType::Unknown) {
                    pending.push(path.join(std::ffi::OsStr::from_bytes(name)));
                }
            }
            if nonempty && meta.mode() & 0o300 == 0o100 {
                directory.set_permissions(Permissions::from_mode(meta.mode() | 0o200))?;
                self.changed.push(Repair {
                    path,
                    inode: meta.ino(),
                    original: meta.mode(),
                });
            }
        }
        Ok(mapped)
    }

    fn restore(&self, entry: &Repair) -> io::Result<()> {
        let dir = self.open(&entry.path)?;
        let meta = dir.metadata()?;
        if meta.uid() == self.uid
            && meta.ino() == entry.inode
            && meta.mode() == (entry.original | 0o200)
        {
            readable(&dir)?.set_permissions(Permissions::from_mode(entry.original))?;
        }
        Ok(())
    }
}

// O_PATH permits checking a 0700 container directory without reading it.
// Only reopen our own pinned directories for iteration and permission changes.
fn readable(dir: &File) -> rustix::io::Result<File> {
    fs::openat(
        dir,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map(File::from)
}

impl Drop for Repairs {
    fn drop(&mut self) {
        // Reopen survivors rather than pinning thousands of descriptors during rm.
        for entry in self.changed.iter().rev() {
            if let Err(error) = self.restore(entry)
                && error.kind() != io::ErrorKind::NotFound
            {
                eprintln!(
                    "rm: cannot restore permissions on {:?}: {error}",
                    entry.path
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_first_delegated_range_for_this_uid_is_eligible() {
        let ids = parse_range(1000, "0: 1000 100000 65536\n1: 1000 165536 500\n").unwrap();
        assert!(ids.contains(&100032) && ids.contains(&100998));
        assert!(!ids.contains(&0) && !ids.contains(&1001) && !ids.contains(&165536));
        for invalid in [
            "",
            "0: 1001 100000 65536",
            "0: 1000 0 1",
            "0: 1000 4294967295 1",
        ] {
            assert_eq!(parse_range(1000, invalid), None);
        }
    }

    #[test]
    #[ignore = "requires a non-root host user with subordinate IDs and util-linux unshare"]
    fn rootless_overlay_owners() {
        let dir = Command::new("/usr/bin/mktemp")
            .args(["-d", "trash-mapped.XXXXXXXX"])
            .current_dir(std::env::temp_dir())
            .output()
            .unwrap();
        assert!(dir.status.success());
        let root = std::env::temp_dir().join(std::str::from_utf8(&dir.stdout).unwrap().trim());
        let setup = Command::new("/usr/bin/unshare")
            .args([
                "--map-auto",
                "--map-root-user",
                "--",
                "/bin/bash",
                "-ec",
                r#"
                mkdir -p wp/diff/wordpress wp/diff/wp-content/plugins mysql/auth_pam_tool_dir
                touch wp/diff/wordpress/wp-load.php mysql/auth_pam_tool_dir/auth_pam_tool
                chown -R 33:33 wp/diff/wordpress wp/diff/wp-content
                chmod 1777 wp/diff/wp-content{,/plugins}
                chmod 0555 wp/diff
                chown -R 999:0 mysql/auth_pam_tool_dir
                chmod 0700 mysql/auth_pam_tool_dir
            "#,
            ])
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(setup.success());
        // Exercise a mapped directory with no ordinary permission changes,
        // then a mixed tree with a read-only layer and sticky directories.
        let mysql = root.join("mysql");
        assert!(super::super::clean_paths(
            &root,
            std::slice::from_ref(&mysql)
        ));
        assert!(!mysql.exists());
        assert!(super::super::clean_paths(
            &std::env::temp_dir(),
            std::slice::from_ref(&root)
        ));
        assert!(!root.exists());
    }
}
