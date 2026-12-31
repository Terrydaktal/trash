# Trash

`trash` is a Linux and Android `rm` replacement that moves targets into a trusted
trash root on the same filesystem instead of unlinking them. One invocation creates
one private run per affected mountpoint, preserving the original file tree and
recording JSON audit metadata.

The active implementation is a modular Rust binary. The previous Bash implementation
is retained only as a behavioral reference.

## Features

- Moves files, symlinks, and whole directory trees without recursive traversal.
- Refuses filesystem mountpoints and paths already inside a trash root.
- Creates collision-safe, private run directories grouped by command invocation.
- Records `metadata.json` and append-only `items.jsonl` audit data.
- Supports exact-path, whole-root, exact-application, unaffiliated, and largest-entry
  cleanup, with a non-destructive preview for largest-entry selection.
- Reports application file/folder counts and disk usage with `trash --audit`,
  including unaffiliated folders moved into trash manually.
- Scans application cleanup in one native directory pass and reads metadata only
  when the run-folder name does not already match.
- Uses shared locks for moves and exclusive locks for permanent cleanup.
- Validates trash-root ownership, permissions, device, markers, and symlink state.
- Accepts common GNU `rm` flags, including `-rf` and `--one-file-system`, while
  failing closed on unsupported safety-changing options.
- Bypasses trash through explicit `/bin/rm` only for configured process exceptions.

## Project Structure

```text
.
|-- Cargo.toml                  # Rust package, dependencies, and release profile
|-- Cargo.lock                  # Reproducible application dependency versions
|-- README.md                   # User, build, installation, and operation guide
|-- CHANGELOG.md                # User-visible release history
|-- CONTRIBUTING.md             # Development and validation workflow
|-- docs/
|   |-- architecture.md         # Module boundaries and execution pipelines
|   |-- metadata-format.md      # Run directory and JSON record contracts
|   |-- performance.md          # Move optimisation measurements and tradeoffs
|   `-- security-model.md       # Trust boundaries and safety invariants
|-- integrations/
|   |-- bash/trash.bash         # Bash aliases for rm and sudo rm
|   `-- fish/trash.fish         # Fish alias and sudo forwarding function
|-- reference/trash.bash        # Frozen pre-Rust implementation; not installed
|-- src/
|   |-- report/                 # Recursive counting and table/JSON output
|   |-- attribution.rs          # Shared audit and unaffiliated-cleanup attribution
|   |-- main.rs                 # Minimal process entry point
|   |-- lib.rs                  # Top-level dispatch and /bin/rm exception exec
|   |-- cli.rs                  # rm-compatible parser and complete help text
|   |-- config.rs               # Environment configuration and exception defaults
|   |-- process_chain.rs        # /proc ancestry and exact application detection
|   |-- platform/linux.rs       # Mount table parsing and no-replace rename syscall
|   |-- platform/directory.rs   # Anchored inspection/renames and reusable path buffers
|   `-- trash/
|       |-- root.rs             # Trash-root location and trust validation
|       |-- locking.rs          # Shared/exclusive advisory locking
|       |-- metadata.rs         # JSON metadata and manifest serialization
|       |-- run.rs              # Private run creation and lifecycle
|       |-- move_item.rs        # Target validation and atomic movement
|       `-- cleanup/            # Whole-root, app, exact-path, unaffiliated cleanup
|           `-- largest/        # Bounded top-N ranking and permanent cleanup/preview
|-- tests/
|   |-- report.rs               # Reporting CLI, attribution, counts, and size tests
|   |-- e2e.sh                  # Namespace test dependency check and runner
|   |-- e2e/
|   |   |-- namespace.sh        # Filesystem, CLI, locking, and failure regressions
|   |   |-- fast_move.sh        # Relative moves, fd limits, and live cwd rename safety
|   |   |-- unaffiliated.sh     # Unaffiliated selection, confirmation, safety tests
|   |   |-- largest.sh          # Size ranking, previews, mounts, and cleanup tests
|   |   `-- ownership.sh        # Subordinate-ID root/non-root ownership regressions
|   `-- scale.sh                # 100,000/500,000-entry cleanup regressions
`-- .github/workflows/ci.yml    # Formatting, lint, unit, and end-to-end CI
```

## Build

Requirements:

- Rust 1.88 or newer. Cargo fetches the pinned fsx-core revision with `delete` and `scan`.
- Linux with `openat2` support for native cleanup
- Linux or Android
- GNU `/bin/rm` for permission retries, abandoned runs and exception bypasses

```bash
cargo build --release
```

The output is `target/release/trash`.

## Install

Install with symbolic links so rebuilding the release binary updates both commands:

