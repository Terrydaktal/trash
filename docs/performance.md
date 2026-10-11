# Move Performance

## Optimisations

Native moves use `renameat2(RENAME_NOREPLACE)` relative to an open payload
directory. Simple current-directory operands (`file` and `./file`) also share an
open source directory for inspection, movement, and completion verification.
Nested paths, absolute paths, and trailing slashes retain their existing path
resolution semantics.

Basenames and mount-table keys are borrowed. Path and syscall-string buffers are
reused between operands, and run selection uses one hash-map entry lookup.

These changes do not remove mountpoint checks, trash-root checks, source-absence
verification, or per-item manifest writes. The current directory's pathname is
refreshed for each operand so an external directory rename cannot leave a stale
path in those safety checks.

## SSD Benchmark

Measured on 2026-10-10 with the release profile and Rust 1.90.0, on the host's
encrypted NVMe-backed ext4 filesystem. The baseline was the release binary saved
immediately before these three optimisations; it already included the earlier
cleanup, serialization, and allocation optimisations.

All times below are median command-return latency in milliseconds, including
process startup. Positive improvement means lower latency.

| Workload | `/bin/rm` | Before | After | Improvement |
| --- | ---: | ---: | ---: | ---: |
| One 4 KiB file | 0.378 | 0.591 | 0.593 | -0.3% |
| One fully written 1 GiB file | 29.510 | 1.063 | 1.135 | -6.8% |
| One allocated, unwritten 4 GiB file | 0.614 | 0.858 | 0.787 | 8.3% |
| 1,000 individual 4 KiB files | 4.043 | 9.311 | 9.205 | 1.1% |
| 10,000 individual 4 KiB files | 42.348 | 95.662 | 87.694 | 8.3% |
| 10,000 nested-path 4 KiB files | 40.347 | 90.485 | 88.032 | 2.7% |
| One directory containing 10,000 4 KiB files | 38.833 | 0.909 | 1.115 | -22.7% |

Each workload used nine rounds, except the single 4 KiB file, which used fifteen.
The order of the three binaries rotated between rounds. Each command received a
fresh fixture with equivalent names and paths; fixture creation, argument-list
construction, and cleanup were outside the timed interval. The written 1 GiB
fixture was flushed with `fdatasync` before timing; the 4 GiB fixture was created
with `posix_fallocate` and contained unwritten extents, not 4 GiB of written data.

Private user/mount namespaces isolated the fixture's trash root and hid the real
`/trash`. Checks after each command verified source absence, payload file counts,
manifest record counts, and the first moved file's inode, device, size, and block
count. A whole-directory move creates one manifest record, not one per child.

The clearest benefit in this run was moving 10,000 individual current-directory
files. Improvements for smaller workloads were slight or within run-to-run
variation. Whole-directory moves gained no traversal saving because they already
needed only one rename: their median increased by about 0.2 ms with the extra
directory handles. Their before/after ranges overlapped (0.757-1.444 ms versus
0.928-1.567 ms). These measurements do not establish that every workload is faster.

The comparison with `/bin/rm` is not equivalent work: trash retains file data and
records metadata, while permanent deletion unlinks files and reclaims storage.
Cached data and filesystem state can affect unlink latency substantially. These
are warm-cache command-return measurements, not cold-cache, durable-write, or
secure-erasure benchmarks.

## Syscall Check

An isolated trace of 100 simple operands found 105 `readlink` calls before and
five after: the per-file leaf-path probe was eliminated. Native renames used
source and payload directory descriptors with `RENAME_NOREPLACE`.

There were still 100 `getcwd` calls, 100 native renames, and 101 writes in both
versions. The combined `statx`/`newfstatat` count also remained 225: the fast path
changes the inspection syscall, not the number of safety and completion checks.
Trace timing is not used as a throughput benchmark.

## Verification

Both debug and release passed 71 unit tests, 12 reporting integration tests, and
399 end-to-end assertions (482 checks per profile). Regression coverage includes
hidden and non-UTF-8 filenames, broken symlinks, mounted-file refusal, destination
collisions, low descriptor limits, and current-directory relocation during an
interactive move. The 100,000/500,000-entry scale checks also passed.
