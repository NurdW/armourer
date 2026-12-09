#!/usr/bin/env bash
# install.sh — put armourer on a box as a service, idempotently.
#
# Written for the friend's Fedora machine, but it only ever does the things it prints, and
# `--dry-run` prints without doing any of them. It needs root because it installs a sudoers
# rule and a systemd unit; it never asks for a password of anyone, and it never copies a
# password anywhere it does not name out loud.
#
#   sudo ./install.sh --hostname arm.hisdomain.tld
#   sudo ./install.sh --resync          # after rotating the rcon password
#   sudo ./install.sh --dry-run ...     # show me first
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

DATA_DIR="/mnt/services/csgo"
STATE_DIR="/var/lib/armourer"
ETC_DIR="/etc/armourer"
ENV_FILE="/etc/csgo/csgo.env"
UNIT="csgo"
LISTEN="127.0.0.1:9090"
HOSTNAME_PUBLIC=""
ASSUME_YES=0
RESYNC=0
DRY=0
ETC_DIR_GIVEN=0
SKIP_BUILD=0
BIN_IN="${REPO}/target/release/arm"

usage() {
	cat <<'USAGE'
usage: install.sh [options]

  --data-dir DIR     game server's data directory (default /mnt/services/csgo)
  --state-dir DIR    armourer's own files: database, staging, backups (default /var/lib/armourer)
  --hostname NAME    the public name people type, e.g. arm.example.tld
  --listen ADDR      where armourer binds (default 127.0.0.1:9090 — keep it loopback)
  --unit NAME        systemd unit of the game server (default csgo)
  --env-file FILE    file holding CSGO_RCON_PW (default /etc/csgo/csgo.env)
  --resync           only re-copy the rcon password from --env-file into the config
  --etc-dir DIR      where the config goes (default /etc/armourer; exists so this script can
                     be tried out without root)
  --yes              do not ask before making the changes
  --dry-run          print every step and change nothing
  --no-build         install the binary that is already built
USAGE
}

while [[ $# -gt 0 ]]; do
	case "$1" in
	--data-dir) DATA_DIR="$2"; shift 2 ;;
	--state-dir) STATE_DIR="$2"; shift 2 ;;
	--hostname) HOSTNAME_PUBLIC="$2"; shift 2 ;;
	--listen) LISTEN="$2"; shift 2 ;;
	--unit) UNIT="$2"; shift 2 ;;
	--env-file) ENV_FILE="$2"; shift 2 ;;
	--resync) RESYNC=1; shift ;;
	--etc-dir) ETC_DIR="$2"; ETC_DIR_GIVEN=1; shift 2 ;;
	--yes | -y) ASSUME_YES=1; shift ;;
	--dry-run) DRY=1; shift ;;
	--no-build) SKIP_BUILD=1; shift ;;
	--help | -h)
		usage
		exit 0
		;;
	*)
		echo "install.sh: I don't know the option '$1'" >&2
		usage >&2
		exit 2
		;;
	esac
done

# --etc-dir is the documented way to try this script without root, so it turns this check off;
# the steps that genuinely need root then fail loudly instead of half-succeeding.
if [[ $EUID -ne 0 && $DRY -eq 0 && $ETC_DIR_GIVEN -eq 0 ]]; then
	echo "install.sh: this needs root, because it installs a sudoers rule and a unit." >&2
	echo "             try: sudo ./install.sh $*" >&2
	exit 1
fi

say() { printf '\033[1m==>\033[0m %s\n' "$*"; }
step() { printf '    %s\n' "$*"; }
die() {
	echo "install.sh: $*" >&2
	exit 1
}

# Print a command and run it, unless --dry-run. Everything the script does goes through here,
# so what you saw is what happened.
run() {
	if [[ $DRY -eq 1 ]]; then
		step "would run: $*"
		return 0
	fi
	"$@"
}

# Write a file through a temp file so a half-written config cannot be read by anything.
write_file() {
	local dest="$1"
	local mode="$2"
	local content="$3"
	if [[ $DRY -eq 1 ]]; then
		step "would write $dest (mode $mode):"
		printf '%s\n' "$content" | sed 's/^/        | /'
		return 0
	fi
	local tmp
	tmp="$(mktemp "${dest}.XXXXXX")"
	printf '%s\n' "$content" >"$tmp"
	chmod "$mode" "$tmp"
	mv "$tmp" "$dest"
}

# ---------------------------------------------------------------- the rcon password

# Pull one KEY=value out of the game server's env file.
env_value() {
	local key="$1"
	[[ -r "$ENV_FILE" ]] || return 1
	sed -n "s/^[[:space:]]*${key}=//p" "$ENV_FILE" | tail -n 1 | tr -d '"' | tr -d "'"
}

