#!/bin/bash
set -euo pipefail
mount -t tmpfs tmpfs /tmp

tool="$1"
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

mkdir -m 0700 /tmp/trash
chown 1000:1000 /tmp/trash
printf root-rejects-user-owned >/tmp/root-owned-source
set +e
"$tool" /tmp/root-owned-source >/dev/null 2>&1
status=$?
set -e
check root_rejects_user_owned_trash_root test "$status" -eq 1
check root_rejection_preserves_source test -e /tmp/root-owned-source

chown 0:0 /tmp/trash
"$tool" /tmp/root-owned-source >/dev/null
check root_accepts_root_owned_trash_root test ! -e /tmp/root-owned-source
/bin/rm -rf /tmp/trash

mkdir -m 0700 /tmp/trash
chown 1000:1000 /tmp/trash
printf nonroot-success >/tmp/nonroot-source
chown 1000:1000 /tmp/nonroot-source
setpriv --reuid=1000 --regid=1000 --clear-groups "$tool" /tmp/nonroot-source >/dev/null
check nonroot_accepts_own_trash_root test ! -e /tmp/nonroot-source
check nonroot_payload_remains_user_owned test -n "$(find /tmp/trash -path '*/payload/nonroot-source' -uid 1000 -print -quit)"
/bin/rm -rf /tmp/trash

mkdir -m 0700 /tmp/trash
chown 1001:1001 /tmp/trash
printf owner-mismatch >/tmp/owner-mismatch-source
chown 1000:1000 /tmp/owner-mismatch-source
set +e
setpriv --reuid=1000 --regid=1000 --clear-groups "$tool" /tmp/owner-mismatch-source >/dev/null 2>&1
status=$?
set -e
check nonroot_rejects_another_users_trash_root test "$status" -eq 1
check owner_mismatch_preserves_source test -e /tmp/owner-mismatch-source
/bin/rm -rf /tmp/trash

mkdir -m 0700 /tmp/custom-owned-marker
: >/tmp/custom-owned-marker/.trash-root
chmod 0600 /tmp/custom-owned-marker/.trash-root
chown 1000:1000 /tmp/custom-owned-marker/.trash-root
printf marker-owner >/tmp/marker-owner-source
set +e
TRASH_SUBDIR=custom-owned-marker "$tool" /tmp/marker-owner-source >/dev/null 2>&1
status=$?
set -e
check root_rejects_user_owned_custom_marker test "$status" -eq 1
check marker_owner_rejection_preserves_source test -e /tmp/marker-owner-source
/bin/rm -rf /tmp/custom-owned-marker

mkdir -m 0700 /tmp/trash
chown 1000:1000 /tmp/trash
mkdir -m 0700 /tmp/locked-parent
printf denied >/tmp/locked-parent/permission-source
chown -R 1000:1000 /tmp/locked-parent
chmod 0500 /tmp/locked-parent
set +e
setpriv --reuid=1000 --regid=1000 --clear-groups "$tool" /tmp/locked-parent/permission-source >/dev/null 2>&1
status=$?
set -e
check source_directory_permission_failure_is_reported test "$status" -eq 1
check source_directory_permission_failure_preserves_source test -e /tmp/locked-parent/permission-source
check failed_permission_move_removes_empty_run test "$(find /tmp/trash -mindepth 1 -maxdepth 1 -type d | wc -l)" -eq 0

mkdir -m 0700 /tmp/trash/unreadable
printf hidden >/tmp/trash/unreadable/hidden-file
printf readable >/tmp/trash/readable-file
set +e
setpriv --reuid=1000 --regid=1000 --clear-groups "$tool" --audit --json /tmp/trash >/tmp/report-partial.json 2>/tmp/report-partial.err
status=$?
set -e
check report_permission_failure_returns_nonzero test "$status" -eq 1
check report_permission_failure_marks_partial_totals jq -e '.complete == false and .total.errors > 0 and .total.files == 1' /tmp/report-partial.json
check report_permission_failure_preserves_hidden_file test -f /tmp/trash/unreadable/hidden-file

cd /tmp
user_clean() {
	setpriv --reuid=1000 --regid=1000 --clear-groups "$tool" --clean -f "$@" 2>/tmp/recovery.err
}

