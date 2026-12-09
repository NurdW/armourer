# Changelog

Everything notable, newest first. The format is the one on keepachangelog.com: `Added` for
new things, `Fixed` for things that were broken, `Changed` for things that work differently.

## [0.2.0] — the request half, and the rest of the pages

Players ask, admins decide, and the server gets the map — with a way back. Plus the pages that
were left on the list: installed, notes, settings, in-game admins, snapshots, and the two
command-line tools that used to apologise.

### Added

- **The admin list now survives a restart.** `/admins` writes SourceMod's `admins.cfg` *and*
  `config/admins.cfg` in the game folder, so a container that prefers the host file keeps the
  change after a restart. When the host copy cannot be written, the page says so instead of
  letting the edit quietly disappear at the next boot.
- **Rotation editor.** The Installed page writes `config/maprotation.cfg` in the game folder —
  the file the container prefers over its own settings — with the live rotation filled in,
  validation that refuses a rotation with no maps in it, and a warning naming any map in the
  list that is not installed yet. It says "next restart" because that is when Source reads a
  rotation; it does not touch the live `csgo/cfg/maplist.cfg`, which the container owns.

- **Request board** — ask for a map, plugin or extension with a reason; vote, comment,
  withdraw. Admins approve or turn down, and a turn-down has to come with a reason the
  requester can act on.
- **Staging** — an approved request is downloaded (or uploaded), checked, and kept in
  `<state>/staging/`. Nothing touches the game folder yet at that point.
- **Archive safety** — a zip is refused for climbing out of its folder, for a symlink, for a
  file over the size limit, for too many files, and for a file type a Source server has no
  business holding. Files are believed by their first bytes, not their names: a `.smx` that
  is really a script is turned away.
- **Apply** — back up what is there, copy the new files in, restart, and wait for the server
  to answer again. If it does not answer within `apply_verify_secs`, the backup goes straight
  back and the request is marked failed. Every apply re-hashes the staged files first, so a
  file edited after approval is refused.
- **Roll back** — one button, per request, for the backup that request took.
- `game_dir` and `apply_verify_secs` in the config; `backups` now records which request a
  backup belongs to and whether it has been used.
- **Backups page** — every backup, what it was for, and a button to put it back. A backup
  that has already been used cannot be used twice.
- The request page now lists the files waiting to be applied, with where each one goes, its
  size and the hash it was checked against.
- Discord events `request.new`, `request.approved`, `request.rejected`, `request.applied`,
  `request.rolled-back`.
- **`arm doctor`** — fourteen checks that answer "is this install actually wired up?": the
  folders are writable, the database migrated, the sudoers rule works, the journal is
  readable, the rcon password still matches the game server's, A2S and rcon answer, the disk
  has room, the TLS key is not world-readable, SELinux has not refused anything in the last
  hour, and the public HTTPS path actually reaches armourer and arrives marked `https`. Each
  failure names the fix. Exit code 1 if anything failed.
- **`deploy/install.sh` and `deploy/uninstall.sh`** — the friend's install: makes the
  `armourer` account, joins it to the group that really owns the game folder (detected, not
  hardcoded), writes the sudoers rule through `visudo -cf`, copies the rcon password out of
  the game server's env file, installs the unit, and finishes by running `arm doctor`.
  `--resync` redoes only the password copy after a rotation; `--dry-run` prints everything and
  changes nothing; it will not touch his Caddyfile, only print the block to paste.
- **Status over rcon when A2S is silent.** If the usual status query gets no answer, armourer
  asks the server itself with `status` and `sv_tickrate`, and says on the page that the reading
  is second-hand. Found the hard way: a container whose Steam initialisation failed answers rcon
  and never answers A2S, so the dashboard was about to call a full server "down". The tickrate
  comes out of the running process's command line, because CS:GO has no console command for it.
- rcon now waits past the empty "I heard you" packet Source servers send before the real output,
  which was returning an empty status and reading it as "no players".
- **`game_dir` now defaults to `<data_dir>/serverfiles`, not `<data_dir>`.** Found by looking
  inside a running container: the host directory is mounted at `/home/csgo/server` and the game
  lives in `serverfiles` inside it, so the old default would have copied a map somewhere the
  server never reads — a copy that "succeeds" and does nothing. `arm doctor` now checks that
  `csgo/` really is inside `game_dir` and names the folder to use.
- `arm maps` lists what is in the game folder, and a request page says whether the map it asks
  for is already installed. Stock maps ship inside `pak01_0.vpk` and will not appear here;
  custom maps dropped in by armourer do.
- **Installed page.** Maps, plugins and extensions read out of the game folder, each map marked
  "in the rotation" or "installed, not rotated" — the second one is the map someone requested,
  someone applied, and nobody ever plays. Each file names the request that asked for it. The
  rotation is read from `csgo/cfg/maplist.cfg`, which is what the server really runs; it is not
  editable yet, because the container rewrites that file at every start.
- **The backups page grew up.** Whole snapshots are listed with their size and label, the ones
  retention will delete at the next snapshot are marked before it happens, and deleting the
  newest backup now needs a tick-box, because that one is the last way back. `arm backup
  --unpack <id> --into <folder>` unpacks a snapshot somewhere you choose — never over the live
  game folder, because that is a decision for a person at a keyboard.
