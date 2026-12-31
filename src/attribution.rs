use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use serde::Deserialize;

use crate::config::is_safe_name;
use crate::platform::MountTable;

#[derive(Deserialize)]
struct Metadata {
    invoked_by: String,
}

pub struct Attribution {
    pub application: Option<String>,
    pub managed: bool,
}

#[derive(Default)]
pub struct MetadataReader {
    bytes: Vec<u8>,
}

impl MetadataReader {
    pub fn inspect(&mut self, path: &Path, mounts: &MountTable) -> Attribution {
        let application = self
            .application(path, mounts)
            .unwrap_or_else(|_| application_prefix(path).map(str::to_owned));
        let managed = (application.is_some()
            || path
                .join("items.jsonl")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file()))
            && path
                .join("payload")
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir());
        Attribution {
            application,
            managed,
        }
    }

    pub fn application(&mut self, path: &Path, mounts: &MountTable) -> io::Result<Option<String>> {
        let prefix = application_prefix(path);
        let metadata = if matches!(prefix, Some("codex" | "agy")) {
            None
        } else {
            self.entry_metadata(path, mounts)?
        };
        let chain = metadata.as_ref().map(|value| value.invoked_by.as_str());
        Ok(choose_application(prefix, chain).map(str::to_owned))
    }

    pub fn is_unaffiliated(&mut self, path: &Path, mounts: &MountTable) -> io::Result<bool> {
        // Any usable prefix establishes affiliation, regardless of a preferred agent.
        if application_prefix(path).is_some() {
            return Ok(false);
        }
        let metadata = self.entry_metadata(path, mounts)?;
        let chain = metadata.as_ref().map(|value| value.invoked_by.as_str());
        Ok(choose_application(None, chain).is_none())
    }
}

fn application_prefix(path: &Path) -> Option<&str> {
    use std::os::unix::ffi::OsStrExt;
    let name = path.file_name()?.as_bytes();
    let end = name.iter().position(|&byte| byte == b')')?;
    name_application(std::str::from_utf8(&name[..=end]).ok()?)
}

impl MetadataReader {
    fn entry_metadata(&mut self, path: &Path, mounts: &MountTable) -> io::Result<Option<Metadata>> {
        let metadata_path = path.join("metadata.json");
        if mounts.is_known_mountpoint(&metadata_path) {
            return Ok(None);
        }
        read_metadata(&metadata_path, &mut self.bytes)
    }
}

fn name_application(name: &str) -> Option<&str> {
    let (application, _) = name.strip_prefix('(')?.split_once(')')?;
    usable(application).then_some(application)
}

fn usable(name: &str) -> bool {
    is_safe_name(name) && !matches!(name, "unknown" | "." | "..")
}

fn choose_application<'a>(prefix: Option<&'a str>, chain: Option<&'a str>) -> Option<&'a str> {
    prefix
        .filter(|name| matches!(*name, "codex" | "agy"))
        .or_else(|| {
            chain.and_then(|chain| {
                chain
                    .split(" <- ")
                    .find(|name| matches!(*name, "codex" | "agy"))
            })
        })
        .or(prefix)
        .or_else(|| chain.and_then(|chain| chain.split(" <- ").find(|name| usable(name))))
}

fn read_metadata(path: &Path, bytes: &mut Vec<u8>) -> io::Result<Option<Metadata>> {
    match path.symlink_metadata() {
        Ok(metadata) if !metadata.is_file() => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
        Ok(_) => {}
    }
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(libc::ELOOP) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Ok(None);
    }
    // Bound both allocation and reads, including files that grow during the scan.
    const LIMIT: u64 = 1024 * 1024;
    bytes.clear();
    if bytes.capacity() < 4096 {
        bytes.reserve(4096);
    }
    file.take(LIMIT + 1).read_to_end(bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Ok(None);
    }
    Ok(serde_json::from_slice(bytes).ok())
}

#[cfg(test)]
mod tests {
    use super::{choose_application, name_application, read_metadata};

    #[test]
    fn reused_read_buffer_preserves_limit_and_never_reuses_previous_metadata() {
        let dir =
            std::env::temp_dir().join(format!("trash-attribution-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("metadata.json");
        let mut bytes = Vec::new();
        let base = r#"{"invoked_by":"agy","padding":""}"#;
        let json = base.replace(
            r#""padding":"""#,
            &format!(r#""padding":"{}""#, "x".repeat(1024 * 1024 - base.len())),
        );
        assert_eq!(json.len(), 1024 * 1024);
        std::fs::write(&path, &json).unwrap();
        assert_eq!(
            read_metadata(&path, &mut bytes)
                .unwrap()
                .unwrap()
                .invoked_by,
            "agy"
        );
        std::fs::write(&path, format!("{json} ")).unwrap();
        assert!(read_metadata(&path, &mut bytes).unwrap().is_none());
        for json in ["", "invalid", "{}", r#"{"invoked_by":"codex"} trailing"#] {
            std::fs::write(&path, json).unwrap();
            assert!(read_metadata(&path, &mut bytes).unwrap().is_none());
        }
        std::fs::write(&path, r#"{"invoked_by":"fish"}"#).unwrap();
        assert_eq!(
            read_metadata(&path, &mut bytes)
                .unwrap()
                .unwrap()
                .invoked_by,
            "fish"
        );
        let link = dir.join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(read_metadata(&link, &mut bytes).unwrap().is_none());
        assert!(read_metadata(&dir, &mut bytes).unwrap().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn recorded_agents_take_precedence_over_shell_labels() {
        assert_eq!(
            choose_application(Some("bash"), Some("bash <- agy <- codex")),
            Some("agy")
        );
        assert_eq!(
            choose_application(Some("codex"), Some("bash <- agy")),
            Some("codex")
        );
        assert_eq!(
            choose_application(None, Some("fish <- terminal")),
            Some("fish")
        );
    }

    #[test]
    fn attribution_is_exact_and_unknown_names_are_unaffiliated() {
        assert_eq!(name_application("(paru)run"), Some("paru"));
        assert_eq!(name_application("ai-20260903-philbert-restart"), None);
        assert_eq!(name_application("(unknown)run"), None);
        assert_eq!(name_application("(bad\nname)run"), None);
        assert_eq!(choose_application(None, Some("unknown")), None);
        assert_eq!(
            choose_application(Some("par"), Some("bash <- codex-helper")),
            Some("par")
        );
    }
}