```bash
mkdir -p "$HOME/.local/bin"
ln -sfn "$PWD/target/release/trash" "$HOME/.local/bin/trash"
ln -sfn "$PWD/target/release/trash" "$HOME/.local/bin/rm"
```

Using the direct `rm` symlink affects processes that resolve `rm` through
`~/.local/bin`. For an interactive-shell-only replacement, link only `trash` and
load the relevant integration instead.

### Bash

Source [`integrations/bash/trash.bash`](integrations/bash/trash.bash) from
`~/.bashrc`:

```bash
source /home/lewis/Dev/trash/integrations/bash/trash.bash
```

### Fish

Source [`integrations/fish/trash.fish`](integrations/fish/trash.fish) from
`~/.config/fish/config.fish`:

```fish
source /home/lewis/Dev/trash/integrations/fish/trash.fish
```

Both integrations redirect interactive `rm`. They also route the exact
`sudo rm ...` form to `sudo /home/lewis/.local/bin/trash ...`; the root-owned trash
validation still applies.

## Private Trash

On Linux, run `sudo trash --init-users lewis` once from the filesystem you
want to configure. Replace `lewis` with a non-root local account. The mountpoint
must be root-owned and not group/other writable. Stop older Trash clients first.
Setup refuses busy locks, nested mounts and unexpected owners. It moves an
existing flat trash as a directory into its owner's slot, preserving its lock,
hidden entries and payload ownership. Old manifest destinations are historical:
insert the owner's directory after `/trash/` to locate those payloads.
If provisioning is interrupted, rerun the same `--init-users` command. A
root-owned `.trash-pending` record blocks normal operations until setup verifies
the original directory and finishes publication. Do not move staging directories
or remove that record by hand.