- **"Apply when the server is empty".** A staged change can be queued for the moment the last
  player logs off instead of restarting in the middle of a round. The wait is bounded —
  `apply_when_empty_minutes`, an hour by default — and when it runs out the change stays
  `staged`, the wait is deleted, and the admin who asked gets a message. A cancel button works
  mid-wait, and the request page shows roughly how many minutes are left.
- **In-game admin list page.** SourceMod's `admins.cfg` edited from the browser: add by SteamID
  (shape-checked, because a typo is a silent "not an admin"), remove, flags, and the exact file
  it will write shown before it writes. It refuses to remove the last admin, keeps the comments
  people write next to entries, and after writing runs `sm_rehash admins.cfg` — saying plainly
  "takes effect on the next restart" when it could not reach the server. The page also says out
  loud that a container which sets `CSGO_ADMINS` rewrites this file at startup.
- **Settings page.** Five cvars an admin may change from a browser — server name, player slots,
  map group, game type, game mode — written into `config/server.custom.cfg`, the file the
  container already copies in and execs last, so they survive a restart. Values are validated
  per field (a quote or a semicolon is refused, because that is how a settings page becomes a
  console), and a cvar someone wrote by hand in the same file is left alone. The rest of the
  config is shown read-only with secrets reported as `set` / `not set`.
- **The installer works out the game folder.** It now writes `game_dir` explicitly, choosing
  `<data_dir>/serverfiles` for a csgo-server container and `<data_dir>` for a flat install, and
  warns when neither looks right instead of letting the copy land somewhere the server never
  reads.
- **Two more doctor checks.** The settings page and the in-game admin page write files into the
  game mount; `arm doctor` now says so up front when those folders are missing or read-only,
  instead of that surfacing as a permission error on a web form.
- **Notes page.** Small notices with an audience — restart times, the rules, "bring your own
  mic". Anyone signed in can post; only admins can pin one or write it for admins only, and an
  admin-only note is filtered out of the query, so it never reaches a player's page even by
  accident. Notes grew a title (migration `0003_note_titles`); ones written before it read back
  with an empty title rather than an invented one.
- **`arm apply` and `arm backup` are real now.** They used to print "not implemented yet",
  which is the worst kind of command line. `arm apply` runs the same flow the Apply button runs
  — the order of operations now lives in one module both of them call, so the button and the
  terminal cannot drift into two different meanings of "applied" — and `arm apply --dry-run`
  says what would happen without touching anything. It exits non-zero if anything failed, so a
  cron job can notice.
- `arm backup` writes one `.tar.gz` with the SourceMod plugins and extensions, the loose map
  files, the host `config/` folder and a `VACUUM INTO` copy of the database, and keeps the
  newest five automatic ones (`arm backup --keep 10`); a snapshot you gave a `--label` is never
  deleted. `snapshot_max_mb` refuses a snapshot that would fill the disk.
- armourer now sends its own `Content-Security-Policy`, `X-Content-Type-Options`,
  `X-Frame-Options` and `Referrer-Policy` headers instead of relying on the proxy to add them.
- `/healthz`, a page with no session that says what protocol armourer thinks a request arrived
  over — the only way to catch a proxy that is not forwarding `X-Forwarded-Proto`.

### Not here yet

- Workshop maps: staging refuses them and says so, until spike S1 settles how a legacy CS:GO
  server takes a Workshop item.
- The built-in HTTPS fallback (`[tls]` is read and checked but not served); Caddy is the
  supported way to get a certificate.

## v0.1.0 — 2026-12-09 (Release 1)

The first version worth handing to someone. It does not touch the game files at all: it
looks at the server, and it can start and stop it.

### Added

- `arm serve` — a web page on `127.0.0.1:9090`, meant to sit behind Caddy.
- **Status page** — up or down and why, map, who is on it, tickrate, load, free memory and
  disk, and the last few things anybody did. Refreshes every few seconds without a reload.
- **Server page** — start, stop, restart. Admin only, one operation at a time, every use
  recorded with the name of whoever did it.
- **Log page** — the last few hundred lines of the game server's journal, then streaming
  live.
- **Players page** — who is on, with kick and ban for admins through SourceMod's `sm_kick`
  and `sm_ban`.
- **Accounts** — invite codes (one use, hashed at rest), argon2id passwords, sessions that
  die when a password changes or an account is disabled, and a five-tries-per-address login
  rate limit.
- **Roles** — admin and player. A player sees the server; an admin can change it.
- **Discord notifications** — server down, server back, someone restarted it, a new account,
  failed sign-ins. Identical messages inside a minute are collapsed; a dead Discord is
  retried once and then ignored rather than slowing a page down.
- `arm status` (with `--json`), `arm invite`, `arm user add|passwd|list`, `arm migrate`.
- `deploy/armourer.service`, `deploy/sudoers.d-armourer`, `deploy/Caddyfile.example` — the
  three files that make it a service on someone else's machine.

### Security notes

- Server control runs as root only through one sudoers rule naming five `systemctl` verbs
  for one unit. Nothing else.
- No user input is ever put through a shell; every external call is an argument list.
- Session tokens and invite codes are stored as SHA-256 hashes. The rcon password and the
  Discord webhook URL are never written to a log.
- Cookies are `HttpOnly`, `SameSite=Lax`, and `Secure` unless you deliberately turn that off.

### Not in this version

The request board, votes and comments; map and plugin downloads; the staging area; the
apply-and-rollback engine; `arm doctor`; the installer. See `docs/RELEASE-1.md`.
