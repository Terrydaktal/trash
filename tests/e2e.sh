#!/bin/bash
set -euo pipefail

repo_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
tool="${TRASH_BIN:-$repo_dir/target/debug/trash}"

if [ ! -x "$tool" ]; then
	echo "e2e: binary is not executable: $tool" >&2
	echo "e2e: run 'cargo build' first or set TRASH_BIN" >&2
	exit 2
fi

for dependency in unshare mount jq flock script setpriv newuidmap newgidmap; do
	if ! command -v "$dependency" >/dev/null 2>&1; then
		echo "e2e: missing dependency: $dependency" >&2
		exit 2
	fi
done

# script(1) runs confirmations as namespace users. Their shells come from
# the test account database, not the caller's potentially private home.
unset SHELL

# Mapped UIDs cannot traverse a runner's private checkout. Open just the
# script and binary as the caller, without widening checkout permissions.
run_mapped() {
	unshare --map-auto --setuid 0 --setgid 0 -nm bash /proc/self/fd/8 /proc/self/fd/9 \
		8<"$repo_dir/tests/e2e/$1.sh" 9<"$tool"
}

run_mapped users
unshare -Urnm "$repo_dir/tests/e2e/namespace.sh" "$tool"
unshare -Urnm bash "$repo_dir/tests/e2e/fast_move.sh" "$tool"
unshare -Urnm "$repo_dir/tests/e2e/unaffiliated.sh" "$tool"
unshare -Urnm "$repo_dir/tests/e2e/largest.sh" "$tool"
run_mapped ownership
