# Architecture

## Goals

The implementation separates syntax handling from filesystem authority. Code that
parses untrusted command input cannot permanently delete data. The shared deletion
engine receives only paths already selected by a cleanup module.

## Modules

- `cli.rs` parses the supported GNU `rm` subset and owns help text.
- `config.rs` validates environment configuration and builds exact process exceptions.
- `process_chain.rs` walks `/proc` without spawning subprocesses.
- `attribution.rs` shares exact prefix/chain attribution between audit and
  unaffiliated cleanup; destructive selection propagates metadata I/O failures.
- `platform/linux.rs` parses mountinfo and wraps `renameat2(RENAME_NOREPLACE)`.
- `platform/directory.rs` owns close-on-exec directory handles, no-follow relative
  inspection, reusable syscall-name buffers, and allocation-reusing live cwd lookup.
- `trash/root.rs` locates, creates, and validates trusted trash roots.
- `trash/locking.rs` holds shared move locks or exclusive cleanup locks.
- `trash/run.rs` creates one private run for each affected mountpoint.
- `trash/metadata.rs` serializes audit records and parses cleanup metadata.
- `trash/move_item.rs` validates and atomically moves individual operands.
- `trash/cleanup/all.rs` snapshots direct entries once and excludes mounted trees.
- `trash/cleanup/apps.rs` performs one direct scan and exact app matching.
- `trash/cleanup/paths.rs` canonicalizes and validates all requested paths first.
- `trash/cleanup/selection.rs` snapshots direct entry names in compact byte chunks
  and expands paths only for bounded permanent-deletion batches.
- `trash/cleanup/unaffiliated.rs` selects unattributable direct entries, validates
  mount boundaries before confirmation, and preserves affiliated entries.
- `trash/cleanup/largest/` separates strict recursive sizing and bounded top-N
  selection from preview output, typed confirmation, and permanent deletion.
- `permanent.rs` dispatches native cleanup and permission recovery.
- `report/` handles `--audit` arguments, command output, and counting. `lib.rs`
  selects this read-only mode before rm exception dispatch.

## Move Pipeline

`lib.rs` validates configuration before reading process ancestry for normal removal.
Explicit cleanup skips unused ancestry inspection. An exact exception
replaces the current process with `/bin/rm` for normal removal requests only;
explicit cleanup options always go through trash's CLI parser and safety checks.

Normal movement creates `Metadata` once and a `Run` lazily for each mountpoint. Every
run owns its shared lock and open manifest. `move_item` rejects unsafe sources before
creating a run, chooses a collision-free payload destination, and uses an atomic
no-replace rename. A successful rename is not reported until the source no longer
exists and its manifest record has been attempted.

## Cleanup Pipeline

All cleanup modes resolve the trash root from the current filesystem and validate it
before acquiring an exclusive lock.

- Whole-root cleanup confirms once, snapshots direct non-control names without
  following symlinks, then refreshes mountinfo. Entries on another device or
  containing a mount at any depth are skipped, including same-device bind mounts.
  Safe siblings are still removed and skipped mounts cause a nonzero exit.
- App cleanup scans direct directories once, looks up exact `(app)` prefixes in a set,
  and parses `metadata.json` only for non-name matches. It checks mountinfo for
  nested mounts, then prompts with the run count without walking their contents.
- Path cleanup canonicalizes parent directories without following final symlinks,
  validates every target, deduplicates paths, confirms, then deletes.
- Unaffiliated cleanup scans direct entries once using shared audit attribution,
  skips metadata reads for usable prefixes, and fails closed on attribution I/O
  errors. It builds a set of top-level entries containing mounts from mountinfo,
  so even deeply nested same-device bind mounts are protected without walking
  payload trees. All targets are selected before confirmation or deletion.
- Largest-entry cleanup sizes every entry using allocated blocks and per-entry
  hardlink deduplication, retaining only N candidates in a heap. Ties use pathname
  order. Any scan error or nested mount aborts before confirmation or deletion.
  Its dry run uses the same selector under a read-only existing shared lock and
  never invokes the permanent-removal gateway, even when `--force` is present.

Native cleanup pins the validated root and uses fsx-core to enumerate directories
with `getdents64` and remove entries with `unlinkat`. Directory resolution uses
`openat2` with `BENEATH | NO_SYMLINKS | NO_XDEV`. The last completed child
retires its parent after checking its inode. Exact paths run in operand order.

