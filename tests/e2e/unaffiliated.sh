#!/bin/bash
set -euo pipefail
mount -t tmpfs tmpfs /tmp
cd /tmp
unset TRASH_SUBDIR TRASH_EXCEPTIONS

tool="$1"
work=/tmp/trash-unaffiliated-test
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

check_status unaffiliated_missing_root_succeeds 0 "$tool" --clean-unaffiliated
check unaffiliated_missing_root_is_not_created test ! -e /tmp/trash
mkdir -m 0700 /tmp/trash
check_status unaffiliated_empty_root_needs_no_confirmation 0 "$tool" --clean-unaffiliated

deleted=(manual-archive '(unknown)run' blank invalid unknown-chain oversized symlink-metadata
	fifo-metadata directory-metadata .hidden-dir .hidden-file '(codex)loose-file'
	'(agy)loose-link' broken-link hardlink loose-fifo --option-like $'line\nbreak' $'nonutf-\xff')
kept=('(par)keep' '(paru)keep' '(bash)keep' '(agy)keep' '(codex)keep' '(unaffiliated)keep'
	chain-owned literal-chain '(invalid prefix)chain')
for name in "${kept[@]}"; do
	mkdir -p "/tmp/trash/$name/payload"
	printf keep >"/tmp/trash/$name/payload/file"
	: >"/tmp/trash/$name/metadata.json"
done
printf '{"invoked_by":"fish <- netmgr"}' >/tmp/trash/chain-owned/metadata.json
printf '{"invoked_by":"unaffiliated"}' >/tmp/trash/literal-chain/metadata.json
printf '{"invoked_by":"bash <- agy"}' >'/tmp/trash/(invalid prefix)chain/metadata.json'
printf '{"invoked_by":"bash <- codex"}' >'/tmp/trash/(bash)keep/metadata.json'
mkdir -p /tmp/trash/manual-archive/restartable-checkpoints-v1/checkpoint
printf '{"invoked_by":"codex","schema":"checkpoint"}' \
	>/tmp/trash/manual-archive/restartable-checkpoints-v1/checkpoint/manifest.json
printf data >/tmp/trash/manual-archive/.hidden-payload
for name in '(unknown)run' blank invalid unknown-chain oversized symlink-metadata fifo-metadata; do
	mkdir -p "/tmp/trash/$name/payload"
	printf data >"/tmp/trash/$name/payload/file"
done
: >'/tmp/trash/(unknown)run/metadata.json'
: >/tmp/trash/blank/metadata.json
printf '{broken' >/tmp/trash/invalid/metadata.json
printf '{"invoked_by":"unknown <- . <- .."}' >/tmp/trash/unknown-chain/metadata.json
truncate -s 1048577 /tmp/trash/oversized/metadata.json
printf '{"invoked_by":"codex"}' >"$work/outside/metadata.json"
ln -s "$work/outside/metadata.json" /tmp/trash/symlink-metadata/metadata.json
mkfifo /tmp/trash/fifo-metadata/metadata.json /tmp/trash/loose-fifo
mkdir -p /tmp/trash/directory-metadata/metadata.json /tmp/trash/.hidden-dir
printf keep >"$work/outside/file"
ln -s "$work/outside" '/tmp/trash/(agy)loose-link'
ln -s "$work/missing" /tmp/trash/broken-link
ln "$work/outside/file" /tmp/trash/hardlink
for name in .hidden-file '(codex)loose-file' --option-like $'line\nbreak' $'nonutf-\xff'; do
	printf loose >"/tmp/trash/$name"
done
: >/tmp/trash/.trash-root
chmod 0600 /tmp/trash/.trash-root

"$tool" --audit --json >"$work/before.json"
# shellcheck disable=SC2016 # $count belongs to jq.
check unaffiliated_selection_matches_audit jq -e --argjson count "${#deleted[@]}" \
	'.applications[] | select(.application == null) | .entries == $count' "$work/before.json"
check_status unaffiliated_nonterminal_requires_force 1 "$tool" --clean-unaffiliated
check unaffiliated_nonterminal_preserves_data test -e /tmp/trash/manual-archive/.hidden-payload
check_status unaffiliated_rejects_path_operands 2 "$tool" -f --clean-unaffiliated /tmp/trash
check_status unaffiliated_rejects_mixed_clean 2 "$tool" -f --clean --clean-unaffiliated
check_status unaffiliated_rejects_mixed_apps 2 "$tool" -f --clean-app codex --clean-unaffiliated
check_status unaffiliated_rejects_audit_after_flag 2 "$tool" --clean-unaffiliated --audit
check_status unaffiliated_rejects_audit_before_flag 2 "$tool" --audit --clean-unaffiliated
check unaffiliated_rejected_options_preserve_data test -e /tmp/trash/manual-archive/.hidden-payload
check_status unaffiliated_forced_cleanup_succeeds 0 "$tool" -f --clean-unaffiliated
for name in "${deleted[@]}"; do
	check "unaffiliated_removes_${name}" test ! -e "/tmp/trash/$name"
