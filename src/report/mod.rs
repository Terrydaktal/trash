mod scan;

use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;

use crate::config::Config;
use crate::error::{AppError, Result};
use crate::platform::MountTable;
use crate::trash::audit_path;
use crate::ui::human_bytes;

pub(crate) fn execute(arguments: impl Iterator<Item = OsString>) -> Result<u8> {
    let mut json = false;
    let mut path = None;
    let mut positional = false;
    for argument in arguments {
        match argument.to_str().filter(|_| !positional) {
            Some("--audit") => {}
            Some("--help" | "-h") => {
                print!("{HELP}");
                return Ok(0);
            }
            Some("--version" | "-V") => {
                println!("trash {}", crate::VERSION);
                return Ok(0);
            }
            Some("--json") => json = true,
            Some("--") => positional = true,
            _ if !positional && argument.as_encoded_bytes().starts_with(b"-") => {
                return Err(AppError::usage(format!(
                    "trash --audit: unsupported option '{}'",
                    argument.to_string_lossy()
                )));
            }
            _ if path.is_none() => path = Some(PathBuf::from(argument)),
            _ => {
                return Err(AppError::usage(
                    "trash --audit: expected at most one trash root",
                ));
            }
        }
    }
    let mounts = MountTable::load()?;
    let path = match path {
        Some(path) => path,
        None => {
            let cwd = std::env::current_dir().map_err(report_error)?;
            let mountpoint = mounts.mountpoint_for(&cwd).map_err(report_error)?;
            audit_path(&Config::from_env()?, &mountpoint)?
        }
    };
    let path = std::fs::canonicalize(&path).map_err(|error| {
        AppError::operation(format!(
            "trash --audit: cannot open '{}': {error}",
            path.display()
        ))
    })?;
    // An explicit container has the same meaning as the default. Explicit
    // paths to ordinary report fixtures still work independently of config.
    let path = if path.ends_with("trash")
        && path
            .parent()
            .is_some_and(|parent| mounts.is_known_mountpoint(parent))
        && path
            .join(".trash-users")
            .try_exists()
            .map_err(report_error)?
    {
        let config = Config::from_env()?;
        if config.trash_subdir != "trash" {
            return Err(AppError::operation(
                "trash --audit: unset TRASH_SUBDIR to audit a managed container",
            ));
        }
        audit_path(&config, path.parent().expect("mountpoint checked"))?
    } else {
        path
    };
    if io::stderr().is_terminal() {
        eprintln!(
            "Scanning {} (recursive file and folder counts)...",
            path.display()
        );
    }
    let report = scan::scan(&path, &mounts).map_err(report_error)?;
    let mut output = io::BufWriter::new(io::stdout().lock());
    if json {
        serde_json::to_writer_pretty(&mut output, &report)
            .map_err(|error| AppError::operation(format!("trash --audit: {error}")))?;
        writeln!(output).map_err(report_error)?;
    } else {
        render(&report, &mut output).map_err(report_error)?;
    }
    output.flush().map_err(report_error)?;
    for warning in &report.warnings {
        eprintln!("trash --audit: {warning}");
    }
    if !report.complete {
        eprintln!(
            "trash --audit: incomplete report: {} scan error(s)",
            report.total.errors
        );
    }
    Ok(u8::from(!report.complete))
}

fn report_error(error: io::Error) -> AppError {
    AppError::operation(format!("trash --audit: {error}"))
}

fn render(report: &scan::Report, output: &mut impl Write) -> io::Result<()> {
    let width = report
        .applications
        .iter()
        .filter_map(|group| group.application.as_ref())
        .map(String::len)
        .max()
        .unwrap_or(0)
        .max(12);
    writeln!(output, "Trash: {}", report.root)?;
    writeln!(
        output,
        "{:<width$} {:>9} {:>10} {:>9} {:>8} {:>7} {:>12} {:>12}",
        "Application", "Entries", "Files", "Folders", "Links", "Other", "Size", "Disk"
    )?;
    for group in &report.applications {
        row(
            group.application.as_deref().unwrap_or("unaffiliated"),
            &group.counts,
            width,
            output,
        )?;
    }
    row("root/control", &report.overhead, width, output)?;
    row("TOTAL", &report.total, width, output)?;
    writeln!(
        output,
        "\nEntries = runs or loose items; Files/Folders/Links/Other = recursive contents."
    )?;
    writeln!(
        output,
        "Size/Disk include audit overhead; hard-linked data is charged once, to the first group encountered."
    )?;
    if report.total.skipped_mounts > 0 {
        writeln!(
            output,
            "Skipped {} nested mount(s).",
            report.total.skipped_mounts
        )?;
    }
    if !report.complete {
        writeln!(
            output,
            "INCOMPLETE: {} scan error(s); totals are partial.",
            report.total.errors
        )?;
    }
    Ok(())
}

