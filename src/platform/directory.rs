use std::ffi::{CStr, OsStr};
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub struct Directory {
    file: File,
}

impl Directory {
    pub fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(path)?,
        })
    }

    pub fn fd(&self) -> RawFd {
        self.file.as_raw_fd()
    }

    pub fn is_symlink(&self, name: &CStr) -> io::Result<bool> {
        let mut metadata = MaybeUninit::<libc::stat>::uninit();
        // SAFETY: the descriptor is owned, the name is terminated, and fstatat
        // initializes metadata on success. Never follow the final symlink.
        let result = unsafe {
            libc::fstatat(
                self.fd(),
                name.as_ptr(),
                metadata.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful fstatat initialized the stat structure.
        let metadata = unsafe { metadata.assume_init() };
        Ok(metadata.st_mode & libc::S_IFMT == libc::S_IFLNK)
    }

    pub fn exists(&self, name: &CStr) -> bool {
        self.is_symlink(name).is_ok()
    }
}

#[derive(Default)]
pub struct PathCString {
    bytes: Vec<u8>,
}

impl PathCString {
    pub fn set(&mut self, name: &OsStr) -> io::Result<&CStr> {
        let bytes = name.as_bytes();
        if bytes.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path contains a NUL byte",
            ));
        }
        self.bytes.clear();
        self.bytes.extend_from_slice(bytes);
        self.bytes.push(0);
        // SAFETY: interior NUL bytes were rejected and exactly one terminator appended.
        Ok(unsafe { CStr::from_bytes_with_nul_unchecked(&self.bytes) })
    }
}

pub fn current_dir_into(path: &mut PathBuf, bytes: &mut Vec<u8>) -> io::Result<()> {
    if bytes.is_empty() {
        bytes.resize(1024, 0);
    }
    loop {
        // SAFETY: the buffer is writable for the length passed to getcwd.
        let result = unsafe { libc::getcwd(bytes.as_mut_ptr().cast(), bytes.len()) };
        if !result.is_null() {
            // SAFETY: getcwd returned a terminated string within the supplied buffer.
            let location = unsafe { CStr::from_ptr(result) };
            path.clear();
            path.push(OsStr::from_bytes(location.to_bytes()));
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ERANGE) {
            return Err(error);
        }
        let length = bytes
            .len()
            .checked_mul(2)
            .ok_or_else(|| io::Error::other("working directory buffer overflow"))?;
        bytes.resize(length, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::{Directory, PathCString, current_dir_into};
    use crate::platform::rename_noreplace_at;
    use std::ffi::OsStr;
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, symlink};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TEST: AtomicUsize = AtomicUsize::new(0);

    fn test_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "trash-directory-test-{}-{}",
            std::process::id(),
            NEXT_TEST.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn nul_path_buffer_reuses_storage_and_preserves_filename_bytes() {
        let mut buffer = PathCString::default();
        let first = buffer.set(OsStr::new("longer-name")).unwrap().as_ptr();
        let raw = OsStr::from_bytes(b"raw\xff");
        let second = buffer.set(raw).unwrap();
        assert_eq!(second.to_bytes(), raw.as_bytes());
        assert_eq!(first, second.as_ptr());
        assert!(buffer.set(OsStr::from_bytes(b"bad\0name")).is_err());
        assert_eq!(
            buffer.set(OsStr::new("valid")).unwrap().to_bytes(),
            b"valid"
        );
    }

    #[test]
    fn live_cwd_buffer_grows_and_reuses_storage() {
        let mut bytes = vec![0];
        let mut path = PathBuf::new();
        current_dir_into(&mut path, &mut bytes).unwrap();
        assert_eq!(path, std::env::current_dir().unwrap());
        let pointer = bytes.as_ptr();
        let capacity = bytes.capacity();
        path.push("stale-component");
        current_dir_into(&mut path, &mut bytes).unwrap();
        assert_eq!(path, std::env::current_dir().unwrap());
        assert_eq!(pointer, bytes.as_ptr());
        assert_eq!(capacity, bytes.capacity());
    }

    #[test]
    fn directory_handles_reject_symlinks_and_are_close_on_exec() {
        let dir = test_dir();
        let path = dir.join("directory");
        fs::create_dir(&path).unwrap();
        symlink(&path, dir.join("link")).unwrap();
        fs::write(dir.join("file"), b"data").unwrap();
        assert!(Directory::open(&dir.join("link")).is_err());
        assert!(Directory::open(&dir.join("file")).is_err());
        let directory = Directory::open(&path).unwrap();
        // SAFETY: F_GETFD reads flags of an owned, live descriptor.
        let flags = unsafe { libc::fcntl(directory.fd(), libc::F_GETFD) };
        assert_ne!(flags, -1);
        assert_ne!(flags & libc::FD_CLOEXEC, 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn anchored_rename_keeps_identity_and_never_overwrites_or_follows_links() {
        let dir = test_dir();
        let source = dir.join("source");
        let destination = dir.join("destination");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&destination).unwrap();
        fs::write(source.join("file"), b"recoverable").unwrap();
        fs::write(destination.join("file"), b"protected").unwrap();
        symlink("missing", source.join("broken")).unwrap();
        let metadata = fs::symlink_metadata(source.join("file")).unwrap();
        let source_fd = Directory::open(&source).unwrap();
        let destination_fd = Directory::open(&destination).unwrap();
        fs::rename(&source, dir.join("renamed-source")).unwrap();
        assert!(!source_fd.is_symlink(c"file").unwrap());
        assert!(source_fd.is_symlink(c"broken").unwrap());
        assert!(!source_fd.exists(c"missing"));
        assert_eq!(
            rename_noreplace_at(source_fd.fd(), c"file", destination_fd.fd(), c"file")
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert!(source_fd.exists(c"file"));
        assert_eq!(fs::read(destination.join("file")).unwrap(), b"protected");
        rename_noreplace_at(source_fd.fd(), c"file", destination_fd.fd(), c"moved").unwrap();
        assert!(!source_fd.exists(c"file"));
        let moved = fs::symlink_metadata(destination.join("moved")).unwrap();
        assert_eq!(
            (metadata.dev(), metadata.ino(), metadata.len()),
            (moved.dev(), moved.ino(), moved.len())
        );
        rename_noreplace_at(source_fd.fd(), c"broken", destination_fd.fd(), c"broken").unwrap();
        assert_eq!(
            fs::read_link(destination.join("broken")).unwrap(),
            PathBuf::from("missing")
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
