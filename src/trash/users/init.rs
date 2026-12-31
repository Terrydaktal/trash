use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use fs2::FileExt;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde::{Deserialize, Serialize};

use super::{Account, REGISTRY, fail, private_path, read_registry as registry, trusted_parent};
use crate::error::Result;
use crate::platform::MountTable;
use crate::trash::metadata::random_suffix;

fn account(name: &str) -> Result<Account> {
    let passwd = fs::read_to_string("/etc/passwd").map_err(fail)?;
    for line in passwd.lines() {
        let mut fields = line.split(':');
        if fields.next() != Some(name) {
            continue;
        }
        let uid = fields
            .nth(1)
            .and_then(|s| s.parse().ok())
            .filter(|u| *u != 0)
            .ok_or_else(|| fail("specify a non-root user"))?;
        let gid = fields
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| fail("invalid gid"))?;
        return Ok(Account {
            name: name.into(),
            uid,
            gid,
        });
    }
    Err(fail(format!("unknown local account '{name}'")))
}

fn create(path: &Path, mode: u32) -> Result<()> {
    DirBuilder::new().mode(mode).create(path).map_err(fail)?;
    fs::set_permissions(path, Permissions::from_mode(mode)).map_err(fail)
}

fn install_account(base: &Path, user: &Account) -> Result<()> {
    install_at(&base.join(&user.name), user)
}

fn install_at(path: &Path, user: &Account) -> Result<()> {
    create(path, 0o700)?;
    let lock = path.join(".trash.lock");
    let lock_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&lock)
        .map_err(fail)?;
    for entry in [lock.as_path(), path] {
        std::os::unix::fs::chown(entry, Some(user.uid), Some(user.gid)).map_err(fail)?;
    }
    lock_file.sync_all().map_err(fail)?;
    sync_dir(path)
}

fn sync_dir(path: &Path) -> Result<()> {
    File::open(path)
        .and_then(|dir| dir.sync_all())
        .map_err(fail)
}

fn publish(base: &Path, accounts: &[Account]) -> Result<()> {
    publish_file(base, REGISTRY, accounts)
}

fn publish_file(base: &Path, name: &str, value: &(impl Serialize + ?Sized)) -> Result<()> {
    let tmp = base.join(format!(".users-{}", random_suffix()?));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(&tmp)
        .map_err(fail)?;
    let bytes = serde_json::to_vec(value).map_err(fail)?;
    if bytes.len() >= 65536 {
        return Err(fail("registry too large"));
    }
    file.write_all(&bytes).map_err(fail)?;
    file.write_all(b"\n").map_err(fail)?;
    file.set_permissions(Permissions::from_mode(0o644))
        .map_err(fail)?;
    file.sync_all().map_err(fail)?;
    fs::rename(tmp, base.join(name)).map_err(fail)?;
    sync_dir(base)
}

fn lock_legacy(base: &Path, owner: u32, group: u32) -> Result<File> {
    let path = base.join(".trash.lock");
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .map_err(fail)?;
            use std::os::fd::AsRawFd;
            // SAFETY: the new descriptor is open and owned by this process.
            if unsafe { libc::fchown(file.as_raw_fd(), owner, group) } != 0 {
                return Err(fail(io::Error::last_os_error()));
            }
            file
        }
        Err(e) => return Err(fail(e)),
    };
    let meta = file.metadata().map_err(fail)?;
    if !meta.is_file() || meta.uid() != owner || meta.nlink() != 1 || meta.mode() & 0o077 != 0 {
        return Err(fail("unsafe legacy lock"));
    }
    FileExt::try_lock_exclusive(&file).map_err(|e| fail(format!("legacy trash busy: {e}")))?;
    Ok(file)
}

pub(super) const PENDING: &str = ".trash-pending";

/// Written and synced in the protected container before exchanging the
/// old layout or installing a new account. Neither name alone proves identity.
#[derive(Serialize, Deserialize)]
struct Pending {
    user: Account,
    stage: String,
    ino: u64,
    legacy: bool,
}