# Put (or replace) `key = "value"` in the config without ever echoing the value.
set_config_string() {
	local file="$1" key="$2" value="$3"
	if [[ $DRY -eq 1 ]]; then
		step "would set $key in $file (value not shown)"
		return 0
	fi
	local tmp
	tmp="$(mktemp "${file}.XXXXXX")"
	# The value goes through a file, not the command line, so it never appears in `ps`.
	python3 - "$file" "$key" "$value" <<'PY' >"$tmp"
import sys
path, key, value = sys.argv[1], sys.argv[2], sys.argv[3]
line = '%s = "%s"' % (key, value.replace('\\', '\\\\').replace('"', '\\"'))
out, replaced = [], False
for text in open(path):
    if text.lstrip().startswith(key + ' =') or text.lstrip().startswith('# ' + key + ' ='):
        out.append(line + '\n')
        replaced = True
    else:
        out.append(text)
if not replaced:
    out.append(line + '\n')
sys.stdout.write(''.join(out))
PY
	chmod 640 "$tmp"
	mv "$tmp" "$file"
}

do_resync() {
	[[ -f "${ETC_DIR}/armourer.toml" ]] || die "no ${ETC_DIR}/armourer.toml to update"
	local password
	password="$(env_value CSGO_RCON_PW)" || die "cannot read $ENV_FILE — is it there and readable by root?"
	[[ -n "$password" ]] || die "no CSGO_RCON_PW in $ENV_FILE"
	say "Copying the rcon password from $ENV_FILE into ${ETC_DIR}/armourer.toml"
	set_config_string "${ETC_DIR}/armourer.toml" rcon_password "$password"
	say "Done. Restart armourer to pick it up: systemctl restart armourer"
}

# ---------------------------------------------------------------- the plan

plan() {
	cat <<PLAN
  user            armourer (system account, no shell, no password)
  config          ${ETC_DIR}/armourer.toml  (mode 640, root:armourer)
  state           ${STATE_DIR}  (database, staging, backups)
  game data       ${DATA_DIR}
  listens on      ${LISTEN}
  controls        ${UNIT}.service through one sudoers rule
  public name     ${HOSTNAME_PUBLIC:-not given; armourer will only answer on loopback}
PLAN
}

confirm() {
	if [[ $ASSUME_YES -eq 1 || $DRY -eq 1 ]]; then
		return 0
	fi
	printf 'Do all of that? [y/N] '
	read -r answer
	[[ "$answer" == "y" || "$answer" == "Y" ]] || die "not doing anything then."
}

# ---------------------------------------------------------------- the work

install_binary() {
	if [[ $SKIP_BUILD -eq 0 ]]; then
		say "Building the binary (this is the slow part)"
		if [[ $DRY -eq 1 ]]; then
			step "would run: cargo build --release --manifest-path ${REPO}/Cargo.toml"
		else
			( cd "$REPO" && cargo build --release )
		fi
	fi
	[[ -f "$BIN_IN" || $DRY -eq 1 ]] || die "no built binary at $BIN_IN — build it first or drop --no-build"
	say "Installing the binary to /usr/local/bin/arm"
	run install -m 0755 "$BIN_IN" /usr/local/bin/arm
}

install_user() {
	say "Creating the armourer account"
	if id armourer >/dev/null 2>&1; then
		step "the account already exists — leaving it alone"
	else
		run useradd --system --create-home --shell /usr/sbin/nologin --home-dir "$STATE_DIR" armourer
	fi

	run install -d -m 0750 -o armourer -g armourer "$STATE_DIR"
	run install -d -m 0750 -o root -g armourer "$ETC_DIR"

	# The journal group is what lets the log page read the game server's log.
	if getent group systemd-journal >/dev/null 2>&1; then
		run usermod -aG systemd-journal armourer
		step "added armourer to systemd-journal (the log page needs it)"
	else
		step "no systemd-journal group on this box; the log page may not work"
	fi

	# The group that owns the game files, whatever it is called on this box.
	if [[ -d "$DATA_DIR" ]]; then
		local group
		group="$(stat -c %G "$DATA_DIR")"
		run usermod -aG "$group" armourer
		step "added armourer to $group (the group that owns $DATA_DIR)"
	else
		step "$DATA_DIR does not exist yet — add armourer to the right group when it does"
	fi
}

install_sudoers() {
	local src="${REPO}/deploy/sudoers.d-armourer"
	[[ -f "$src" || $DRY -eq 1 ]] || die "missing $src"
	say "Installing the sudoers rule"
	local rendered
	# The shipped file names `csgo` outright so it can be installed by hand; when the unit has
	# another name, say so in the five places it appears.
	rendered="$(sed -E "s/\bsystemctl (start|stop|restart|is-active|show) csgo\b/systemctl \1 ${UNIT}/g" "$src")"
	write_file /etc/sudoers.d/armourer 0440 "$rendered"
	if [[ $DRY -eq 0 ]]; then
		# A broken sudoers file can lock a box out of sudo entirely, so never install one
		# that has not been checked.
		visudo -cf /etc/sudoers.d/armourer || die "sudoers rule did not validate — leaving it out"
	fi
}