```text
/trash/             root:root    0755
|-- .trash-users    root-owned account registry
|-- .trash.lock/    guard against older clients
|-- lewis/          lewis:lewis  0700
`-- root/           root:root    0700
```

Each account has a separate lock and its own runs. Ordinary moves, audits
and cleanup use the effective UID, not the owner of the source. In particular,
`sudo trash --clean` only empties root's trash. Use `sudo trash --audit-all`
to review each registered account (an array with `--json`) or
`sudo trash --clean-all` for one confirmation covering all of them. Type
only the displayed container path (e.g. `/trash`) to confirm.
Each runs with that account's permissions; a failure can leave partial results.
Repeat setup to add a user. Other disks, custom roots and Android retain their
existing layouts. Place loose items inside your own directory.

## Usage

```bash
rm file.txt directory
rm -rf --one-file-system build-cache
trash --clean
trash -f --clean '/trash/lewis/(agy)run/payload/file.txt'
trash -f --clean-app agy codex
trash --clean-unaffiliated
trash --clean-largest 10 --dry-run
trash --help
trash --audit /trash
```

Directories do not require `-r`; they are renamed as complete trees. Shell globbing
still happens before `trash` runs, so `*` includes exactly the paths selected by the
calling shell.

## Trash Breakdown

`trash --audit` scans the current filesystem's trash root. Supply an explicit root
to inspect a different one. It does not move or delete anything:

```bash
trash --audit /trash
trash --audit --json /trash
trash --audit /media/lewis/disk/trash
trash --audit --help
```

The default output is a table sorted by allocated disk usage. Each application has
one row with `Entries`, `Files`, `Folders`, `Links`, `Other`, `Size`, and `Disk`, plus
an always-present `unaffiliated` row and a total. `Entries` counts direct runs or
loose items; the other counts describe their recursive contents, including hidden
items. Recognized run directories, `payload/` wrappers, and their audit files are
excluded from content counts. Their bytes still contribute to the application's
size. The `root/control` row accounts for the root directory and control files.

Audit mode is selected before process-exception handling and never invokes
`/bin/rm`. Combining `--audit` with cleanup or deletion flags is rejected.
`--json` is accepted only in audit mode.

Attribution prefers an exact `(codex)`/`(agy)` prefix, then an exact `codex`/`agy`
member of `metadata.json`'s `invoked_by` chain, then the recorded `(APP)` prefix,
then the nearest usable chain member. This corrects older `(bash)` labels when the
chain records an agent. Each entry belongs to one group, so groups do not overlap. `--clean-app`
uses this same attribution for run folders, then rechecks each selected identity,
application and mount before removing any runs.
Missing, malformed or oversized metadata falls back to the prefix or
`unaffiliated`. Audit can also fall back when metadata is unreadable.
If `--clean-app` cannot read a record needed to determine ownership, it stops
before deleting any runs. It does not need to read the payload to count matches.
Ordinary checkpoint `manifest.json` files are never used for
attribution. A plain move into your private trash therefore appears as unaffiliated unless
the folder already carries an application prefix or usable trash metadata.

`Size` sums apparent sizes; `Disk` sums allocated blocks. Hard-linked data is charged
once across the report, to the first group encountered, while every name is counted.
Reflink/shared extents can still be charged more than once, so disk usage is not a
guarantee of space reclaimed by deletion. Symlinks are counted without following
them, and nested mounts (including same-device bind mounts) are excluded.

JSON uses `application: null` for unaffiliated items, exact `apparent_bytes` and
`disk_bytes` values, an `overhead` object, and a `total` object. `complete: false`,
`errors`, and bounded `warnings` identify partial scans; those return status 1.
`skipped_mounts` reports deliberately excluded mounts. Missing roots also return 1.

The scan reads only directory entries, file attributes, and top-level metadata
(limited to 1 MiB per file). It visits all contents to obtain recursive counts and
keeps only the current directory branch and multiply-linked inode identities in
memory. It opens an existing `.trash.lock` read-only and holds a shared lock against
cleanup; it never creates a lock. Concurrent moves or manual edits can still change
the tree during a report, so this is a live view rather than an atomic snapshot.

## Unaffiliated Cleanup

```bash
trash --audit                 # Review the current filesystem's trash first
trash --clean-unaffiliated    # Permanently remove its unaffiliated entries
```

This selects the audit's `unaffiliated` category: loose files and symlinks, manually
moved directories, and runs without a usable `(APP)` prefix or `invoked_by` chain.
Hidden entries and all contents of selected directories are included. Selection
uses only top-level names and metadata, not a recursive size scan. Valid app
prefixes skip metadata reads entirely. An application literally named `unaffiliated`
is affiliated and is not selected; `--clean-app unaffiliated` retains its exact
application-matching meaning, and `--clean unaffiliated` still denotes a path.

The command accepts no paths or app names and cannot be combined with another
cleanup mode or `--audit`. It uses the trash on the current working directory's
filesystem. It validates all candidates under an exclusive lock before deleting
anything, then asks you to type `DELETE N UNAFFILIATED`, where `N` is the number of
top-level entries. `trash -f --clean-unaffiliated` skips that prompt only. A missing
trash root or no matches succeeds without prompting or creating a trash root.

Trash control files (`.trash.lock` and `.trash-root`) and affiliated entries are
preserved. Symlinks are removed without following their targets. Nested mounts,
including same-device bind mounts anywhere inside a selected directory, abort the
operation before any deletion. Unlike the descriptive audit, cleanup also aborts
if metadata needed for attribution cannot be read due to permissions or I/O errors;
it never treats those errors as permission to delete. Missing, blank, malformed,
oversized, and non-regular metadata use the audit's normal fallback rules.

## Largest-Entry Cleanup

```bash
trash --clean-largest 10 --dry-run  # Preview the ten largest top-level entries
trash --clean-largest 10            # List them, confirm, then permanently delete
trash -f --clean-largest 10         # Same deletion, without confirmation
```

The command uses the current working directory's filesystem trash. Every direct
run folder or loose file, directory, or symlink is one entry. Entire run folders
are selected, not individual files inside their `payload/`. Both affiliated and
unaffiliated entries, including hidden entries, are eligible; `.trash.lock` and
`.trash-root` are always preserved. No paths, application filters, or other cleanup
modes can be combined with this command. `N` must be a positive integer;
`--clean-largest=N` also works. When fewer than N entries exist, it selects them all.
A missing or empty trash root succeeds without prompting.

Ranking uses recursive allocated disk usage (`st_blocks * 512`), like the audit's
`Disk` column, not apparent file length. This prevents a huge sparse file from
outranking genuinely large allocated data. Directory and metadata storage counts
toward each run. Hard links are counted once within each candidate, independently
across candidates, so shared data can contribute to more than one entry's ranking.
Reflinks and links outside the selected entries can also reduce the space actually
freed. Equal-sized entries are ordered by pathname bytes for repeatable selection.

Selected paths and human-readable/exact sizes are printed to stderr. Real cleanup
requires typing `DELETE N LARGEST`, using the actual selected count. `-f` skips only
confirmation. `--dry-run` is available only with `--clean-largest` and never deletes,
even if `-f` is also supplied; it uses an existing shared lock read-only and never
creates a lock. Real cleanup holds an exclusive lock throughout scanning,
confirmation, and deletion. A preview can become outdated if moves or manual
changes occur; a later deletion command scans again.

The scan visits all contents without opening regular file contents, following
symlinks, or crossing mounted filesystems. Any read/stat error or nested mount,
including a same-device bind mount, aborts before deletion rather than using an
incomplete ranking. It retains only the best N candidates, current directory
branch, and current entry's multiply-linked inode identities, not every path.

## Configuration

`TRASH_SUBDIR` selects one safe directory name at each mountpoint. The default is
`trash`, producing `/trash` for the root filesystem and `MOUNTPOINT/trash` elsewhere.
A custom root requires a private `.trash-root` marker.

`TRASH_EXCEPTIONS` adds whitespace-separated exact process names to the permanent
bypass list:

```bash
export TRASH_EXCEPTIONS="custom-cleaner another-cleaner"
```

Built-in exceptions are `paru`, `makepkg`, `yay`, and `trigger.sh`. `netmgr` is a
hardcoded exception. For normal removal, an exception executes `/bin/rm` with the
original arguments; substring matches such as `par` versus `paru` are never used.
Explicit cleanup modes always use trash's own validation and confirmation instead
of forwarding their options to `/bin/rm` through an exception.

## Operation Pipelines

Normal movement receives `rm`-style options and path operands. It executes in this
order:

1. Validate configuration and inspect the parent process chain.
2. Execute `/bin/rm` only when an exact exception is found.
3. Parse options and fail closed on unsupported input.
4. Resolve each source against `/proc/self/mountinfo` and reject mountpoints or trash
   contents.
5. Validate or create the mountpoint's trusted trash root and acquire a shared lock.
6. Create a private run, atomically rename each item without replacement, and append
   its source/destination record.
7. Remove empty runs created by skipped or failed operations.

Cleanup receives the current working directory plus either no operands, exact trash
paths, or exact app names. It validates the relevant root, acquires an exclusive
lock, obtains typed confirmation unless `--force` is present, and sends bounded
batches to the shared native deletion engine. Whole-root `--clean` scans the
direct entries once after confirmation. Independent subtrees can be deleted
in parallel, even inside a single run. The worker limit is one on rotational
storage, four on SSD or unknown storage, and eight on NVMe.
An entry containing a mount is left intact, safe siblings are removed,
and the command reports failure. Cleanup never substitutes a database for the
files stored under trash.

If deletion leaves read-only directories behind, `--clean` (with or without
paths) can retry once without elevated privileges. It adds only owner write
permission to nonempty directories you own within the selected trees. It does
not change regular files, follow symlinks, cross mounts, or modify parents
outside the selection. If the retry fails, it tries to restore the original
permissions on surviving directories. Items already deleted cannot be restored.

For rootless container layers, the retry can use a user namespace when a
remaining directory belongs to your first subordinate UID range. This needs
`getsubids`, util-linux `unshare`, working UID/GID mapping helpers and enabled
user namespaces. It does not take ownership of the files or run as host root.
Missing mappings or unavailable helpers leave unresolved failures visible.

## Inputs and Outputs

Inputs are command-line options, path operands, `PWD`, `TRASH_SUBDIR`,
`TRASH_EXCEPTIONS`, `/proc` process data, and `/proc/self/mountinfo`.

Outputs are exit status and diagnostics plus one run directory per touched
mountpoint:

```text
MOUNTPOINT/trash/USER/   # omit USER/ on a flat filesystem
|-- .trash.lock
`-- (app)name-2026-08-31_12-00-00-pid-1234.A1b2C3d4/
    |-- metadata.json
    |-- items.jsonl
    `-- payload/
        `-- original-name
```

