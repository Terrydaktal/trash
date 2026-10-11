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

printf 'OWNERSHIP_RESULT pass=%s fail=%s\n' "$pass" "$fail"
[ "$fail" -eq 0 ]
