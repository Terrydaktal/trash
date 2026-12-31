# Security Model

## Protected Assets

- Source paths that the user intended to recover later.
- Files outside the selected trash root.
- Mounted filesystems nested below a trash target.
- Trash control files and active move runs.
- The distinction between recoverable movement and permanent deletion.

## Trust Boundary

A trash root must be a real directory on the expected filesystem, owned by the
effective user, and not writable by group or other users. Root executions require a
root-owned trash root. Custom roots additionally require a regular, private
`.trash-root` marker. Android emulated-storage permission checks retain their platform
exception.

On an initialized Linux filesystem only the root-owned container can register
accounts. Its private children must be real directories with mode 0700 and the
registered numeric owner. The container itself is never a run or cleanup
target. A directory occupying the legacy lock path blocks old cleanup clients.
All-user operations validate the registry and every account before dispatch,
then run ordinary audit or cleanup separately as each owner. They do not grant
root access to a user's writable metadata or lock during cleanup.

The root remains raw filesystem storage. Manually adding or deleting run directories
does not corrupt an index because there is no database. Malformed or blank metadata
cannot trigger an app match; a valid exact `(app)` folder prefix can still match.
For `--clean-unaffiliated`, missing or invalid attribution instead selects the
entry for deliberate permanent deletion. Metadata permission or I/O errors abort
that cleanup before any deletion; they are not treated as missing attribution.

## Safety Invariants

1. A failed trash move never falls back to permanent deletion.
2. A filesystem mountpoint is never accepted as a normal trash target.
3. A path already inside its expected trash root is never nested into another run.
4. Cleanup never follows a final symlink supplied as an exact path.
5. Exact-path cleanup validates all targets before deleting any of them.
6. Cleanup preserves `.trash.lock`, `.trash-root`, and nested mountpoints.
7. Unsupported options exit with status 2 instead of reaching `/bin/rm`.
8. Process exception and `--clean-app` matching use complete application names.
9. Cleanup and active moves cannot overlap because their locks conflict.
10. Native cleanup refuses mount crossings using `openat2` with `NO_XDEV`.
    Permission retries refresh mount checks and pass `--one-file-system` to `/bin/rm`.
11. Unaffiliated cleanup validates its full selection before deletion, including
    nested same-device bind mounts, and requires counted typed confirmation unless
    `--force` is explicitly supplied.
12. Largest-entry cleanup requires a complete size scan with no nested mounts,
    displays selected paths and sizes, and obtains counted confirmation unless
    forced. `--dry-run` never deletes and does not create or write a lock.

## Permanent Deletion Boundary

Only two paths deliberately execute `/bin/rm`:

- An exact process exception receives normal removal arguments unchanged. Explicit
  cleanup options never use this bypass.
- Permission recovery and abandoned-run cleanup receive only selected trash
  paths and fixed safety options. Ordinary cleanup uses native operations.

The small `permanent.rs` module centralizes cleanup invocation. Exception execution is
visible in `lib.rs` because it replaces the current process.

## Out of Scope

- Protecting commands that call `/bin/rm`, `unlink(2)`, or language filesystem APIs.
- Defending against the same effective user deliberately replacing files while the
  command runs.
- Recovering data after an explicit cleanup or process-exception bypass.
- Providing cryptographic integrity or tamper evidence for metadata.