Raw files and directories remain directly recoverable from `payload/`; no database
is required to read or restore them. See [the metadata contract](docs/metadata-format.md).

## Scope

The tool only affects commands that resolve to this binary or an interactive alias.
Programs using `unlink(2)`, language filesystem APIs, or an absolute `/bin/rm` path
still delete permanently. Package managers and build tools may bypass shell aliases.

## Testing

Run checks in this order:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets
cargo build
shellcheck tests/e2e.sh tests/e2e/*.sh tests/scale.sh integrations/bash/trash.bash reference/trash.bash
shfmt -d tests/e2e.sh tests/e2e/*.sh tests/scale.sh integrations/bash/trash.bash
env -u TRASH_EXCEPTIONS ./tests/e2e.sh
cargo build --release
TRASH_BIN="$PWD/target/release/trash" ./tests/scale.sh
```

The end-to-end suite requires `unshare`, subordinate UID/GID mappings, `mount`,
`flock`, `script`, `setpriv`, `jq`, and GNU file utilities. It mounts temporary
filesystems inside private user/mount namespaces and does not modify the host
`/trash` directory. The scale suite checks name-based cleanup at 100,000 and 500,000
entries, metadata-based cleanup of 100,000 entries while preserving a run owned
by another app, and whole-root cleanup at 100,000 entries. `TRASH_SCALE_MAX_MS`
changes its default 60-second per-cleanup ceiling.

## Security

Cleanup permanently deletes data. Unsupported options do not fall through to
`/bin/rm`; only cleanup and exact process exceptions cross that boundary. Review
[the security model](docs/security-model.md) before changing root validation,
mountpoint detection, locking, or cleanup behavior.