# Use a separate trusted trash root so the existing permission fixtures survive.
mkdir -m 0700 /tmp/recovery
: >/tmp/recovery/.trash-root
chmod 0600 /tmp/recovery/.trash-root
chown -R 1000:1000 /tmp/recovery
export TRASH_SUBDIR=recovery
mkdir -p /tmp/outside /tmp/recovery/run/payload/overlay
printf untouched >/tmp/outside/file
chown -R 1000:1000 /tmp/outside
chmod 0444 /tmp/outside/file
chmod 0555 /tmp/outside
for i in {1..155}; do
	diff="/tmp/recovery/run/payload/overlay/$i/diff"
	mkdir -p "$diff/usr"
	ln -s /tmp/outside "$diff/link"
	ln /tmp/outside/file "$diff/hardlink"
	chmod 0555 "$diff"
done
chown -Rh 1000:1000 /tmp/recovery/run
printf ordinary >/tmp/recovery/ordinary
status=0
(ulimit -n 48 && user_clean) || status=$?
check clean_recovers_owned_readonly_layers test "$status" -eq 0
check clean_recovered_without_stale_errors test ! -s /tmp/recovery.err
check clean_removes_repaired_run test ! -e /tmp/recovery/run
check clean_removes_ordinary_sibling test ! -e /tmp/recovery/ordinary
check clean_preserves_outside_directory_mode test "$(stat -c %a /tmp/outside)" = 555
check clean_preserves_hardlink_mode test "$(stat -c %a /tmp/outside/file)" = 444
check clean_keeps_root_marker test -f /tmp/recovery/.trash-root

mkdir -p /tmp/recovery/selected/nested /tmp/recovery/other
printf data >/tmp/recovery/selected/nested/file
printf data >/tmp/recovery/other/file
chown -R 1000:1000 /tmp/recovery/selected /tmp/recovery/other
chmod 0555 /tmp/recovery/selected{,/nested} /tmp/recovery/other
check clean_path_repairs_nested_dirs user_clean /tmp/recovery/selected
check clean_path_removes_only_selection test ! -e /tmp/recovery/selected
check clean_path_leaves_sibling_unchanged test "$(stat -c %a /tmp/recovery/other)" = 555

mkdir -p /tmp/recovery/mounted/nested
mount --bind /tmp/outside /tmp/recovery/mounted/nested
status=0
user_clean /tmp/recovery/mounted || status=$?
check clean_path_refuses_nested_bind test "$status" -eq 1
check clean_path_does_not_chmod_bind_source test "$(stat -c %a /tmp/outside)" = 555
check clean_path_preserves_bind_source test -f /tmp/outside/file
umount /tmp/recovery/mounted/nested

mkdir -p /tmp/recovery/partial/foreign
printf protected >/tmp/recovery/partial/foreign/file
printf removable >/tmp/recovery/partial/file
chown 1000:1000 /tmp/recovery/partial
chmod 0555 /tmp/recovery/partial{,/foreign}
status=0
user_clean || status=$?
check clean_unresolved_permissions_fail test "$status" -eq 1
check clean_unresolved_permissions_reported test -s /tmp/recovery.err
check clean_partial_recovers_other_entries test ! -e /tmp/recovery/other
check clean_partial_retry_ran test ! -e /tmp/recovery/partial/file
check clean_partial_restores_owner_mode test "$(stat -c %a /tmp/recovery/partial)" = 555
check clean_never_repairs_foreign_mode test "$(stat -c %a /tmp/recovery/partial/foreign)" = 555
check clean_foreign_file_preserved test -f /tmp/recovery/partial/foreign/file
unset TRASH_SUBDIR

set +e
setpriv --reuid=1000 --regid=1000 --clear-groups "$tool" --clean-unaffiliated -f >/tmp/unaffiliated-permission.out 2>/tmp/unaffiliated-permission.err
status=$?
set -e
check unaffiliated_unreadable_directory_fails_closed test "$status" -eq 1
check unaffiliated_unreadable_directory_preserves_contents test -f /tmp/trash/unreadable/hidden-file
check unaffiliated_unreadable_directory_prevents_all_deletions test -f /tmp/trash/readable-file
/bin/rm -rf -- /tmp/trash/unreadable

