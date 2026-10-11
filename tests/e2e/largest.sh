#!/bin/bash
set -euo pipefail
mount -t tmpfs tmpfs /tmp
cd /tmp
unset TRASH_SUBDIR TRASH_EXCEPTIONS

tool="$1"
work=/tmp/trash-largest-test
mkdir -p "$work/outside"
pass=0
fail=0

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

check_status() {
	local name="$1" expected="$2" status=0
	shift 2
	"$@" >"$work/last.out" 2>"$work/last.err" || status=$?
	check "$name" test "$status" -eq "$expected"
	if [ "$status" -ne "$expected" ]; then
		cat "$work/last.err" >&2
	fi
}

check_status largest_missing_root_succeeds 0 "$tool" --clean-largest 10
check largest_missing_root_not_created test ! -e /tmp/trash
mkdir -m 0700 /tmp/trash
check_status largest_empty_preview_succeeds 0 "$tool" --clean-largest 10 --dry-run
check largest_empty_preview_creates_no_lock test ! -e /tmp/trash/.trash.lock
check_status largest_empty_cleanup_needs_no_confirmation 0 "$tool" --clean-largest 10

# The largest candidate is a complete run with two files, not the largest file.
mkdir -p '/tmp/trash/(codex)run/payload/.hidden-dir' /tmp/trash/loose-directory
dd if=/dev/zero of='/tmp/trash/(codex)run/payload/one' bs=1024 count=20 status=none
dd if=/dev/zero of='/tmp/trash/(codex)run/payload/.hidden-dir/two' bs=1024 count=20 status=none
dd if=/dev/zero of=/tmp/trash/.hidden-large bs=1024 count=32 status=none
dd if=/dev/zero of=/tmp/trash/loose-directory/file bs=1024 count=16 status=none
printf small >/tmp/trash/small
truncate -s 1T /tmp/trash/sparse
dd if=/dev/zero of="$work/outside/huge" bs=1024 count=1024 status=none
ln -s "$work/outside" /tmp/trash/huge-link
ln -s "$work/missing" /tmp/trash/broken-link
mkfifo /tmp/trash/fifo
dd if=/dev/zero of=/tmp/trash/.trash-root bs=1024 count=128 status=none
chmod 0600 /tmp/trash/.trash-root
check_status largest_preview_with_force_never_deletes 0 "$tool" --clean-largest 2 --dry-run -f
check largest_preview_lists_whole_run grep -Fq '/tmp/trash/(codex)run"' "$work/last.err"
check largest_preview_lists_hidden_entry grep -Fq '/tmp/trash/.hidden-large"' "$work/last.err"
check largest_sparse_file_does_not_win test "$(grep -Fc '/tmp/trash/sparse"' "$work/last.err")" -eq 0
check largest_does_not_follow_large_symlink test "$(grep -Fc '/tmp/trash/huge-link"' "$work/last.err")" -eq 0
check largest_preview_preserves_contents test -f '/tmp/trash/(codex)run/payload/one'
check_status largest_nonterminal_requires_force 1 "$tool" --clean-largest 2
check largest_nonterminal_preserves_contents test -f /tmp/trash/.hidden-large
check_status largest_rejects_invalid_count 2 "$tool" --clean-largest 0 -f
check_status largest_rejects_extra_path 2 "$tool" --clean-largest 2 -f /tmp/trash/small
check_status largest_rejects_combined_cleanup 2 "$tool" --clean-unaffiliated --clean-largest 2 -f
check_status largest_rejects_combined_audit 2 "$tool" --audit --clean-largest 2
check_status largest_rejects_combined_audit_reversed 2 "$tool" --clean-largest 2 --audit
check_status largest_rejects_standalone_dry_run 2 "$tool" --dry-run /tmp/trash/small

# shellcheck disable=SC2016 # $1 is expanded by the child shell.
check_status largest_wrong_confirmation_fails 1 \
	bash -c 'printf "WRONG\n" | script -qefc "\"$1\" --clean-largest 2" /dev/null' bash "$tool"
check largest_wrong_confirmation_preserves_selection test -f /tmp/trash/.hidden-large
# shellcheck disable=SC2016 # $1 is expanded by the child shell.
check_status largest_exact_confirmation_succeeds 0 \
	bash -c 'printf "DELETE 2 LARGEST\n" | script -qefc "\"$1\" --clean-largest 2" /dev/null' bash "$tool"