Only whole-root and exact-path cleanup use `permanent/recovery.rs`. If the
native attempt fails only with permission errors,
recovery checks remaining directories for missing owner write permission rather
than interpreting localized diagnostics. It uses `openat2` relative to the root
with `BENEATH | NO_SYMLINKS | NO_XDEV` and checks ownership and changes mode on
the same descriptor. Unsupported resolution fails closed. The retry refreshes
mountinfo and includes only targets with repaired directories. On failure,
restoration rechecks the owner, inode and mode of surviving directories.

Recovery checks directory ownership with `O_PATH` before requesting read access.
If a failed tree contains a directory owned by a UID in the caller's first
delegated range, the retry for that tree runs through
`unshare --map-auto --map-root-user`. The OS mapping helpers enforce the account's
assignments. No special handling depends on a container directory name. The
ordinary retry and mapped retry use the same absolute removal binary and flags.

## Resource Usage

See [performance.md](performance.md) for paired move benchmarks and their limits.

Manifest JSON is serialized into a reusable run-local buffer and written and flushed
after each move. Metadata output is buffered and flushed before its atomic rename.
Source metadata and canonical locations are shared by mount and trash-root checks;
an active run retains its canonical root under its shared lock. Path cleanup reuses
its root location while still validating root trust for every requested path.

Every run keeps an open payload directory and native renames use its descriptor plus
a basename. Simple current-directory operands (`file` and `./file`) share a cwd
descriptor for no-follow inspection, rename, and post-move verification. Its actual
pathname is fetched for every target, so an externally renamed cwd or ancestor does
not leave stale mount/trash-root checks. Complex paths and trailing slashes keep the
existing canonical resolution and pathname fallbacks. Destination paths and syscall
names reuse session buffers; basenames and mount-table keys are borrowed, and run
selection uses one map entry lookup. Manifest source/destination text stays unchanged.

Metadata readers reuse their byte storage. App cleanup uses slice parsing for small
files and an unlimited streaming fallback for large legacy records; audit attribution
keeps its existing 1 MiB read limit and no-follow checks. Whole-root, app and
unaffiliated cleanup retain names in 64 KiB chunks (one extra byte per name),
expanding only bounded batches of absolute paths. Whole-root cleanup takes this
snapshot after confirmation; the other two need it to generate the prompt.
Directory stacks are reused between walks;
largest-entry hard-link sets are reset per candidate and oversized capacity is freed.
Audit hard-link accounting remains global. Selection previews are line-buffered and
flushed before confirmation or deletion. The CLI expands combined flags lazily and
borrows raw arguments during parsing without changing their recorded representation.

CI caches Cargo dependencies and build outputs using the Rust compiler identity and
dependency/workflow hashes; formatting, linting and all tests still run on cache hits.

## Concurrency

The worker budget is limited by available parallelism and storage type (HDD:
one, SSD or unknown: four, NVMe: eight). With at least 1,024 top-level entries
per worker, whole-root cleanup distributes disjoint batches across workers.
Otherwise the shared scheduler splits independent subtrees as they appear
and reuses the pool for later batches on the same pinned root. Outside a
worker pool, directories with at least 2,048 file entries can use one extra
worker if the budget permits. Both halves finish before directory removal.
The two levels do not run concurrently.
A failed batch stops dispatch; the exclusive trash lock stays held until all
in-flight workers finish. Entries added manually after the snapshot are not
part of this cleanup.

`trash --audit` resolves a root, reads application prefixes and optional execution
chains, walks each direct entry once, and aggregates content counts and byte sizes.
Its iterative walk does not follow descendant symlinks or nested mounts. It does
not create runs, manifests, or lock files. Read errors leave a partial report with
an unsuccessful exit status. The table and JSON outputs share the same counters.

The `.trash.lock` file uses advisory `flock` semantics. Move invocations hold shared
locks for the lifetime of their runs. Cleanup holds an exclusive lock from validation
through deletion. Lock files are opened with `O_NOFOLLOW | O_CLOEXEC`.
Reporting takes a shared lock through a read-only descriptor when the lock file
already exists, preventing cleanup during the scan but permitting concurrent moves.

## Platform Boundary

Linux mountpoints come from `/proc/self/mountinfo`, not device IDs alone. This detects
bind mounts that share a device number. Android root placement retains the previous
special paths for emulated storage and may use `mv` only when a rename reports
`EXDEV`.