done
check unaffiliated_removes_broken_link_itself test ! -L /tmp/trash/broken-link
check unaffiliated_preserves_symlink_and_hardlink_targets test -f "$work/outside/file"
check unaffiliated_preserves_external_metadata test -f "$work/outside/metadata.json"
for name in "${kept[@]}"; do
	check "unaffiliated_preserves_${name}" test -f "/tmp/trash/$name/payload/file"
done
check unaffiliated_preserves_lock test -f /tmp/trash/.trash.lock
check unaffiliated_preserves_marker test -f /tmp/trash/.trash-root
"$tool" --audit --json >"$work/after.json"
check unaffiliated_leaves_audit_category_empty jq -e \
	'.applications[] | select(.application == null) | .entries == 0' "$work/after.json"
check_status unaffiliated_no_matches_needs_no_confirmation 0 "$tool" --clean-unaffiliated

mkdir -p /tmp/trash/prompt-dir
printf data >/tmp/trash/prompt-file
# shellcheck disable=SC2016 # $1 is expanded by the child shell.
check_status unaffiliated_wrong_tty_confirmation_fails 1 \
	bash -c 'printf "WRONG\n" | script -qefc "\"$1\" --clean-unaffiliated" /dev/null' bash "$tool"
check unaffiliated_wrong_confirmation_preserves_directory test -d /tmp/trash/prompt-dir
check unaffiliated_wrong_confirmation_preserves_file test -f /tmp/trash/prompt-file
# shellcheck disable=SC2016 # $1 is expanded by the child shell.
check_status unaffiliated_exact_tty_confirmation_succeeds 0 \
	bash -c 'printf "DELETE 2 UNAFFILIATED\n" | script -qefc "\"$1\" --clean-unaffiliated" /dev/null' bash "$tool"
check unaffiliated_confirmed_directory_removed test ! -e /tmp/trash/prompt-dir
check unaffiliated_confirmed_file_removed test ! -e /tmp/trash/prompt-file

printf data >/tmp/trash/configured-exception
check_status unaffiliated_configured_exception_uses_cleanup 0 \
	env TRASH_EXCEPTIONS=bash "$tool" --clean-unaffiliated -f
check unaffiliated_configured_exception_removes_selected_entry test ! -e /tmp/trash/configured-exception
cat >"$work/netmgr" <<'EOF'
#!/bin/bash
"$1" --clean-unaffiliated -f
status=$?
exit "$status"
EOF
chmod +x "$work/netmgr"
printf data >/tmp/trash/hardcoded-exception
check_status unaffiliated_hardcoded_exception_uses_cleanup 0 "$work/netmgr" "$tool"
check unaffiliated_hardcoded_exception_removes_selected_entry test ! -e /tmp/trash/hardcoded-exception

printf data >/tmp/trash/existing-clean-mode
check_status explicit_path_cleanup_ignores_exception_bypass 0 \
	env TRASH_EXCEPTIONS=bash "$tool" --clean /tmp/trash/existing-clean-mode -f
check_status explicit_app_cleanup_ignores_exception_bypass 0 \
	env TRASH_EXCEPTIONS=bash "$tool" --clean-app par -f
check explicit_app_cleanup_still_preserves_exact_paru test -f '/tmp/trash/(paru)keep/payload/file'

printf data >/tmp/trash/locked-item
exec {shared_lock_fd}>>/tmp/trash/.trash.lock
flock -s "$shared_lock_fd"
"$tool" --clean-unaffiliated -f >"$work/locked.out" 2>"$work/locked.err" &
cleanup_pid=$!
sleep 0.2
check unaffiliated_waits_for_active_shared_lock kill -0 "$cleanup_pid"
check unaffiliated_lock_wait_preserves_data test -f /tmp/trash/locked-item
flock -u "$shared_lock_fd"
wait "$cleanup_pid"
exec {shared_lock_fd}>&-
check unaffiliated_cleanup_completes_after_unlock test ! -e /tmp/trash/locked-item

