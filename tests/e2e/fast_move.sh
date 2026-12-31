#!/bin/bash
set -euo pipefail
mount -t tmpfs tmpfs /tmp
# Cover an existing host trash root, but never require or create one.
if [[ -e /trash || -L /trash ]]; then
	[[ -d /trash && ! -L /trash ]] || exit 1
	mount -t tmpfs tmpfs /trash
fi

tool="$1"
work=/tmp/trash-fast-move
mkdir -p "$work"
pass=0
fail=0
pid=""

cleanup() {
	if [ -n "$pid" ]; then
		kill "$pid" 2>/dev/null || true
		wait "$pid" 2>/dev/null || true
	fi
}
trap cleanup EXIT

check() {
	local name="$1"
	shift
	if "$@"; then
		printf 'PASS %s\n' "$name"
		pass=$((pass + 1))
	else
		printf 'FAIL %s\n' "$name" >&2
		fail=$((fail + 1))
	fi
}

wait_for_second_prompt() {
	local process="$1" log="$2" attempt
	for ((attempt = 0; attempt < 300; attempt++)); do
		if grep -Fq "move 'second'" "$log"; then
			return 0
		fi
		if ! kill -0 "$process" 2>/dev/null; then
			cat "$log" >&2
			return 1
		fi
		sleep 0.01
	done
	cat "$log" >&2
	return 1
}

mkdir "$work/simple"
printf original >"$work/simple/plain"
printf hidden >"$work/simple/.hidden"
raw=$'raw\xff'
printf raw >"$work/simple/$raw"
ln -s /proc "$work/simple/linked-mount"
ln -s missing "$work/simple/broken"
mkdir "$work/simple/tree"
printf nested >"$work/simple/tree/child"
(cd "$work/simple" && "$tool" -rf -- plain ./.hidden "$raw" linked-mount ./broken tree)
check fast_relative_targets_moved test "$(find "$work/simple" -mindepth 1 | wc -l)" -eq 0
check fast_relative_symlink_target_preserved test -d /proc
check fast_relative_payload_keeps_raw_bytes test "$(find /tmp/trash -name "$raw" -type f | wc -l)" -eq 1
check fast_relative_dangling_symlink_preserved test "$(find /tmp/trash -name broken -type l | wc -l)" -eq 1
check fast_relative_directory_keeps_contents test "$(find /tmp/trash -path '*/payload/tree/child' -type f | wc -l)" -eq 1
manifest=$(find /tmp/trash -name items.jsonl -print -quit)
check fast_manifest_keeps_original_dot_prefix jq -se 'any(.[]; .source == "./.hidden") and any(.[]; .source == "./broken")' "$manifest"
check fast_manifest_records_every_move test "$(wc -l <"$manifest")" -eq 6
# Keep each completed case separate until the private tmpfs goes away.
mv -T -- /tmp/trash "$work/simple-result"

mkdir "$work/bind"
printf external >"$work/external"
touch "$work/bind/mounted-file"
mount --bind "$work/external" "$work/bind/mounted-file"
status=0
(cd "$work/bind" && "$tool" -rf -- mounted-file >/dev/null 2>&1) || status=$?
check fast_relative_file_mount_is_refused test "$status" -ne 0
check fast_relative_file_mount_keeps_external_data test "$(cat "$work/external")" = external
umount "$work/bind/mounted-file"

mkdir "$work/low-fd"
for index in {1..512}; do
	printf data >"$work/low-fd/item-$index"
done
(
	ulimit -n 32
	cd "$work/low-fd"
	"$tool" -rf -- item-*
)
check fast_shared_handles_do_not_exhaust_fds test "$(find "$work/low-fd" -type f | wc -l)" -eq 0
check fast_low_fd_payload_has_every_file test "$(find /tmp/trash -path '*/payload/item-*' -type f | wc -l)" -eq 512
manifest=$(find /tmp/trash -name items.jsonl -print -quit)
check fast_low_fd_manifest_has_every_record test "$(wc -l <"$manifest")" -eq 512
mv -T -- /tmp/trash "$work/low-fd-result"

for scenario in renamed moved-inside; do
	base="$work/$scenario"
	mkdir "$base"
	printf first >"$base/first"
	printf original-second >"$base/second"
	control="$work/input-$scenario"
	log="$work/log-$scenario"
	mkfifo "$control"
	exec 3<>"$control"
	(cd "$base" && exec "$tool" -i -- first second <"$control" >"$log" 2>&1) &
	pid=$!
	printf 'y\n' >&3
	wait_for_second_prompt "$pid" "$log"
	check "fast_${scenario}_first_move_finished_before_rename" test ! -e "$base/first"
	if [ "$scenario" = renamed ]; then
		renamed="$work/renamed-live"
	else
		renamed=/tmp/trash/moved-inside-live
	fi
	mv -- "$base" "$renamed"
	mkdir "$base"
	printf replacement >"$base/second"
	printf 'y\n' >&3
	status=0
	wait "$pid" || status=$?
	pid=""
	exec 3>&-
	check "fast_${scenario}_does_not_touch_replacement_directory" test "$(cat "$base/second")" = replacement
	if [ "$scenario" = renamed ]; then
		check fast_renamed_cwd_operation_succeeds test "$status" -eq 0
		check fast_renamed_cwd_original_second_moved test ! -e "$renamed/second"
		second=$(find /tmp/trash -path '*/payload/second' -type f -print -quit)
		check fast_renamed_cwd_payload_has_original_data test "$(cat "$second")" = original-second
	else
		check fast_cwd_moved_inside_trash_is_refused test "$status" -ne 0
		check fast_cwd_moved_inside_trash_keeps_original_data test "$(cat "$renamed/second")" = original-second
		check fast_cwd_moved_inside_trash_has_no_second_manifest_record test "$(find /tmp/trash -name items.jsonl -exec cat {} + | wc -l)" -eq 1
	fi
	mv -T -- /tmp/trash "$work/$scenario-result"
done

mkdir -p "$work/trailing/tree" "$work/mixed/a" "$work/mixed/b"
printf child >"$work/trailing/tree/child"
(cd "$work/trailing" && "$tool" -rf -- tree/)
check fast_trailing_slash_fallback_moves_directory test ! -e "$work/trailing/tree"
check fast_trailing_slash_fallback_preserves_contents test "$(find /tmp/trash -path '*/payload/tree/child' -type f | wc -l)" -eq 1
printf a >"$work/mixed/a/same"
printf b >"$work/mixed/b/same"
(cd "$work/mixed" && "$tool" -rf -- a/same "$work/mixed/b/same")
check fast_mixed_paths_and_collisions_keep_both_files test "$(find /tmp/trash -path '*/payload/same*' -type f | wc -l)" -eq 2
printf 'FAST_MOVE_RESULT pass=%s fail=%s\n' "$pass" "$fail"
test "$fail" -eq 0