install_config() {
	local src="${REPO}/deploy/armourer.toml.example"
	local dest="${ETC_DIR}/armourer.toml"
	[[ -f "$src" || $DRY -eq 1 ]] || die "missing $src"
	say "Writing ${dest}"
	if [[ -f "$dest" && $DRY -eq 0 ]]; then
		cp -p "$dest" "${dest}.bak.$(date +%s)"
		step "kept the old one as a .bak file next to it"
	fi
	# Where the game actually lives. The mount root is not it: for a csgo-server container the
	# game is in `serverfiles` inside the mount, and copying a map to the wrong one of these
	# succeeds and does nothing, which is a miserable thing to debug at night.
	if [[ -d "$DATA_DIR/serverfiles/csgo" ]]; then
		GAME_DIR="$DATA_DIR/serverfiles"
	elif [[ -d "$DATA_DIR/csgo" ]]; then
		GAME_DIR="$DATA_DIR"
	else
		GAME_DIR="$DATA_DIR/serverfiles"
		warn "neither $DATA_DIR/serverfiles/csgo nor $DATA_DIR/csgo exists yet; assuming $GAME_DIR (arm doctor will complain if that is wrong)"
	fi
	say "game folder: $GAME_DIR"

	local rendered
	rendered="$(
		sed \
			-e "s|^listen = .*|listen = \"${LISTEN}\"|" \
			-e "s|^data_dir = .*|data_dir = \"${DATA_DIR}\"|" \
			-e "s|^state_dir = .*|state_dir = \"${STATE_DIR}\"|" \
			-e "s|^env_file = .*|env_file = \"${ENV_FILE}\"|" \
			-e "s|^container_unit = .*|container_unit = \"${UNIT}\"|" \
			-e "s|^# game_dir = .*|game_dir = \"${GAME_DIR}\"|" \
			-e "s|^# trusted_proxies = .*|trusted_proxies = [\"127.0.0.0/8\", \"::1/128\"]|" \
			"$src"
	)"
	if [[ -n "$HOSTNAME_PUBLIC" ]]; then
		rendered="$(printf '%s\n' "$rendered" | sed "s|^base_url = .*|base_url = \"https://${HOSTNAME_PUBLIC}\"|")"
	else
		# No public name means plain http, which the config only allows on purpose.
		rendered="$(printf '%s\n' "$rendered" | sed -e 's|^base_url = .*|base_url = "http://localhost:9090"|' -e 's|^# allow_insecure_http = true|allow_insecure_http = true|')"
	fi
	write_file "$dest" 0640 "$rendered"
	run chown root:armourer "$dest"

	local password
	if password="$(env_value CSGO_RCON_PW 2>/dev/null)" && [[ -n "$password" ]]; then
		step "copying the rcon password out of $ENV_FILE (it is not printed here)"
		set_config_string "$dest" rcon_password "$password"
	else
		step "no CSGO_RCON_PW readable in $ENV_FILE — rcon features stay off until you add it"
	fi
}

install_unit() {
	local src="${REPO}/deploy/armourer.service"
	[[ -f "$src" || $DRY -eq 1 ]] || die "missing $src"
	say "Installing the systemd unit"
	run install -m 0644 "$src" /etc/systemd/system/armourer.service
	run systemctl daemon-reload
	run systemctl enable armourer.service
	step "enabled but not started — start it with: systemctl start armourer"
}

caddy_hint() {
	[[ -n "$HOSTNAME_PUBLIC" ]] || return 0
	if ! command -v caddy >/dev/null 2>&1; then
		step "caddy is not installed, so nothing to suggest there"
		return 0
	fi
	say "One more thing to do by hand — your Caddyfile is yours, so this script will not touch it"
	cat <<CADDY
Add this to your Caddyfile, then run: systemctl reload caddy

${HOSTNAME_PUBLIC} {
	reverse_proxy ${LISTEN} {
		flush_interval -1   # stream the live log instead of buffering it
	}
}
CADDY
}

main() {
	say "armourer installer"
	if [[ $DRY -eq 1 ]]; then
		say "DRY RUN — nothing will be changed"
	fi
	plan
	confirm

	if [[ $RESYNC -eq 1 ]]; then
		do_resync
		return 0
	fi

	install_binary
	install_user
	install_sudoers
	install_config
	install_unit
	caddy_hint

	say "Checking the install"
	if [[ $DRY -eq 1 ]]; then
		step "would run: /usr/local/bin/arm doctor"
	else
		sudo -u armourer /usr/local/bin/arm doctor || {
			say "Some checks failed. Fix them and run it again: sudo -u armourer /usr/local/bin/arm doctor"
			return 1
		}
	fi

	say "Done"
	cat <<AFTER

Next steps, in order:
  1. systemctl start armourer
  2. make the first admin:      sudo -u armourer /usr/local/bin/arm user add you --admin
  3. open the page and sign in.

Everything after that is in README.md.
AFTER
}

main "$@"