impl Pending {
    fn record(
        base: &Path,
        stage: &Path,
        meta: &fs::Metadata,
        user: &Account,
        legacy: bool,
    ) -> Result<()> {
        let pending = Self {
            user: user.clone(),
            stage: stage
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| fail("bad stage"))?
                .into(),
            ino: meta.ino(),
            legacy,
        };
        publish_file(base, PENDING, &pending)
    }

    fn read(base: &Path) -> Result<Option<Self>> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(base.join(PENDING))
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(fail(e)),
        };
        let meta = file.metadata().map_err(fail)?;
        if !meta.is_file()
            || meta.uid() != 0
            || meta.nlink() != 1
            || meta.mode() & 0o022 != 0
            || meta.len() > 65536
        {
            return Err(fail("unsafe setup record"));
        }
        let pending: Self = serde_json::from_reader(file.take(65537)).map_err(fail)?;
        if !pending
            .stage
            .strip_prefix(".trash-setup-")
            .is_some_and(|s| s.len() == 8 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
            || !crate::config::is_safe_name(&pending.user.name)
            || pending.user.name.starts_with('.')
        {
            return Err(fail("invalid setup record"));
        }
        Ok(Some(pending))
    }
}

fn finish(base: &Path) -> Result<()> {
    fs::remove_file(base.join(PENDING)).map_err(fail)?;
    sync_dir(base)
}

fn resume(
    mounts: &MountTable,
    mount: &Path,
    base: &Path,
    accounts: &mut Vec<Account>,
    pending: Pending,
    device: u64,
) -> Result<()> {
    let user = &pending.user;
    if !accounts.contains(user)
        && (pending.legacy
            || account(&user.name)? != *user
            || accounts
                .iter()
                .any(|a| a.name == user.name || a.uid == user.uid))
    {
        return Err(fail("pending account changed"));
    }
    let parent = if pending.legacy { mount } else { base };
    let source = parent.join(&pending.stage);
    let target = base.join(&user.name);
    let staged = match fs::symlink_metadata(&target) {
        Ok(_) => false,
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        Err(e) => return Err(fail(e)),
    };
    let candidate = if staged { &source } else { &target };
    if mounts.is_known_mountpoint(candidate)
        || mounts.nested_mountpoints(candidate).next().is_some()
    {
        return Err(fail("unmount filesystems at pending trash"));
    }
    let meta = fs::symlink_metadata(candidate).map_err(fail)?;
    if !meta.is_dir()
        || meta.ino() != pending.ino
        || meta.dev() != device
        || meta.uid() != user.uid
        || meta.mode() & 0o022 != 0
    {
        return Err(fail(format!(
            "pending directory changed: {}",
            candidate.display()
        )));
    }
    let _lock = lock_legacy(candidate, meta.uid(), meta.gid())?;
    let original = File::open(candidate).map_err(fail)?;
    if staged {
        renameat_with(CWD, &source, CWD, &target, RenameFlags::NOREPLACE).map_err(fail)?;
    }
    original
        .set_permissions(Permissions::from_mode(0o700))
        .map_err(fail)?;
    original.sync_all().map_err(fail)?;
    sync_dir(parent)?;
    sync_dir(base)?;
    private_path(base, user)?;
    if !accounts.contains(user) {
        accounts.push(pending.user);
        publish(base, accounts)?;
    }
    finish(base)
}

