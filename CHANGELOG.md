# Changelog

## Unreleased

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
