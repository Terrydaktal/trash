mod scan;

use std::io::{self, LineWriter, Write};
use std::path::Path;

use crate::config::Config;
use crate::error::{AppError, Result};
use crate::permanent;
use crate::platform::MountTable;
use crate::ui;

use super::super::locking::{LockMode, TrashLock};
use super::super::root;

pub fn clean_largest(
    config: &Config,
    mounts: &MountTable,
    force: bool,
    count: usize,
    dry_run: bool,
) -> Result<()> {
    let cwd = std::env::current_dir().map_err(|_| {
        AppError::operation("rm: cannot clean trash: failed to determine current directory")
    })?;
    let mountpoint = mounts.mountpoint_for(&cwd).map_err(|error| {
        AppError::operation(format!(
            "rm: cannot determine mountpoint for {cwd:?}: {error}"
        ))
    })?;
    let Some(root) = root::existing(config, &mountpoint)? else {
        return Ok(());
    };
    let _lock = if dry_run {
        TrashLock::read_only(&root.path)?
    } else {
        Some(TrashLock::acquire(&root.path, LockMode::Exclusive)?)
    };
    // Refresh after waiting for the lock rather than using an old mount snapshot.
    let mounts = MountTable::load()?;
    let selected = scan::largest(&root.path, root.device, &mounts, count)?;
    print_selection(&mut io::stderr().lock(), &root.path, &selected, dry_run).map_err(|error| {
        AppError::operation(format!(
            "rm: cannot display largest-entry selection: {error}"
        ))
    })?;
    if dry_run || selected.is_empty() {
        return Ok(());
    }
    let expected = format!("DELETE {} LARGEST", selected.len());
    ui::confirm_cleanup(
        force,
        &format!(
            "WARNING: type '{expected}' to permanently delete these entries and their contents: "
        ),
        &expected,
    )?;
    let paths = selected
        .into_iter()
        .map(|entry| entry.path)
        .collect::<Vec<_>>();
    if !permanent::remove_path_iter(&root.path, paths) {
        return Err(AppError::operation(
            "rm: cannot clean one or more largest trash entries: deletion failed",
        ));
    }
    Ok(())
}

fn print_selection(
    output: &mut impl Write,
    root: &Path,
    selected: &[scan::Entry],
    dry_run: bool,
) -> io::Result<()> {
    let mut output = LineWriter::new(output);
    writeln!(
        output,
        "Largest entries in {root:?} (allocated disk usage):"
    )?;
    for entry in selected {
        writeln!(
            output,
            "  {:>10} ({} bytes)  {:?}",
            ui::human_bytes(entry.disk_bytes),
            entry.disk_bytes,
            entry.path
        )?;
    }
    writeln!(output, "Selected {} top-level entries.", selected.len())?;
    if !selected.is_empty() {
        writeln!(
            output,
            "Shared hard links or reflinks can reduce the space actually reclaimed."
        )?;
    }
    if dry_run {
        writeln!(output, "Dry run: no entries deleted.")?;
    }
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::{print_selection, scan::Entry};
    use std::path::Path;

    #[test]
    fn preview_escapes_paths_and_reports_exact_allocated_bytes() {
        let mut output = Vec::new();
        print_selection(
            &mut output,
            Path::new("/trash"),
            &[Entry {
                disk_bytes: 1536,
                path: "/trash/line\nbreak".into(),
            }],
            true,
        )
        .unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("1.5 KiB (1536 bytes)"));
        assert!(output.contains(r#""/trash/line\nbreak""#));
        assert!(!output.contains("line\nbreak"));
        assert!(output.contains("Selected 1 top-level entries."));
        assert!(output.contains("Dry run: no entries deleted."));
    }

    #[test]
    fn preview_propagates_output_failures() {
        let mut output = &mut [][..];
        assert!(print_selection(&mut output, Path::new("/trash"), &[], false).is_err());
    }

    #[test]
    fn preview_coalesces_lines_and_reports_flush_failure() {
        #[derive(Default)]
        struct Writer {
            bytes: Vec<u8>,
            writes: usize,
            fail_flush: bool,
        }
        impl std::io::Write for Writer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.writes += 1;
                self.bytes.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                if self.fail_flush {
                    Err(std::io::Error::other("flush failed"))
                } else {
                    Ok(())
                }
            }
        }
        let selected = (0..10)
            .map(|index| Entry {
                disk_bytes: 512,
                path: format!("/trash/item-{index}").into(),
            })
            .collect::<Vec<_>>();
        let mut output = Writer::default();
        print_selection(&mut output, Path::new("/trash"), &selected, true).unwrap();
        assert_eq!(output.writes, 14);
        assert_eq!(
            output.bytes.iter().filter(|byte| **byte == b'\n').count(),
            14
        );
        output.fail_flush = true;
        assert!(print_selection(&mut output, Path::new("/trash"), &selected, true).is_err());
    }
}