check largest_removes_whole_run test ! -e '/tmp/trash/(codex)run'
check largest_removes_second_ranked_entry test ! -e /tmp/trash/.hidden-large
check largest_preserves_lower_ranked_directory test -f /tmp/trash/loose-directory/file
check largest_preserves_small_file test -f /tmp/trash/small
check largest_preserves_control_files test -f /tmp/trash/.trash-root
check_status largest_cleanup_more_than_available_succeeds 0 "$tool" --clean-largest=999 -f
check largest_cleanup_includes_zero_sized_entries test ! -e /tmp/trash/sparse
check largest_cleanup_removes_final_symlink test ! -L /tmp/trash/huge-link
check largest_cleanup_removes_broken_symlink test ! -L /tmp/trash/broken-link
check largest_cleanup_preserves_outside_file test -f "$work/outside/huge"
check largest_cleanup_preserves_lock test -f /tmp/trash/.trash.lock

# Shared data counts once within each tree, independently between trees.
mkdir -p /tmp/trash/many-links /tmp/trash/real-large
dd if=/dev/zero of=/tmp/trash/many-links/original bs=1024 count=8 status=none
for index in $(seq 1 8); do
	ln /tmp/trash/many-links/original "/tmp/trash/many-links/link-$index"
done
dd if=/dev/zero of=/tmp/trash/real-large/file bs=1024 count=24 status=none
check_status largest_deduplicates_hardlinks_within_tree 0 "$tool" --clean-largest 1 -f
check largest_actual_large_tree_removed test ! -e /tmp/trash/real-large
check largest_repeated_links_did_not_inflate_size test -f /tmp/trash/many-links/original
"$tool" --clean-largest 1 -f >/dev/null 2>&1
dd if=/dev/zero of=/tmp/trash/b-link bs=1024 count=8 status=none
ln /tmp/trash/b-link /tmp/trash/a-link
printf smaller >/tmp/trash/third
check_status largest_counts_cross_entry_links_independently 0 "$tool" --clean-largest 2 --dry-run
check largest_first_shared_entry_selected grep -Fq '/tmp/trash/a-link"' "$work/last.err"
check largest_second_shared_entry_selected grep -Fq '/tmp/trash/b-link"' "$work/last.err"
check_status largest_equal_sizes_use_path_order 0 "$tool" --clean-largest 1 -f
check largest_tie_removes_alphabetically_first test ! -e /tmp/trash/a-link
check largest_tie_preserves_other_hardlink test -f /tmp/trash/b-link
"$tool" --clean-largest 99 -f >/dev/null 2>&1

printf named >'/tmp/trash/--option-like'
printf named >/tmp/trash/$'line\nbreak'
printf named >/tmp/trash/$'nonutf-\xff'
check_status largest_handles_unusual_names 0 "$tool" --clean-largest 99 --dry-run
check largest_preview_escapes_newlines grep -Fq 'line\nbreak' "$work/last.err"
check_status largest_deletes_unusual_names 0 "$tool" --clean-largest 99 -f
check largest_deletes_option_like_name test ! -e '/tmp/trash/--option-like'
check largest_deletes_nonutf_name test ! -e /tmp/trash/$'nonutf-\xff'

printf data >/tmp/trash/configured-exception
check_status largest_configured_exception_uses_cleanup 0 \
	env TRASH_EXCEPTIONS=bash "$tool" --clean-largest 1 -f
check largest_configured_exception_deleted_selection test ! -e /tmp/trash/configured-exception
cat >"$work/netmgr" <<'EOF'
#!/bin/bash
"$1" --clean-largest 1 -f
status=$?
exit "$status"
EOF
chmod +x "$work/netmgr"
printf data >/tmp/trash/hardcoded-exception
check_status largest_hardcoded_exception_uses_cleanup 0 "$work/netmgr" "$tool"
check largest_hardcoded_exception_deleted_selection test ! -e /tmp/trash/hardcoded-exception

printf data >/tmp/trash/locked-item
exec {shared_lock_fd}>>/tmp/trash/.trash.lock
flock -s "$shared_lock_fd"
"$tool" --clean-largest 1 -f >"$work/locked.out" 2>"$work/locked.err" &
cleanup_pid=$!
sleep 0.2
check largest_cleanup_waits_for_active_moves kill -0 "$cleanup_pid"
check largest_lock_wait_preserves_data test -f /tmp/trash/locked-item
flock -u "$shared_lock_fd"
wait "$cleanup_pid"
exec {shared_lock_fd}>&-
check largest_cleanup_finishes_after_unlock test ! -e /tmp/trash/locked-item

