//! A root-managed container is never itself a cleanup target.
mod init;

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use super::root::root_path;
use crate::config::{Config, is_safe_name};
use crate::error::{AppError, Result};
use crate::platform::MountTable;
use crate::ui;

const REGISTRY: &str = ".trash-users";

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
struct Account {
    name: String,
    uid: u32,
    gid: u32,
}

fn fail(message: impl std::fmt::Display) -> AppError {
    AppError::operation(format!("trash: per-user layout: {message}"))
}

fn trusted_parent(mount: &Path) -> Result<u64> {
    let meta = fs::symlink_metadata(mount).map_err(fail)?;
    if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
        return Err(fail(format!(
            "{} must be a protected root-owned mountpoint",
            mount.display()
        )));
    }
    Ok(meta.dev())
}

fn registry(mount: &Path, base: &Path) -> Result<Option<Vec<Account>>> {
    let result = read_registry(mount, base)?;
    if result.is_some()
        && !matches!(fs::symlink_metadata(base.join(init::PENDING)),Err(e) if e.kind()==io::ErrorKind::NotFound)
    {
        return Err(fail("incomplete setup; retry --init-users USER"));
    }
    Ok(result)
}

fn read_registry(mount: &Path, base: &Path) -> Result<Option<Vec<Account>>> {
    let metadata = match fs::symlink_metadata(base) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(fail(e)),
    };
    if !metadata.is_dir() {
        return Ok(None);
    }
    if metadata.uid() != 0 {
        if base.join(REGISTRY).symlink_metadata().is_ok() {
            return Err(fail("account registry requires a root-owned container"));
        }
        return Ok(None);
    }
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(base.join(REGISTRY))
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if base.join(".trash.lock").is_dir() {
                return Err(fail("missing account registry"));
            }
            return Ok(None);
        }
        Err(e) => return Err(fail(e)),
    };
    let device = trusted_parent(mount)?;
    let marker = file.metadata().map_err(fail)?;
    if metadata.mode() & 0o022 != 0
        || metadata.dev() != device
        || !marker.is_file()
        || marker.uid() != 0
        || marker.mode() & 0o022 != 0
        || marker.dev() != device
        || marker.nlink() != 1
        || marker.len() > 65536
    {
        return Err(fail("unsafe container or account registry"));
    }
    let guard = fs::symlink_metadata(base.join(".trash.lock")).map_err(fail)?;
    if !guard.is_dir() || guard.uid() != 0 || guard.mode() & 0o022 != 0 {
        return Err(fail("invalid container guard"));
    }
    let accounts: Vec<Account> = serde_json::from_reader(file.take(65537)).map_err(fail)?;
    let mut ids = std::collections::HashSet::new();
    let mut names = std::collections::HashSet::new();
    for account in &accounts {
        if !is_safe_name(&account.name)
            || account.name.starts_with('.')
            || (account.uid == 0) != (account.name == "root")
            || !ids.insert(account.uid)
            || !names.insert(&account.name)
        {
            return Err(fail("invalid or duplicate account"));
        }
    }
    if !ids.contains(&0) {
        return Err(fail("missing root account"));
    }
    Ok(Some(accounts))
}

fn private_path(base: &Path, account: &Account) -> Result<PathBuf> {
    let path = base.join(&account.name);
    let meta = fs::symlink_metadata(&path).map_err(|e| fail(format!("{}: {e}", path.display())))?;
    if !meta.is_dir() || meta.uid() != account.uid || meta.mode() & 0o7777 != 0o700 {
        return Err(fail(format!(
            "unsafe owner, type or mode for {}",
            path.display()
        )));
    }
    // Reject bind mounts even when their device number matches the mountpoint.
    let mount = base.parent().ok_or_else(|| fail("no parent mount"))?;
    let anchor = fsx::delete::Directory::open(mount).map_err(fail)?;
    anchor
        .child(path.strip_prefix(mount).map_err(fail)?)
        .map_err(fail)?;
    Ok(path)
}

