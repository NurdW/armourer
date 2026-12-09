#!/usr/bin/env bash
# uninstall.sh — take armourer off a box.
#
# It removes what install.sh added and then says out loud what it deliberately left alone:
# the game files, the database, and the block in his Caddyfile, which is his to delete.
set -euo pipefail

STATE_DIR="/var/lib/armourer"
ETC_DIR="/etc/armourer"
KEEP_DATA=0
ASSUME_YES=0
DRY=0

usage() {
	cat <<'USAGE'
usage: uninstall.sh [options]

  --state-dir DIR   where armourer keeps its files (default /var/lib/armourer)
  --keep-data       leave the database and backups in place even after removing the rest
  --yes             do not ask
  --dry-run         print every step and change nothing
USAGE
}

while [[ $# -gt 0 ]]; do
	case "$1" in
	--state-dir) STATE_DIR="$2"; shift 2 ;;
	--keep-data) KEEP_DATA=1; shift ;;
	--yes | -y) ASSUME_YES=1; shift ;;
	--dry-run) DRY=1; shift ;;
	--help | -h)
		usage
		exit 0
		;;
	*)
		echo "uninstall.sh: I don't know the option '$1'" >&2
		exit 2
		;;
	esac
done

if [[ $EUID -ne 0 && $DRY -eq 0 ]]; then
	echo "uninstall.sh: this needs root." >&2
	exit 1
fi

say() { printf '\033[1m==>\033[0m %s\n' "$*"; }
step() { printf '    %s\n' "$*"; }
die() {
	echo "uninstall.sh: $*" >&2
	exit 1
}

run() {
	if [[ $DRY -eq 1 ]]; then
		step "would run: $*"
		return 0
	fi
	"$@"
}

say "armourer uninstaller"
if [[ $DRY -eq 1 ]]; then
	say "DRY RUN — nothing will be changed"
fi
cat <<PLAN
  stop and disable   armourer.service
  remove             /usr/local/bin/arm, /etc/sudoers.d/armourer, ${ETC_DIR}
  remove             the armourer account
  $( [[ $KEEP_DATA -eq 1 ]] && echo "leave alone      ${STATE_DIR} (database, staging, backups)" || echo "remove           ${STATE_DIR} (database, staging, backups)" )
  leave alone        the game files — never touched
PLAN

if [[ $ASSUME_YES -eq 0 && $DRY -eq 0 ]]; then
	printf 'Do all of that? [y/N] '
	read -r answer
	[[ "$answer" == "y" || "$answer" == "Y" ]] || die "not doing anything then."
fi

say "Stopping the service"
run systemctl disable --now armourer.service
run rm -f /etc/systemd/system/armourer.service
run systemctl daemon-reload

say "Removing the binary and the sudoers rule"
run rm -f /usr/local/bin/arm
run rm -f /etc/sudoers.d/armourer
run rm -rf "$ETC_DIR"

say "Removing the account"
if id armourer >/dev/null 2>&1; then
	run userdel armourer
else
	step "no armourer account to remove"
fi

if [[ $KEEP_DATA -eq 0 ]]; then
	say "Removing ${STATE_DIR}"
	run rm -rf "$STATE_DIR"
else
	say "Leaving ${STATE_DIR} alone"
fi

say "What is left for you to do by hand"
cat <<LEFT
  - the block in your Caddyfile for armourer, if you added one. Delete it and
    run: systemctl reload caddy
  - the game files and the game server itself: untouched, as they should be
LEFT