mkdir -m 0755 /tmp/trash/attribution-denied
printf '{"invoked_by":"codex"}' >/tmp/trash/attribution-denied/metadata.json
chmod 0600 /tmp/trash/attribution-denied/metadata.json
set +e
setpriv --reuid=1000 --regid=1000 --clear-groups "$tool" --clean-unaffiliated -f >/tmp/unaffiliated-permission.out 2>/tmp/unaffiliated-permission.err
status=$?
set -e
check unaffiliated_unreadable_metadata_fails_closed test "$status" -eq 1
check unaffiliated_unreadable_metadata_preserves_affiliated_entry test -f /tmp/trash/attribution-denied/metadata.json
check unaffiliated_unreadable_metadata_prevents_all_deletions test -f /tmp/trash/readable-file
mv /tmp/trash/attribution-denied '/tmp/trash/(paru)attribution-denied'
setpriv --reuid=1000 --regid=1000 --clear-groups "$tool" --clean-unaffiliated -f >/tmp/unaffiliated-permission.out 2>/tmp/unaffiliated-permission.err
check unaffiliated_valid_prefix_skips_unreadable_metadata test -f '/tmp/trash/(paru)attribution-denied/metadata.json'
check unaffiliated_valid_prefix_allows_other_candidates test ! -e /tmp/trash/readable-file

mkdir -m 0755 /tmp/trash/deletion-denied
printf data >/tmp/trash/deletion-denied/file
set +e
setpriv --reuid=1000 --regid=1000 --clear-groups "$tool" --clean-unaffiliated -f >/tmp/unaffiliated-permission.out 2>/tmp/unaffiliated-permission.err
status=$?
set -e
check unaffiliated_permanent_deletion_failure_returns_nonzero test "$status" -eq 1
check unaffiliated_permanent_deletion_failure_preserves_protected_file test -f /tmp/trash/deletion-denied/file

mkdir -m 0700 /tmp/trash/largest-unreadable
printf hidden >/tmp/trash/largest-unreadable/hidden-file
printf candidate >/tmp/trash/largest-readable
set +e
setpriv --reuid=1000 --regid=1000 --clear-groups "$tool" --clean-largest 99 -f >/tmp/largest-permission.out 2>/tmp/largest-permission.err
status=$?
set -e
check largest_incomplete_scan_fails_closed test "$status" -eq 1
check largest_incomplete_scan_preserves_readable_candidate test -f /tmp/trash/largest-readable
check largest_incomplete_scan_preserves_unreadable_directory test -f /tmp/trash/largest-unreadable/hidden-file
set +e
setpriv --reuid=1000 --regid=1000 --clear-groups "$tool" --clean-largest 99 --dry-run >/tmp/largest-permission.out 2>/tmp/largest-permission.err
status=$?
set -e
check largest_preview_reports_incomplete_scan test "$status" -eq 1
/bin/rm -rf -- /tmp/trash/largest-unreadable
set +e
setpriv --reuid=1000 --regid=1000 --clear-groups "$tool" --clean-largest 99 -f >/tmp/largest-permission.out 2>/tmp/largest-permission.err
status=$?
set -e
check largest_permanent_deletion_failure_returns_nonzero test "$status" -eq 1
check largest_permanent_deletion_failure_preserves_protected_file test -f /tmp/trash/deletion-denied/file

mkdir -p '/tmp/trash/(count-only)run/payload'
printf protected >'/tmp/trash/(count-only)run/payload/secret'
chown 1000:1000 '/tmp/trash/(count-only)run'
chmod 0700 '/tmp/trash/(count-only)run/payload'
# Unlike --clean-unaffiliated, --clean-app must resolve the exact owner.
# Keep the previous unreadable metadata fixture for the refusal check only.
status=0
setpriv --reuid=1000 --regid=1000 --clear-groups "$tool" --clean-app count-only -f 2>/tmp/app-owner.err || status=$?
check app_unreadable_metadata_fails_closed test "$status" -eq 1
check app_unreadable_metadata_identified grep -Fq '(paru)attribution-denied' /tmp/app-owner.err
check app_unreadable_metadata_preserves_selection test -f '/tmp/trash/(count-only)run/payload/secret'
mv -T -- '/tmp/trash/(paru)attribution-denied' /tmp/checked-attribution

set +e
printf 'WRONG\n' | setpriv --reuid=1000 --regid=1000 --clear-groups timeout 15s script -qefc "cd /tmp && '$tool' --clean-app count-only" /dev/null >/tmp/app-confirmation.log 2>&1
status=$?
set -e
check app_confirmation_does_not_need_payload_access grep -Fq "WARNING: type 'count-only' to permanently delete 1 trash run(s): " /tmp/app-confirmation.log
check app_wrong_confirmation_fails test "$status" -eq 1
check app_wrong_confirmation_keeps_data test -f '/tmp/trash/(count-only)run/payload/secret'

printf 'OWNERSHIP_RESULT pass=%s fail=%s\n' "$pass" "$fail"
[ "$fail" -eq 0 ]