pub(super) fn personal(config: &Config, mount: &Path, base: &Path) -> Result<Option<PathBuf>> {
    if config.is_android || config.trash_subdir != "trash" {
        return Ok(None);
    }
    let Some(accounts) = registry(mount, base)? else {
        return Ok(None);
    };
    let account = accounts
        .iter()
        .find(|a| a.uid == config.euid)
        .ok_or_else(|| fail(format!("no private trash for uid {}", config.euid)))?;
    private_path(base, account).map(Some)
}

// Handle these modes before process exceptions, without accepting rm operands.
pub(crate) fn dispatch(config: &Config, args: &[OsString]) -> Option<Result<u8>> {
    if !args.iter().take_while(|arg| *arg != "--").any(|arg| {
        matches!(
            arg.to_str(),
            Some("--clean-all" | "--audit-all" | "--init-users")
        )
    }) {
        return None;
    }
    Some(admin(config, args))
}

fn admin(config: &Config, args: &[OsString]) -> Result<u8> {
    if config.euid != 0 || config.is_android || config.trash_subdir != "trash" {
        return Err(fail("requires root and the default Linux trash directory"));
    }
    let mounts = MountTable::load()?;
    let mount = mounts
        .mountpoint_for(&std::env::current_dir().map_err(fail)?)
        .map_err(fail)?;
    let base = root_path(config, &mount);
    if let [flag, name] = args
        && flag == "--init-users"
    {
        let name = name
            .to_str()
            .filter(|s| is_safe_name(s) && !s.starts_with(['.', '-']))
            .ok_or_else(|| AppError::usage("trash: expected a local account name"))?;
        init::setup(&mounts, &mount, &base, name)?;
        return Ok(0);
    }
    let clean = args.iter().any(|a| a == "--clean-all");
    let flag = if clean { "--clean-all" } else { "--audit-all" };
    if args.iter().filter(|a| *a == flag).count() != 1
        || args.len() > 2
        || args.iter().any(|a| {
            a != flag
                && !(if clean {
                    a == "-f" || a == "--force"
                } else {
                    a == "--json"
                })
        })
    {
        return Err(AppError::usage(
            "trash: expected --init-users USER, --clean-all [-f] or --audit-all [--json]",
        ));
    }
    let accounts =
        registry(&mount, &base)?.ok_or_else(|| fail("not initialized; use --init-users USER"))?;
    for account in &accounts {
        private_path(&base, account)?;
    }
    if clean {
        let expected = base.display().to_string();
        ui::confirm_cleanup(
            args.len() == 2,
            &format!(
                "WARNING: type '{expected}' to permanently empty all {} users' trash: ",
                accounts.len()
            ),
            &expected,
        )?;
    }
    let json = !clean && args.len() == 2;
    let mut reports = Vec::new();
    let mut failed = false;
    for account in accounts {
        // Never scan, lock or perform permission recovery in a user's writable
        // tree with root credentials. Re-enter the normal, validated CLI.
        let mut command = Command::new("/proc/self/exe");
        command
            .current_dir(&mount)
            .gid(account.gid)
            .uid(account.uid)
            .env_clear()
            .env("PATH", "/usr/bin:/bin");
        if clean {
            command.args(["--clean", "--force"]);
        } else {
            command.arg("--audit");
        }
        if json {
            let output = command
                .arg("--json")
                .stderr(std::process::Stdio::inherit())
                .output()
                .map_err(fail)?;
            failed |= !output.status.success();
            reports
                .push(serde_json::from_slice::<serde_json::Value>(&output.stdout).map_err(fail)?);
        } else {
            failed |= !command.status().map_err(fail)?.success();
        }
    }
    if json {
        serde_json::to_writer_pretty(io::stdout().lock(), &reports).map_err(fail)?;
        println!();
    }
    Ok(u8::from(failed))
}
