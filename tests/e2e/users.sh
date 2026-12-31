#!/bin/bash
set -euo pipefail

tool=$1
mount -t tmpfs -o mode=0755 tmpfs /tmp
cd /tmp
mkdir home trash
printf old >trash/.hidden
mkdir trash/root
printf untouched >trash/root/legacy
ln -s /tmp/home trash/outside
: >trash/.trash.lock
chmod 600 trash/.trash.lock
chown -R 1000:1000 trash home
original=$(stat -c %i trash)
lock=$(stat -c %i trash/.trash.lock)

# Use a deterministic account database inside the private namespace.
printf 'root:x:0:0::/root:/bin/sh\nexample:x:1000:1000::/tmp/home:/bin/sh\nsecond:x:1001:1001::/tmp/home:/bin/sh\n' >passwd
mount --bind /tmp/passwd /etc/passwd
as_user() {
	setpriv --reuid=1000 --regid=1000 --clear-groups "$tool" "$@"
}
reject() {
	if "$@" </dev/null >/dev/null 2>&1; then
		printf 'unexpected success: %s\n' "$*" >&2
		exit 1
	fi
}
reject as_user --init-users example
reject "$tool" --init-users second
reject "$tool" --init-users ../example
reject "$tool" --clean-all -f
exec {busy}<>trash/.trash.lock
flock -s "$busy"
reject "$tool" --init-users example
flock -u "$busy"
mount --bind home trash/root
reject "$tool" --init-users example
umount trash/root
"$tool" --init-users example
"$tool" --init-users example
test "$(stat -c %i trash/example)" = "$original"
test "$(stat -c %i trash/example/.trash.lock)" = "$lock"
test "$(stat -c %u:%a trash)" = 0:755
test "$(stat -c %u:%a trash/root)" = 0:700
test "$(stat -c %u:%a trash/example)" = 1000:700
test -f trash/example/.hidden
test -f trash/example/root/legacy
test -L trash/example/outside
printf safe >home/keep
printf user >home/user-file
printf root >root-file
USER=root HOME=/root as_user home/user-file
USER=example "$tool" root-file
test "$(find trash/root -name root-file -printf '%u')" = root
test -n "$(find trash/example -name user-file -print -quit)"
as_user --audit --json | jq -e '.root=="/tmp/trash/example"'
as_user --audit --json /tmp/trash | jq -e '.root=="/tmp/trash/example"'
"$tool" --audit --json | jq -e '.root=="/tmp/trash/root"'
"$tool" --audit-all --json | jq -e 'map(.root) | sort == ["/tmp/trash/example","/tmp/trash/root"]'
reject as_user --audit-all
reject as_user --clean-all -f
reject "$tool" --clean-all
reject "$tool" --clean-all -f trash/root
reject "$tool" --clean-all -f --clean
reject "$tool" --audit-all --clean-all -f
reject "$tool" --clean -f trash/example/.hidden
reject "$tool" -r trash/example
reject "$tool" -r trash
reject "$tool" trash/.trash-users
reject as_user --clean -f trash/example/.trash.lock
test -f trash/example/.hidden
"$tool" --clean -f
test -f trash/example/.hidden
test -z "$(find trash/root -name root-file -print -quit)"
printf again >root-file
"$tool" root-file
as_user --clean -f
test ! -e trash/example/.hidden
test -n "$(find trash/root -name root-file -print -quit)"
test -f home/keep
"$tool" --init-users second
test "$(stat -c %u:%a trash/second)" = 1001:700
printf retained >trash/example/keep
chmod 755 trash/example
reject "$tool" --clean-all -f
chmod 700 trash/example
mount --bind home trash/example
reject "$tool" --clean-all -f
umount trash/example
if printf '/tmp/trash/root\n' | script -qefc "'$tool' --clean-all" /dev/null >/dev/null; then
	echo 'unexpected acceptance of a private path for --clean-all' >&2
	exit 1
fi
test -f trash/example/keep
test -n "$(find trash/root -name root-file -print -quit)"
prompt=$(printf '/tmp/trash\n' | script -qefc "'$tool' --clean-all" /dev/null)
grep -Fq "WARNING: type '/tmp/trash' to permanently empty all 3 users' trash:" <<<"$prompt"
test -z "$(find trash/root trash/example trash/second -mindepth 1 ! -name .trash.lock -print -quit)"
printf again >trash/root/force
"$tool" --clean-all -f
test ! -e trash/root/force
test -f trash/.trash-users
test -f home/keep
chmod 666 trash/.trash-users
reject "$tool" --clean -f
reject as_user --clean -f
echo 'PASS per-user migration, isolation, audit and cleanup'