fn row(name: &str, counts: &scan::Counts, width: usize, output: &mut impl Write) -> io::Result<()> {
    writeln!(
        output,
        "{name:<width$} {:>9} {:>10} {:>9} {:>8} {:>7} {:>12} {:>12}",
        counts.entries,
        counts.files,
        counts.folders,
        counts.symlinks,
        counts.other,
        human_bytes(counts.apparent_bytes),
        human_bytes(counts.disk_bytes)
    )
}

const HELP: &str = "\
NAME
    trash --audit - summarize trash contents by application

SYNOPSIS
    trash --audit [--json] [--] [ROOT]
    trash --audit-all [--json]

DESCRIPTION
    Read a trash root and report application totals, including unaffiliated items.
    With no ROOT, use the current filesystem's trash directory, like trash --clean.
    ROOT must already exist. This command never creates or deletes trash entries.

OPTIONS
    --audit         Select read-only reporting; cannot combine with deletion flags.
    --audit-all     Root only: report each registered user on this filesystem.
                    JSON output is an array of individual reports.
    --json          Emit JSON with byte counts, totals, and scan warnings.
    -h, --help      Show this help.
    -V, --version   Show the version.
    --              Treat remaining arguments as paths.

OPERATION
    Assign each direct entry to one application using its (APP) prefix or its
    metadata.json invoked_by chain. Prefer an exact codex/agy prefix or chain
    member; otherwise use the prefix, then the nearest usable process name.
    Missing, blank, invalid, or oversized metadata falls back to the prefix or
    unaffiliated. Checkpoint manifest.json files do not establish attribution.

    Entries counts runs or loose top-level items. Files, Folders, Links and Other
    count recursive contents, including hidden entries. Recognized run wrappers,
    payload wrappers, metadata.json and items.jsonl are excluded from these counts.
    Size includes lstat sizes; Disk uses allocated blocks. Both include audit
    overhead. Root/control overhead is shown separately and included in TOTAL.
    Hard-linked data is counted once across groups, assigned to the first group
    encountered; counts still include every name. Reflink/shared extents may be
    counted more than once, so Disk is not a promise of reclaimable space.

    Rows are sorted by disk usage. No file contents are read except top-level
    metadata.json (at most 1 MiB). All files must be visited for recursive counts.
    An existing .trash.lock is opened read-only and shared-locked against cleanup.
    Moves/manual edits can still occur: this is a live scan, not an atomic snapshot.

EXAMPLES
    trash --audit
    trash --audit /trash
    trash --audit --json /media/lewis/disk/trash

FILES
    ROOT/(APP).../metadata.json   Optional application execution chain.
    ROOT/(APP).../payload/        Contents of a structured trash run.
    ROOT/.trash.lock              Optional existing advisory lock; never created.

PATHS
    TRASH_SUBDIR changes the default trash directory name, as in trash.
    A managed container selects the caller's private root. Other explicit paths
    override default placement. Descendant symlinks are not
    followed; nested mounts, including same-device bind mounts, are skipped.

SECURITY NOTES
    Read-only reporting; no rm bypasses or application exceptions are executed.
    Attribution is descriptive metadata and cannot prove which program ran a move.
    Unreadable or disappearing entries produce an incomplete report and status 1.

EXIT STATUS
    0   Scan completed within the selected filesystem boundary.
    1   Root/lock/output failure, or an incomplete scan.
    2   Invalid arguments or configuration.

AUTHORS
    Terrydaktal <9lewis9@gmail.com>
";