for mount_kind in direct-bind direct-file nested-bind nested-tmpfs metadata-bind; do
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
		mount --bind "$work/outside/file" "$target"
		;;
	nested-bind)
		target=/tmp/trash/mounted-entry/nested/deep
		mount --bind "$work/outside" "$target"
		;;
	nested-tmpfs)
		target=/tmp/trash/mounted-entry/nested/deep
		mount -t tmpfs tmpfs "$target"
		printf mounted >"$target/file"
		;;
	metadata-bind)
		target=/tmp/trash/mounted-entry/metadata.json
		: >"$target"
		mount --bind "$work/outside/metadata.json" "$target"
		;;
	esac
	check_status "unaffiliated_refuses_${mount_kind}" 1 "$tool" --clean-unaffiliated -f
	check "unaffiliated_${mount_kind}_aborts_before_any_deletion" test -f /tmp/trash/would-delete
	check "unaffiliated_${mount_kind}_preserves_target" test -e "$target"
	check "unaffiliated_${mount_kind}_preserves_external_data" test -f "$work/outside/file"
	umount "$target"
	check_status "unaffiliated_succeeds_after_${mount_kind}_unmount" 0 "$tool" --clean-unaffiliated -f
done

mkdir -p '/tmp/trash/(codex)keep/payload/mounted'
mount --bind "$work/outside" '/tmp/trash/(codex)keep/payload/mounted'
printf data >/tmp/trash/unrelated-loose-file
check_status unaffiliated_does_not_traverse_affiliated_mounted_tree 0 "$tool" --clean-unaffiliated -f
check unaffiliated_preserves_affiliated_mount test -f '/tmp/trash/(codex)keep/payload/mounted/file'
umount '/tmp/trash/(codex)keep/payload/mounted'

printf data >/tmp/trash/unsafe-permissions
chmod 0777 /tmp/trash
check_status unaffiliated_rejects_unsafe_root 1 "$tool" --clean-unaffiliated -f
check unaffiliated_unsafe_root_preserves_data test -f /tmp/trash/unsafe-permissions
chmod 0700 /tmp/trash
mv /tmp/trash "$work/saved-root"
ln -s "$work/outside" /tmp/trash
check_status unaffiliated_rejects_symlink_root 1 "$tool" --clean-unaffiliated -f
check unaffiliated_symlink_root_preserves_outside test -f "$work/outside/file"
unlink /tmp/trash
mv "$work/saved-root" /tmp/trash
mv /tmp/trash/.trash.lock "$work/saved-lock"
ln -s "$work/outside/file" /tmp/trash/.trash.lock
check_status unaffiliated_rejects_symlink_lock 1 "$tool" --clean-unaffiliated -f
check unaffiliated_symlink_lock_preserves_candidates test -f /tmp/trash/unsafe-permissions
unlink /tmp/trash/.trash.lock
mv "$work/saved-lock" /tmp/trash/.trash.lock

mkdir -m 0700 /tmp/custom-unaffiliated
printf data >/tmp/custom-unaffiliated/file
check_status unaffiliated_custom_root_needs_marker 1 \
	env TRASH_SUBDIR=custom-unaffiliated "$tool" --clean-unaffiliated -f
: >/tmp/custom-unaffiliated/.trash-root
chmod 0600 /tmp/custom-unaffiliated/.trash-root
check_status unaffiliated_trusted_custom_root_succeeds 0 \
	env TRASH_SUBDIR=custom-unaffiliated "$tool" --clean-unaffiliated -f
check unaffiliated_custom_root_removes_data test ! -e /tmp/custom-unaffiliated/file
check unaffiliated_custom_root_preserves_marker test -f /tmp/custom-unaffiliated/.trash-root
check unaffiliated_custom_root_leaves_default_root_alone test -f /tmp/trash/unsafe-permissions

mkdir -p /tmp/other-filesystem
mount -t tmpfs tmpfs /tmp/other-filesystem
mkdir -m 0700 /tmp/other-filesystem/trash
printf data >/tmp/other-filesystem/trash/file
# shellcheck disable=SC2016 # $1 is expanded by the child shell.
check_status unaffiliated_selects_current_filesystem 0 \
	bash -c 'cd /tmp/other-filesystem && "$1" --clean-unaffiliated -f' bash "$tool"
check unaffiliated_selected_filesystem_file_removed test ! -e /tmp/other-filesystem/trash/file
check unaffiliated_other_filesystem_preserved test -f /tmp/trash/unsafe-permissions
umount /tmp/other-filesystem

for ((index = 0; index < 4100; index++)); do
	printf data >"/tmp/trash/batch-$index"
done
check_status unaffiliated_multi_batch_cleanup_succeeds 0 "$tool" --clean-unaffiliated -f
check unaffiliated_multi_batch_leaves_no_candidates test "$(find /tmp/trash -maxdepth 1 -name 'batch-*' | wc -l)" -eq 0
check unaffiliated_multi_batch_preserves_affiliation test -f '/tmp/trash/(paru)keep/payload/file'

printf 'UNAFFILIATED_RESULT pass=%s fail=%s\n' "$pass" "$fail"
[ "$fail" -eq 0 ]
