use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;

use crate::config::is_safe_name;
use crate::error::{AppError, Result};

pub fn requests_audit(arguments: &[OsString]) -> bool {
    arguments
        .iter()
        .take_while(|argument| argument.as_bytes() != b"--")
        .any(|argument| argument.as_bytes() == b"--audit")
}

pub fn requests_cleanup(arguments: &[OsString]) -> bool {
    arguments
        .iter()
        .take_while(|argument| argument.as_bytes() != b"--")
        .any(|argument| {
            matches!(
                argument.as_bytes(),
                b"--clean" | b"--clean-app" | b"--clean-unaffiliated" | b"--clean-largest"
            ) || argument.as_bytes().starts_with(b"--clean-app=")
                || argument.as_bytes().starts_with(b"--clean-largest=")
        })
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum InteractiveMode {
    Never,
    Always,
    Once,
}

#[derive(Debug)]
pub struct Cli {
    pub force: bool,
    pub recursive: bool,
    pub interactive: InteractiveMode,
    pub verbose: bool,
    pub clean: bool,
    pub clean_unaffiliated: bool,
    pub clean_largest: Option<usize>,
    pub dry_run: bool,
    pub clean_apps: Vec<String>,
    pub show_help: bool,
    pub show_version: bool,
    pub operands: Vec<OsString>,
}

impl Cli {
    pub fn parse(arguments: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<Self> {
        let arguments = unpack_combined_options(arguments);
        let mut cli = Self {
            force: false,
            recursive: false,
            interactive: InteractiveMode::Never,
            verbose: false,
            clean: false,
            clean_unaffiliated: false,
            clean_largest: None,
            dry_run: false,
            clean_apps: Vec::new(),
            show_help: false,
            show_version: false,
            operands: Vec::new(),
        };
        let mut clean_app_mode = false;
        let mut after_options = false;

        let mut arguments = arguments;
        while let Some(argument) = arguments.next() {
            let argument = argument.as_ref();
            if after_options {
                push_operand(&mut cli, clean_app_mode, argument)?;
                continue;
            }
            let bytes = argument.as_bytes();
            if bytes == b"--" {
                after_options = true;
                continue;
            }
            match bytes {
                b"--help" => cli.show_help = true,
                b"--version" => cli.show_version = true,
                b"-f" | b"--force" => cli.force = true,
                b"-r" | b"-R" | b"--recursive" => cli.recursive = true,
                b"-d" | b"--dir" => {}
                b"-i" | b"--interactive" => cli.interactive = InteractiveMode::Always,
                b"-I" => cli.interactive = InteractiveMode::Once,
                b"-v" | b"--verbose" => cli.verbose = true,
                b"--interactive=always" => cli.interactive = InteractiveMode::Always,
                b"--interactive=once" => cli.interactive = InteractiveMode::Once,
                b"--interactive=never" => cli.interactive = InteractiveMode::Never,
                b"--preserve-root" | b"--preserve-root=all" | b"--one-file-system" => {}
                b"--no-preserve-root" => {
                    return Err(AppError::usage(
                        "rm: refusing unsupported --no-preserve-root because trash safety cannot be bypassed",
                    ));
                }
                b"--clean" => cli.clean = true,
                b"--clean-unaffiliated" => cli.clean_unaffiliated = true,
                b"--dry-run" => cli.dry_run = true,
                b"--clean-largest" => {
                    let value = arguments.next().ok_or_else(|| {
                        AppError::usage("rm: --clean-largest requires a positive entry count")
                    })?;
                    set_largest_count(&mut cli, value.as_ref())?;
                }
                _ if bytes.starts_with(b"--clean-largest=") => {
                    set_largest_count(
                        &mut cli,
                        OsStr::from_bytes(&bytes[b"--clean-largest=".len()..]),
                    )?;
                }
                b"--clean-app" => clean_app_mode = true,
                _ if bytes.starts_with(b"--clean-app=") => {
                    clean_app_mode = true;
                    let value = &bytes[b"--clean-app=".len()..];
                    if value.is_empty() {
                        return Err(AppError::usage(
                            "rm: option '--clean-app' requires an app name",
                        ));
                    }
                    add_clean_app(&mut cli.clean_apps, OsStr::from_bytes(value))?;
                }
                _ if bytes.starts_with(b"-") => {
                    return Err(AppError::usage(format!(
                        "rm: unsupported option '{}'; refusing permanent /bin/rm fallback",
                        argument.to_string_lossy()
                    )));
                }
                _ => push_operand(&mut cli, clean_app_mode, argument)?,
            }
        }

        if cli.clean_largest.is_some() && (cli.clean || cli.clean_unaffiliated || clean_app_mode) {
            return Err(AppError::usage(
                "rm: cannot combine --clean-largest with other cleanup modes",
            ));
        }
        if cli.clean_largest.is_some() && !cli.operands.is_empty() {
            return Err(AppError::usage(
                "rm: --clean-largest takes only a count, not paths or apps; it uses the current filesystem's trash",
            ));
        }
        if cli.dry_run && cli.clean_largest.is_none() {
            return Err(AppError::usage("rm: --dry-run requires --clean-largest"));
        }
        if cli.clean && clean_app_mode {
            return Err(AppError::usage(
                "rm: cannot combine --clean and --clean-app",
            ));
        }
        if cli.clean_unaffiliated && (cli.clean || clean_app_mode) {
            return Err(AppError::usage(
                "rm: cannot combine --clean-unaffiliated with --clean or --clean-app",
            ));
        }
        if cli.clean_unaffiliated && !cli.operands.is_empty() {
            return Err(AppError::usage(
                "rm: --clean-unaffiliated takes no paths or application names; it uses the current filesystem's trash",
            ));
        }
        if clean_app_mode && cli.clean_apps.is_empty() {
            return Err(AppError::usage(
                "rm: option '--clean-app' requires at least one app name",
            ));
        }
        deduplicate(&mut cli.clean_apps);
        Ok(cli)
    }

    pub fn is_cleanup(&self) -> bool {
        self.clean
            || self.clean_unaffiliated
            || self.clean_largest.is_some()
            || !self.clean_apps.is_empty()
    }
}

fn set_largest_count(cli: &mut Cli, value: &OsStr) -> Result<()> {
    if cli.clean_largest.is_some() {
        return Err(AppError::usage(
            "rm: --clean-largest may only be supplied once",
        ));
    }
    let count = value
        .to_str()
        .filter(|text| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|text| text.parse::<usize>().ok())
        .filter(|count| *count > 0)
        .ok_or_else(|| AppError::usage("rm: --clean-largest requires a positive entry count"))?;
    cli.clean_largest = Some(count);
    Ok(())
}

fn push_operand(cli: &mut Cli, clean_app_mode: bool, argument: &OsStr) -> Result<()> {
    if clean_app_mode {
        add_clean_app(&mut cli.clean_apps, argument)
    } else {
        cli.operands.push(argument.to_owned());
        Ok(())
    }
}

fn add_clean_app(apps: &mut Vec<String>, value: &OsStr) -> Result<()> {
    let value = value.to_str().ok_or_else(|| {
        AppError::usage(format!(
            "rm: invalid application name '{}'",
            value.to_string_lossy()
        ))
    })?;
    if !is_safe_name(value) {
        return Err(AppError::usage(format!(
            "rm: invalid application name '{value}'"
        )));
    }
    apps.push(value.to_owned());
    Ok(())
}

fn deduplicate(values: &mut Vec<String>) {
    let mut seen = HashSet::new();
    values.retain(|value| seen.insert(value.clone()));
}

enum Argument<T> {
    Original(T),
    Short([u8; 2]),
}

impl<T: AsRef<OsStr>> AsRef<OsStr> for Argument<T> {
    fn as_ref(&self) -> &OsStr {
        match self {
            Self::Original(argument) => argument.as_ref(),
            Self::Short(bytes) => OsStr::from_bytes(bytes),
        }
    }
}

struct CombinedOptions<I: Iterator> {
    arguments: I,
    combined: Option<(I::Item, usize)>,
}

impl<I: Iterator> Iterator for CombinedOptions<I>
where
    I::Item: AsRef<OsStr>,
{
    type Item = Argument<I::Item>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some((argument, index)) = self.combined.as_mut() {
            let bytes = argument.as_ref().as_bytes();
            let option = Argument::Short([b'-', bytes[*index]]);
            *index += 1;
            if *index == bytes.len() {
                self.combined = None;
            }
            return Some(option);
        }
        let argument = self.arguments.next()?;
        let bytes = argument.as_ref().as_bytes();
        if bytes.len() >= 3 && bytes[0] == b'-' && bytes[1..].iter().all(u8::is_ascii_alphanumeric)
        {
            let option = Argument::Short([b'-', bytes[1]]);
            self.combined = Some((argument, 2));
            Some(option)
        } else {
            Some(Argument::Original(argument))
        }
    }
}

fn unpack_combined_options<T: AsRef<OsStr>>(
    arguments: impl IntoIterator<Item = T>,
) -> impl Iterator<Item = Argument<T>> {
    CombinedOptions {
        arguments: arguments.into_iter(),
        combined: None,
    }
}

pub fn help(program: &str) -> String {
    format!(
        r#"NAME
    {program} - per-mountpoint rm wrapper with grouped trash folders and cleanup tools

SYNOPSIS
    {program} [OPTIONS] FILE...
    {program} --clean [-f]
    {program} --clean PATH... [-f]
    {program} --clean-app APP... [-f]
    {program} --clean-unaffiliated [-f]
    {program} --clean-largest N [--dry-run] [-f]
    {program} --audit [--json] [ROOT]
    {program} --init-users USER
    {program} --audit-all [--json]
    {program} --clean-all [-f]
    {program} --help
    {program} --version

DESCRIPTION
    {program} intercepts rm-style deletes and moves each target into a trash directory
    on the same filesystem mountpoint instead of unlinking it immediately.

    Files deleted in one command are grouped into a private random run folder
    named from the preferred application, shortened target names, timestamp, and
    PID. The moved entries are stored below that run folder's payload directory.

    Each run folder contains metadata.json and items.jsonl audit records with the
    original command, working directory, parent execution chain, and move map.

OPTIONS
    -f, --force
        Suppress missing-file diagnostics. For cleanup modes, bypass the
        permanent-deletion confirmation prompt. Safety checks remain active.

    -r, -R, --recursive, -d, --dir
        Accepted for rm compatibility. Directories are moved as whole trees and
        do not require either option.

    -i, --interactive
        Prompt before moving each target.

    -I
        Prompt once before recursive or operations with more than three targets.

    -v, --verbose
        Report each successful move.

    --interactive=always|once|never
        Select per-target, once-per-operation, or no interactive prompting.

    --preserve-root, --preserve-root=all, --one-file-system
        Accepted compatibility safety options. Mountpoint protections always
        remain active. Native cleanup refuses to cross mount boundaries.

    --clean [PATH...]
        Permanently empty the current filesystem's trash, or delete exact paths
        from one trusted trash root. On failure, retry once for read-only
        directories you own or rootless container IDs delegated to you.
        The latter uses a user namespace, not host root.

    --init-users USER
        As root, enable private trash for root and a local account on the
        current filesystem. Migrate an existing flat trash into its owner's
        directory without copying payloads. Repeat to register another user.

    --clean-all
        As root, empty every registered private trash on this filesystem.
        Type the container path (e.g. /trash) to confirm unless forced.
        Ordinary --clean affects only the effective user's private trash.

    --audit-all
        As root, report each registered private trash on this filesystem.
        With --json, return an array of separate reports.

    --clean-app APP...
        Permanently delete run folders assigned to APP by --audit. A run belongs
        to one application, not to every process in the invocation chain.
        Confirmation shows the number of matching runs. Matching runs containing
        a nested mount are refused, including when --force is supplied.

    --clean-unaffiliated
        Permanently delete unaffiliated top-level entries and their contents from
        the current filesystem's trash, using --audit attribution rules. Includes
        loose files, directories, and symlinks, but preserves trash control files
        and entries with a usable app prefix or metadata chain. Takes no operands
        and cannot be combined with other cleanup modes or --audit.
        Requires typing 'DELETE N UNAFFILIATED' unless -f is supplied. Metadata
        permission/read errors or selected entries with nested mounts abort the
        scan before any deletion; -f does not bypass these checks.

    --clean-largest N
        Permanently delete up to N largest top-level entries on the current
        filesystem's trash. A run folder counts as one entry, including all its
        contents. Also includes loose and hidden entries, regardless of app.
        N must be a positive integer; --clean-largest=N is also accepted.
        Rank by allocated disk usage, not apparent size. Count hard links once
        per entry; shared links/reflinks may reduce the space actually reclaimed.
        Equal sizes use pathname order. Preserve trash control files and never
        follow symlinks. Any scan error or nested mount aborts before deletion.
        List selected paths and sizes, then require 'DELETE N LARGEST' using the
        actual selected count unless -f is supplied. No extra paths/apps or other
        cleanup modes are accepted. Scans all contents, retaining only the top N.

    --dry-run
        With --clean-largest only, show the selection without deleting anything,
        even with -f. Uses an existing lock read-only and never creates a lock.

    --audit [ROOT]
        Read-only application breakdown of the current filesystem's trash, or
        the specified trash root. Shows entry and recursive file/folder counts,
        apparent size, allocated disk space, and an unaffiliated category.
        See {program} --audit --help for attribution and counting details.

    --json
        With --audit or --audit-all, emit JSON with byte counts and scan warnings.
        Audit mode cannot be combined with cleanup or rm deletion flags.

    --help
        Show this help text and exit.

    --version
        Show version information and exit.

OPERATION
    --audit is dispatched before process exceptions and never invokes /bin/rm.
    It reads an existing trash root and holds an existing lock shared against
    cleanup, without creating files. Unreadable entries produce partial totals.

    Explicit cleanup modes do not use process-exception bypasses. They validate
    their arguments and roots and obtain confirmation before permanent deletion.

    For movement and cleanup:
    1. Normal rm requests from exception-list parents bypass trash through /bin/rm.
    2. Each target is moved to a private run under the selected TRASH_ROOT.
    3. codex or agy is preferred as the run label when present in the chain.
    4. Moves hold shared locks; cleanup holds an exclusive lock.
    5. Invalid or unsupported options fail closed with status 2.

EXAMPLES
    {program} file.txt dir
    {program} -rf --one-file-system build-cache
    {program} --clean
    {program} -f --clean '/trash/lewis/(agy)run/payload/one'
    {program} -f --clean-app agy codex
    {program} --clean-unaffiliated
    {program} --clean-largest 10 --dry-run
    {program} --clean-largest 10
    {program} --audit
    {program} --audit --json /trash
    sudo {program} --init-users lewis
    sudo {program} --audit-all

FILES
    TRASH_ROOT/<run>/metadata.json
        JSON audit record containing command, cwd, and invoked_by fields.

    TRASH_ROOT/<run>/items.jsonl
        One JSON object per successfully moved source and destination pair.

    TRASH_ROOT/<run>/payload/
        Private directory containing moved files and directories.

    TRASH_ROOT/.trash.lock
        Advisory lock coordinating moves and permanent cleanup.

    MOUNTPOINT/TRASH_SUBDIR/.trash-root
        Private marker required when TRASH_SUBDIR is not "trash".

PATHS
    TRASH_ROOT
        MOUNTPOINT/trash/USER on initialized filesystems, e.g. /trash/lewis
        or /trash/root. Uninitialized filesystems retain MOUNTPOINT/trash.
        Only put loose items inside your private directory, not its parent.

    TRASH_SUBDIR
        Environment variable selecting one safe trash directory name.

SECURITY NOTES
    Cleanup permanently deletes data using native filesystem operations.
    Permission retries may use /bin/rm. Cleanup refuses roots, control files,
    paths outside a trusted root, symlinked-parent escapes, and nested filesystem
    targets. Direct attempts to trash a mountpoint or an item already inside
    trash are refused. Trash roots must be real, same-filesystem, safely
    permissioned, and correctly owned.
    TRASH_EXCEPTIONS adds exact process names; netmgr always bypasses trash.

EXIT STATUS
    0  Success.
    1  One or more targets or cleanup actions failed, or an audit was incomplete.
    2  Invalid or unsupported command usage.

AUTHORS
    Terrydaktal
"#
    )
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    use super::{Cli, InteractiveMode, help, requests_audit, requests_cleanup};

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn audit_dispatch_respects_the_end_of_options() {
        assert!(requests_audit(&args(&["--audit", "--json", "/trash"])));
        assert!(requests_audit(&args(&["/trash", "--json", "--audit"])));
        assert!(requests_audit(&args(&["--clean", "--audit"])));
        assert!(!requests_audit(&args(&["--", "--audit"])));
        assert!(!requests_audit(&args(&["--clean-app", "--", "--audit"])));
        assert!(!requests_audit(&args(&["./--audit"])));
    }

    #[test]
    fn cleanup_dispatch_respects_exact_options_and_the_separator() {
        for option in [
            "--clean",
            "--clean-app",
            "--clean-app=par",
            "--clean-unaffiliated",
            "--clean-largest",
            "--clean-largest=10",
        ] {
            assert!(requests_cleanup(&args(&["-f", option])));
            assert!(!requests_cleanup(&args(&["--", option])));
        }
        assert!(!requests_cleanup(&args(&["./--clean-unaffiliated"])));
        assert!(!requests_cleanup(&args(&["--clean-unaffiliated=app"])));
        assert!(!requests_cleanup(&args(&["--cleaner"])));
    }

    #[test]
    fn unaffiliated_cleanup_is_a_distinct_operand_free_mode() {
        for values in [
            args(&["--clean-unaffiliated"]),
            args(&["-f", "--clean-unaffiliated"]),
        ] {
            let cli = Cli::parse(values).unwrap();
            assert!(cli.clean_unaffiliated);
            assert!(cli.is_cleanup());
            assert!(!cli.clean);
            assert!(cli.clean_apps.is_empty());
            assert!(cli.operands.is_empty());
        }
        let cli = Cli::parse(args(&["--", "--clean-unaffiliated"])).unwrap();
        assert!(!cli.is_cleanup());
        assert_eq!(cli.operands, args(&["--clean-unaffiliated"]));
    }

    #[test]
    fn unaffiliated_cleanup_rejects_other_modes_and_operands() {
        for values in [
            args(&["--clean-unaffiliated", "--clean"]),
            args(&["--clean", "--clean-unaffiliated"]),
            args(&["--clean-unaffiliated", "--clean-app", "codex"]),
            args(&["--clean-app=codex", "--clean-unaffiliated"]),
            args(&["--clean-unaffiliated", "/trash"]),
            args(&["/trash", "--clean-unaffiliated"]),
            args(&["--clean-unaffiliated", "--", "file"]),
            args(&["--clean-unaffiliated=app"]),
        ] {
            assert_eq!(Cli::parse(values).unwrap_err().code, 2);
        }
    }

    #[test]
    fn literal_unaffiliated_paths_and_apps_keep_their_meaning() {
        let cli = Cli::parse(args(&["--clean", "unaffiliated"])).unwrap();
        assert!(cli.clean);
        assert!(!cli.clean_unaffiliated);
        assert_eq!(cli.operands, args(&["unaffiliated"]));
        let cli = Cli::parse(args(&["--clean-app", "unaffiliated"])).unwrap();
        assert!(!cli.clean_unaffiliated);
        assert_eq!(cli.clean_apps, ["unaffiliated"]);
    }

    #[test]
    fn largest_cleanup_accepts_counts_and_optional_preview() {
        for values in [
            args(&["--clean-largest", "10"]),
            args(&["--clean-largest=10"]),
        ] {
            let cli = Cli::parse(values).unwrap();
            assert_eq!(cli.clean_largest, Some(10));
            assert!(cli.is_cleanup());
            assert!(!cli.dry_run);
            assert!(cli.operands.is_empty());
        }
        let cli = Cli::parse(args(&["--dry-run", "-f", "--clean-largest", "2"])).unwrap();
        assert_eq!(cli.clean_largest, Some(2));
        assert!(cli.dry_run && cli.force);
        let cli = Cli::parse(args(&["--", "--clean-largest", "--dry-run"])).unwrap();
        assert!(!cli.is_cleanup());
        assert_eq!(cli.operands, args(&["--clean-largest", "--dry-run"]));
    }

    #[test]
    fn largest_cleanup_requires_a_positive_bounded_integer() {
        for count in [
            "",
            "0",
            "-1",
            "+1",
            "1.5",
            "1e3",
            " 1",
            "ten",
            "184467440737095516160",
        ] {
            assert_eq!(
                Cli::parse(args(&["--clean-largest", count]))
                    .unwrap_err()
                    .code,
                2
            );
            assert_eq!(
                Cli::parse(args(&[&format!("--clean-largest={count}")]))
                    .unwrap_err()
                    .code,
                2
            );
        }
        assert_eq!(Cli::parse(args(&["--clean-largest"])).unwrap_err().code, 2);
        assert_eq!(
            Cli::parse(vec![
                "--clean-largest".into(),
                OsString::from_vec(vec![0xff])
            ])
            .unwrap_err()
            .code,
            2
        );
    }

    #[test]
    fn largest_cleanup_rejects_extra_operands_and_conflicting_modes() {
        for values in [
            args(&["--clean-largest", "2", "--clean"]),
            args(&["--clean", "--clean-largest=2"]),
            args(&["--clean-app=codex", "--clean-largest=2"]),
            args(&["--clean-largest=2", "--clean-app", "codex"]),
            args(&["--clean-largest=2", "--clean-unaffiliated"]),
            args(&["--clean-largest=2", "--clean-largest", "3"]),
            args(&["--clean-largest", "2", "/trash"]),
            args(&["/trash", "--clean-largest", "2"]),
            args(&["--clean-largest", "2", "--", "item"]),
            args(&["--dry-run"]),
            args(&["--dry-run", "--clean-unaffiliated"]),
            args(&["--dry-run", "--clean", "/trash/item"]),
        ] {
            assert_eq!(Cli::parse(values).unwrap_err().code, 2);
        }
    }

    #[test]
    fn combined_flags_are_unpacked() {
        let cli = Cli::parse(args(&["-rfv", "item"])).unwrap();
        assert!(cli.force);
        assert!(cli.recursive);
        assert!(cli.verbose);
        assert_eq!(cli.operands, args(&["item"]));
    }

    #[test]
    fn combined_tokens_are_unpacked_before_end_of_options() {
        let cli = Cli::parse(args(&["--", "-rf"])).unwrap();
        assert_eq!(cli.operands, args(&["-r", "-f"]));
    }

    #[test]
    fn borrowed_arguments_preserve_raw_bytes_and_combined_option_semantics() {
        let arguments = vec![
            OsString::from("-rf"),
            OsString::from("--"),
            OsString::from("-vi"),
            OsString::from_vec(b"raw\xff".to_vec()),
        ];
        let original = arguments.clone();
        let cli = Cli::parse(&arguments).unwrap();
        assert!(cli.force && cli.recursive);
        assert!(!cli.verbose);
        assert_eq!(
            cli.operands,
            vec![
                OsString::from("-v"),
                OsString::from("-i"),
                arguments[3].clone()
            ]
        );
        assert_eq!(arguments, original);
        let arguments = args(&["--clean-largest", "10", "--dry-run"]);
        let cli = Cli::parse(&arguments).unwrap();
        assert_eq!(cli.clean_largest, Some(10));
        assert!(cli.dry_run);
    }

    #[test]
    fn app_names_are_exact_and_deduplicated() {
        let cli = Cli::parse(args(&["--clean-app", "par", "par", "paru"])).unwrap();
        assert_eq!(cli.clean_apps, ["par", "paru"]);
    }

    #[test]
    fn later_interactive_option_wins() {
        let cli = Cli::parse(args(&["-i", "--interactive=never", "item"])).unwrap();
        assert_eq!(cli.interactive, InteractiveMode::Never);
    }

    #[test]
    fn compatibility_options_are_all_accepted() {
        let cli = Cli::parse(args(&[
            "-R",
            "-d",
            "--recursive",
            "--dir",
            "--preserve-root",
            "--preserve-root=all",
            "--one-file-system",
            "item",
        ]))
        .unwrap();
        assert!(cli.recursive);
        assert_eq!(cli.operands, args(&["item"]));
    }

    #[test]
    fn clean_modes_cannot_be_combined() {
        let error = Cli::parse(args(&["--clean", "--clean-app", "app"])).unwrap_err();
        assert_eq!(error.code, 2);
    }

    #[test]
    fn clean_app_requires_a_valid_name() {
        for values in [
            args(&["--clean-app"]),
            args(&["--clean-app="]),
            args(&["--clean-app", "bad/name"]),
        ] {
            assert_eq!(Cli::parse(values).unwrap_err().code, 2);
        }
        let invalid_utf8 = OsString::from_vec(vec![b'a', 0xff]);
        assert_eq!(
            Cli::parse(vec![OsString::from("--clean-app"), invalid_utf8])
                .unwrap_err()
                .code,
            2
        );
    }

    #[test]
    fn clean_app_equals_form_is_supported() {
        let cli = Cli::parse(args(&["--clean-app=codex"])).unwrap();
        assert_eq!(cli.clean_apps, ["codex"]);
    }

    #[test]
    fn unsupported_options_always_fail_closed() {
        for option in ["--unknown", "--no-preserve-root", "-x"] {
            assert_eq!(Cli::parse(args(&[option])).unwrap_err().code, 2);
        }
    }

    #[test]
    fn help_contains_every_required_section() {
        let help = help("trash");
        for heading in [
            "NAME",
            "SYNOPSIS",
            "DESCRIPTION",
            "OPTIONS",
            "OPERATION",
            "EXAMPLES",
            "FILES",
            "PATHS",
            "SECURITY NOTES",
            "EXIT STATUS",
            "AUTHORS",
        ] {
            assert!(help.lines().any(|line| line == heading));
        }
    }
}