pub(super) fn setup(mounts: &MountTable, mount: &Path, base: &Path, name: &str) -> Result<()> {
    let user = account(name)?;
    let device = trusted_parent(mount)?;
    if mounts.is_known_mountpoint(base) || mounts.nested_mountpoints(base).next().is_some() {
        return Err(fail("unmount filesystems in or at the trash before setup"));
    }
    // Serialize provisioning even before there is a container or lock file.
    let parent = File::open(mount).map_err(fail)?;
    FileExt::try_lock_exclusive(&parent).map_err(fail)?;
    if let Some(mut accounts) = registry(mount, base)? {
        if let Some(pending) = Pending::read(base)? {
            resume(mounts, mount, base, &mut accounts, pending, device)?;
        }
        for old in &accounts {
            private_path(base, old)?;
            if old == &user {
                return Ok(());
            }
            if old.name == name || old.uid == user.uid {
                return Err(fail("account conflicts with an existing registration"));
            }
        }
        let target = base.join(&user.name);
        if !matches!(fs::symlink_metadata(&target), Err(e) if e.kind()==io::ErrorKind::NotFound) {
            return Err(fail("unregistered account directory already exists"));
        }
        let stage = base.join(format!(".trash-setup-{}", random_suffix()?));
        install_at(&stage, &user)?;
        Pending::record(
            base,
            &stage,
            &fs::symlink_metadata(&stage).map_err(fail)?,
            &user,
            false,
        )?;
        let pending = Pending::read(base)?.ok_or_else(|| fail("missing setup record"))?;
        return resume(mounts, mount, base, &mut accounts, pending, device);
    }
    let accounts = [
        Account {
            name: "root".into(),
            uid: 0,
            gid: 0,
        },
        user,
    ];
    let old = match fs::symlink_metadata(base) {
        Ok(meta) => {
            if !meta.is_dir()
                || meta.dev() != device
                || meta.mode() & 0o022 != 0
                || !accounts.iter().any(|a| a.uid == meta.uid())
            {
                return Err(fail("unsafe legacy trash or different owner"));
            }
            let lock = lock_legacy(base, meta.uid(), meta.gid())?;
            Some((meta, lock))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(fail(e)),
    };
    let stage = mount.join(format!(".trash-setup-{}", random_suffix()?));
    create(&stage, 0o700)?;
    // A directory at the old lock path also blocks pre-migration cleaners.
    create(&stage.join(".trash.lock"), 0o700)?;
    for account in &accounts {
        if old
            .as_ref()
            .is_none_or(|(meta, _)| meta.uid() != account.uid)
        {
            install_account(&stage, account)?;
        }
    }
    publish(&stage, &accounts)?;
    fs::set_permissions(&stage, Permissions::from_mode(0o755)).map_err(fail)?;
    if let Some((meta, _lock)) = old {
        let owner = if meta.uid() == 0 {
            &accounts[0]
        } else {
            &accounts[1]
        };
        let destination = base.join(&owner.name);
        Pending::record(&stage, &stage, &meta, owner, true)?;
        parent.sync_all().map_err(fail)?;
        let original = File::open(base).map_err(fail)?;
        let swap = || renameat_with(CWD, &stage, CWD, base, RenameFlags::EXCHANGE);
        swap().map_err(fail)?;
        parent.sync_all().map_err(fail)?;
        if let Err(e) = renameat_with(CWD, &stage, CWD, &destination, RenameFlags::NOREPLACE) {
            swap().map_err(|rollback| {
                fail(format!(
                    "migration failed ({e}); original at {}: {rollback}",
                    stage.display()
                ))
            })?;
            parent.sync_all().map_err(fail)?;
            return Err(fail(format!("migration rolled back: {e}")));
        }
        original
            .set_permissions(Permissions::from_mode(0o700))
            .map_err(fail)?;
        original.sync_all().map_err(fail)?;
        sync_dir(base)?;
        parent.sync_all().map_err(fail)?;
        finish(base)?;
    } else {
        renameat_with(CWD, &stage, CWD, base, RenameFlags::NOREPLACE).map_err(fail)?;
        parent.sync_all().map_err(fail)?;
    }
    for account in &accounts {
        println!(
            "{} (uid {})",
            private_path(base, account)?.display(),
            account.uid
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_recovery_only_finishes_the_recorded_directory() {
        let root =
            std::env::temp_dir().join(format!("migration-test-{}", random_suffix().unwrap()));
        let base = root.join("trash");
        let stage = root.join(".trash-setup-abcdefgh");
        let target = base.join("example");
        create(&root, 0o700).unwrap();
        create(&base, 0o700).unwrap();
        create(&stage, 0o700).unwrap();
        let meta = stage.metadata().unwrap();
        let user = Account {
            name: "example".into(),
            uid: meta.uid(),
            gid: meta.gid(),
        };
        let mut accounts = vec![user.clone()];
        let mounts = MountTable::load().unwrap();
        fs::write(stage.join("payload"), b"safe").unwrap();
        let recover = |accounts: &mut Vec<Account>| {
            Pending::record(&base, &stage, &meta, &user, true).unwrap();
            let record = serde_json::from_slice(&fs::read(base.join(PENDING)).unwrap()).unwrap();
            resume(&mounts, &root, &base, accounts, record, meta.dev())
        };
        create(&target, 0o700).unwrap();
        assert!(recover(&mut accounts).is_err());
        fs::rename(&target, base.join("other")).unwrap();
        recover(&mut accounts).unwrap();
        // Replaying after the final rename but before marker removal is safe.
        recover(&mut accounts).unwrap();
        assert_eq!(target.metadata().unwrap().ino(), meta.ino());
        assert_eq!(fs::read(target.join("payload")).unwrap(), b"safe");
        assert!(!base.join(PENDING).exists());
        fs::remove_dir_all(root).unwrap();
    }
}
