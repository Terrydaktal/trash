# Changelog

## Unreleased

- Added opt-in per-user trash via `--init-users USER`, with separate root and
  user directories, locks and root-only `--audit-all` / `--clean-all` commands.

- Cleanup now uses the shared fsx-core deletion engine. Independent branches
  of a single large run can be removed in parallel on solid-state storage.
  Normal trash moves still use rename. Cargo fetches a pinned fsx-core revision.

- `--clean` now retries read-only directories owned by the caller and uses a
  rootless user namespace for delegated container IDs. Exact-path cleanup
  also rejects nested bind mounts.
- Whole-root `--clean` takes one compact snapshot and reuses deletion buffers
  across up to eight workers. It skips entire entries containing nested mounts,
  including same-device bind mounts, while still cleaning safe siblings.
- App cleanup checks mountinfo to refuse matching runs that contain nested mounts,
  including same-device bind mounts, without walking their contents.
- Native moves now reuse payload directory descriptors and use a shared cwd anchor
  for simple relative operands, retaining no-follow inspection, live cwd resolution,
  mount/trash-root guards, collision protection and post-move source verification.
- Reused destination and syscall-name storage, borrowed basenames and mount-table
  keys, and reduced run selection to one map lookup per operand.
- Added fast-move regressions for cwd/ancestor renames during confirmation, cwd moved
  into trash, relative symlinks and bind mounts, raw filenames, exact manifest text,
  descriptor limits, inode identity, collisions and complex-path fallbacks.
- Reduced JSON write syscalls by buffering metadata and serializing each manifest
  record into reusable storage, while still writing and flushing after every move.
- Reused canonical source/root locations, metadata read buffers and traversal stacks;
  kept mount checks, no-follow protections, metadata limits and hard-link accounting.
- Stored app/unaffiliated cleanup selections as compact byte chunks, expanded paths
  only in bounded deletion batches, and replaced multi-app prefix loops with exact
  set lookups without changing confirmation counts or selection order.
- Line-buffered largest-entry previews with explicit error-checked flushing, skipped
  unused ancestry inspection for explicit cleanup, and expanded CLI flags lazily.
- Added compiler/dependency-keyed Cargo caching to CI without skipping validation.
- Added regressions for reusable buffers, large legacy metadata, complete JSON
  validation, immediate manifest writes, byte/count batching, non-UTF-8 selection
  names, symlink locations, per-candidate hard-link resets and preview flush failures.
- Added `trash --clean-largest N` to permanently remove the largest top-level
  entries on the current filesystem, ranked by recursive allocated disk usage,
  with a path/size preview and counted typed confirmation. `--dry-run` previews
  without deletion, including when combined with `-f`.
- Largest-entry selection retains only the top N candidates, deduplicates hard
  links within each entry, uses deterministic pathname tie-breaking, protects
  control files and symlink targets, and aborts on incomplete scans or nested mounts.
- Added `trash --clean-unaffiliated [-f]` to permanently remove loose and
  unattributable entries on the current filesystem using the audit's shared rules,
  with counted typed confirmation and no metadata reads for valid app prefixes.
- Unaffiliated cleanup preserves app-owned entries and trash control files, does
  not follow symlinks, and aborts before deletion on attribution I/O failures or
  selected entries containing nested mounts, including same-device bind mounts.
- Explicit cleanup options now bypass process-exception forwarding, keeping
  validation and confirmation active even under excepted applications.
- Added unaffiliated cleanup regressions for audit parity, exact app preservation,
  hidden and unusual names, confirmation, locks, ownership, nested mounts, custom
  roots, current-filesystem selection, and deletion batches exceeding 4,096 paths.
- Added read-only `trash --audit [--json] [ROOT]` reporting with per-app
  entry, recursive content, apparent-size, and allocated-disk totals, plus an
  unaffiliated category for loose or unattributable entries.
- Audit requests bypass permanent-removal exception dispatch and reject deletion
  options, with usage documented in both `trash --help` and `trash --audit --help`.
- Prefer recorded `codex`/`agy` ancestry over old shell labels in reports, preserve
  exact application names, and count hard-linked bytes only once across groups.
- Added reporting regressions for hidden files, manual archives, malformed metadata,
  sparse files, symlinks, read-only roots, permissions, and nested/bind mounts.

## 0.4.0 - 2026-08-31

- Replaced the monolithic Bash implementation with a modular Rust binary.
- Added native mount-table parsing and atomic no-replace renames.
- Replaced `find`/`awk`/`xargs` app cleanup with one native directory scan.
- Added bounded cleanup batches and exact metadata process-chain parsing.
- Strengthened same-device bind-mount, symlink-inside-trash, lock-symlink, marker,
  and unsafe-permission protections.
- Moved Bash and Fish integration snippets under `integrations/`.
- Preserved the previous Bash implementation under `reference/`.
- Expanded validation to 36 Rust unit tests, 151 namespace checks with real
  subordinate-ID ownership cases, and automated cleanup tests up to 500,000 entries.

## 0.3.0

- Added multi-path `--clean` and multi-app `--clean-app` cleanup.
- Accepted `--one-file-system` as a compatibility safety option.
- Allowed whole directories to be trashed without `-r`.
- Added exact process exceptions and grouped JSON audit records.