for mount_kind in direct-bind direct-file nested-bind nested-tmpfs; do
	printf data >/tmp/trash/would-delete
	mkdir -p /tmp/trash/mounted-entry/nested/deep
	case "$mount_kind" in
	direct-bind)
		target=/tmp/trash/mounted-entry
		mount --bind "$work/outside" "$target"
		;;
	direct-file)
		target=/tmp/trash/mounted-file
		: >"$target"
		mount --bind "$work/outside/huge" "$target"
		;;
	nested-bind)
		target=/tmp/trash/mounted-entry/nested/deep
		mount --bind "$work/outside" "$target"
		;;
	nested-tmpfs)
		target=/tmp/trash/mounted-entry/nested/deep
		mount -t tmpfs tmpfs "$target"
		printf data >"$target/file"
		;;
	esac
	check_status "largest_refuses_${mount_kind}" 1 "$tool" --clean-largest 99 -f
	check "largest_${mount_kind}_aborts_before_deletion" test -f /tmp/trash/would-delete
	check "largest_${mount_kind}_preserves_outside_data" test -f "$work/outside/huge"
	check_status "largest_preview_rejects_incomplete_${mount_kind}_ranking" 1 "$tool" --clean-largest 1 --dry-run
	umount "$target"
	"$tool" --clean-largest 99 -f >/dev/null 2>&1
done

printf data >/tmp/trash/safe
chmod 0777 /tmp/trash
check_status largest_rejects_unsafe_root 1 "$tool" --clean-largest 1 -f
check largest_unsafe_root_preserves_data test -f /tmp/trash/safe
chmod 0700 /tmp/trash
mv /tmp/trash/.trash.lock "$work/saved-lock"
ln -s "$work/outside/huge" /tmp/trash/.trash.lock
check_status largest_rejects_symlink_lock 1 "$tool" --clean-largest 1 -f
check_status largest_preview_rejects_symlink_lock 1 "$tool" --clean-largest 1 --dry-run
check largest_symlink_lock_preserves_data test -f /tmp/trash/safe
unlink /tmp/trash/.trash.lock
mv "$work/saved-lock" /tmp/trash/.trash.lock
mv /tmp/trash "$work/saved-root"
ln -s "$work/outside" /tmp/trash
check_status largest_rejects_symlink_root 1 "$tool" --clean-largest 1 -f
check largest_symlink_root_preserves_outside test -f "$work/outside/huge"
unlink /tmp/trash
mv "$work/saved-root" /tmp/trash

mkdir -m 0700 /tmp/largest-custom
printf data >/tmp/largest-custom/file
check_status largest_custom_root_requires_marker 1 \
	env TRASH_SUBDIR=largest-custom "$tool" --clean-largest 1 -f
: >/tmp/largest-custom/.trash-root
chmod 0600 /tmp/largest-custom/.trash-root
check_status largest_custom_root_succeeds 0 \
	env TRASH_SUBDIR=largest-custom "$tool" --clean-largest 1 -f
check largest_custom_root_deleted_selection test ! -e /tmp/largest-custom/file
check largest_custom_root_preserves_marker test -f /tmp/largest-custom/.trash-root
check largest_custom_root_preserves_default_root test -f /tmp/trash/safe

mkdir -p /tmp/other-filesystem
mount -t tmpfs tmpfs /tmp/other-filesystem
mkdir -m 0700 /tmp/other-filesystem/trash
printf data >/tmp/other-filesystem/trash/file
mount -o remount,ro tmpfs /tmp/other-filesystem
# shellcheck disable=SC2016 # $1 is expanded by the child shell.
check_status largest_preview_works_on_readonly_filesystem 0 \
	bash -c 'cd /tmp/other-filesystem && "$1" --clean-largest 1 --dry-run' bash "$tool"
check largest_readonly_preview_creates_no_lock test ! -e /tmp/other-filesystem/trash/.trash.lock
mount -o remount,rw tmpfs /tmp/other-filesystem
# shellcheck disable=SC2016 # $1 is expanded by the child shell.
check_status largest_selects_current_filesystem 0 \
	bash -c 'cd /tmp/other-filesystem && "$1" --clean-largest 1 -f' bash "$tool"
check largest_current_filesystem_file_removed test ! -e /tmp/other-filesystem/trash/file
check largest_other_filesystem_preserved test -f /tmp/trash/safe
umount /tmp/other-filesystem

for ((index = 0; index < 4100; index++)); do
	printf data >"/tmp/trash/batch-$index"
done
check_status largest_multi_batch_cleanup_succeeds 0 "$tool" --clean-largest 4101 -f
check largest_multi_batch_removes_all_selected test "$(find /tmp/trash -maxdepth 1 -name 'batch-*' | wc -l)" -eq 0
check largest_multi_batch_preserves_control_files test -f /tmp/trash/.trash-root

printf 'LARGEST_RESULT pass=%s fail=%s\n' "$pass" "$fail"
[ "$fail" -eq 0 ]
