# armourer — design

**Date:** 2026-12-08
**Status:** agreed with Timmy, not implemented yet
**Modelled on:** <https://github.com/cebarks/quartermaster> (a Rust CLI + web dashboard for a
different game's server). We borrow its shape, not its code.

---

## 1. What this is

`armourer` is one program that runs on the same Linux box as the CS:GO server. It shows a
website where players can ask for maps and plugins, and where admins can see whether the
server is alive and start, stop or restart it.

The name: an armourer is the person who keeps the kit, mends it, and hands it out. That is
literally what this does with maps and plugins. The command you type is `arm`.

**It replaces nothing in `csgo-server`.** `csgo-server` builds the container and installs
Metamod/SourceMod. `armourer` sits on top of it and drives it.

## 2. Goals

1. Players can request a **map** or a **plugin** and see who decided what.
2. Players can vote on requests so the admin can see what people actually want.
3. Admins can see live status: up/down, map, players, tickrate, CPU, RAM, disk.
4. Admins can start / stop / restart the server from the browser, with a confirm step.
5. Approved requests are **staged** (downloaded and checked) and only touch the live server
   when an admin says "apply" — nobody's match gets killed by surprise.
6. Every state-changing action is logged with who did it and when.
7. Install on the friend's box is one script plus two values he fills in.

## 3. Non-goals (for now)

- No player statistics, kill/death leaderboards, or demo playback.
- No Steam login (invite codes instead — see §9).
- No automatic scheduled restarts (a "restart at 4am" cron is a 10-line follow-up, not v1).
- No multi-server support. One box, one server.
- No Windows. Linux host only.
- No certificate management inside `armourer`. His **Caddy** owns TLS (§15). `armourer` can
  still serve its own HTTPS as a documented fallback, but that is not the supported path.

## 4. The thing it manages

Everything here is what `csgo-server` already does today. `armourer` must not invent paths.

| Thing | Where | Notes |
|---|---|---|
| Container | Podman, `ContainerName=csgo` | image `localhost/csgo-server:latest` |
| systemd unit | `csgo.service`, from Quadlet `/etc/containers/systemd/csgo.container` | `Restart=always`, host networking |
| Settings | `/etc/csgo/csgo.env` | root:600 today; holds rcon password + GSLT |
| Data dir (host) | `/mnt/services/csgo` (confirmed) | bind-mounted to `/home/csgo/server` with `:Z` |
| Game files | `<data>/serverfiles/` | ~35 GB, owned by uid 1000 |
| Game dir | `<data>/serverfiles/csgo/` | called `SYSTEMDIR` in the scripts |
| Plugins | `<data>/serverfiles/csgo/addons/sourcemod/plugins/*.smx` | disabled ones in `plugins/disabled/` |
| Maps | `<data>/serverfiles/csgo/maps/*.bsp` (+ `.nav`) | |
| Rotation | `<data>/serverfiles/csgo/cfg/maplist.cfg` | **rewritten from `CSGO_MAP_ROTATION` on every start** |
| Custom cvars | `<data>/config/server.custom.cfg` | appended to server.cfg, safe to edit |
| Logs | `journalctl -u csgo` and `<data>/serverfiles/csgo/logs/*.log` | |
| RCON | game port (tcp), password = `CSGO_RCON_PW` | **the port is `CSGO_PORT`, not a constant** — armourer reads it from the env file |
| SourceMod admins | `<data>/serverfiles/csgo/addons/sourcemod/configs/admins.cfg` | in-game admin rights, separate from armourer roles (§12) |

Two consequences worth stating out loud:

- **The rotation file is regenerated on every start.** So `armourer` must not hand-edit
  `maplist.cfg` and expect it to survive. It writes a file the entrypoint prefers instead
  (§14, prerequisite PR #1).
- **The container runs as uid 1000.** Files `armourer` creates in the data dir must be
  readable by uid 1000 or SourceMod will silently not load them.

## 5. Architecture

One binary, no separate daemon, no Node, no npm. It binds **loopback only** and his Caddy
provides HTTPS in front of it (§15), so the browser always sees an encrypted connection.

```
                    browser (HTMX + one SSE stream)
                                 |
                          axum (tokio, HTTP)
                                 |
   +-----------+-----------+-----+-----+-----------+-----------+
   |           |           |           |           |           |
 status      auth       requests     queue      control      logs
 (A2S,      (argon2,   (CRUD,      (staging,  (systemctl   (journalctl -f)
  /proc)    sessions)   votes)      downloads) via sudo)
   +-----------+-----------+-----+-----+-----------+-----------+
                                 |
                        SQLite (rusqlite, WAL)
                        /var/lib/armourer/armourer.db
```

- **Server-rendered HTML with `askama` templates.** The server sends complete HTML pages.
- **`htmx`** for "click a button, replace one part of the page" without a JS build step.
  One vendored `htmx.min.js` file, so the page works with no internet.
- **SSE (Server-Sent Events)** for the live log stream and the status auto-refresh. This is
  a plain HTTP response that the server keeps writing to; the browser appends to it.
- **SQLite** for everything. One file, easy to back up, no database server to install.
- **No shell strings.** Anything that runs a program uses an argument list
  (`Command::new("systemctl").args(["restart","csgo"])`), never `sh -c`, so a value from the
  web page can never become a command.

### Crate choices

Added with `cargo add` so versions resolve themselves (do not hand-pin):

| Purpose | Crate |
|---|---|
| HTTP server | `axum`, `tokio`, `tower-http` (fs, trace) |
| Templates | `askama` + `askama_axum` |
| Database | `rusqlite` with `bundled` (compiles its own SQLite) |
| Game server queries | `a2s` (`info`, `players`, `rules`) |
| Console commands | hand-written Source RCON client (§8) — the `rcon` crate on crates.io is aimed at Minecraft/Factorio and its auth defaults are wrong for Source; ~150 lines with tests is safer than a surprise at 1am |
| Password hashing | `argon2`, `password-hash` |
| Sessions / codes | `rand`, `sha2`, `hex`, `uuid` |
| Downloads | `reqwest` (rustls, no OpenSSL) |
| Zips | `zip` + a path-safety check (§10) |
| Time | `time` or `chrono` (pick one, use it everywhere) |
| Errors / logging | `thiserror`, `anyhow`, `tracing`, `tracing-subscriber` |
| Config file | `serde` + `toml` |
| CLI | `clap` (derive) |

### Source layout

```
armourer/
  Cargo.toml
  src/
    main.rs            CLI: serve | status | invite | user | apply | backup | doctor
    config.rs          /etc/armourer/armourer.toml -> Config struct
    db.rs              connection, migrations, tiny query helpers
    auth.rs            passwords, sessions, invite codes, role checks, CSRF token
    web/
      mod.rs           router, middleware, session extraction
      pages/           one module per page (dashboard, server, logs, requests, ...)
      templates/       askama .html.tmpl
      static/          app.css, htmx.min.js
    game/
      a2s.rs           status + players, wrapped in spawn_blocking (a2s is sync)
      rcon.rs          Source RCON client
      proc.rs          /proc/meminfo, loadavg, statvfs, MainPID cpu
      control.rs       start/stop/restart via sudo, serialised by a lock
      logs.rs          journalctl -f -> SSE
    mods/
      requests.rs      request/vote/comment domain logic + state machine
      stage.rs         download + validate into staging
      apply.rs         the apply/rollback engine
      inventory.rs     read installed plugins and maps from disk
  deploy/
    install.sh         creates user, groups, dirs, sudoers, systemd unit
    armourer.service
    sudoers.d-armourer
  docs/plans/          this file + the build plan
  tests/               integration tests, fake systemctl, fake rcon server
```

## 6. Privileges — how a web page restarts a root-owned service

The web app runs as its own unprivileged user `armourer`. It gets exactly three powers.

**a) Restarting the server — one sudoers drop-in, four commands, no password:**

```sudoers
# /etc/sudoers.d/armourer  (visudo -cf it before installing)
armourer ALL=(root) NOPASSWD: /usr/bin/systemctl start csgo, \
                       /usr/bin/systemctl stop csgo, \
                       /usr/bin/systemctl restart csgo, \
                       /usr/bin/systemctl is-active csgo, \
                       /usr/bin/systemctl show csgo
```

Nothing else. No wildcard, no `systemctl *`. The code calls `sudo -n systemctl ...` and
refuses to build any other systemctl call.

**b) Reading the log — group membership, no sudo:** `usermod -aG systemd-journal armourer`.
Fallback if that group is unavailable: tail `<data>/serverfiles/csgo/logs/*.log` instead,
which needs no privilege at all.

**c) The rcon password — copied, not shared (decided).** `csgo-server` writes
`/etc/csgo/csgo.env` as root:600. `install.sh` reads it once and copies the value into
`/etc/armourer/armourer.toml` (root:armourer 640). So armourer reads exactly one file, and
nothing has to be group-readable that would otherwise be private.

The cost is two copies of one secret, which can drift when he rotates the password. `arm
doctor` closes that gap: it compares the two and fails with "rcon password in armourer.toml
does not match /etc/csgo/csgo.env — re-run install.sh --resync" rather than letting the log
page quietly show "rcon: authentication failed" for a week. Rotation procedure: edit
`csgo.env`, `systemctl restart csgo`, then `install.sh --resync`.

**d) Writing into the game directory.** The data dir belongs to uid 1000 (the container's
user). Install adds `armourer` to the group that owns it and makes it group-writable with
setgid on directories:

```bash
chgrp -R csgo "$DATA"; chmod -R g+rwX "$DATA"; find "$DATA" -type d -exec chmod g+s {} +
```

`armourer` writes new files as `0664` so uid 1000 can read them.

**e) Its own state lives outside the game dir:** `/var/lib/armourer/` (db, staging, backups)
and `/etc/armourer/armourer.toml`. That keeps SELinux out of the picture for its own files
(§16).

## 7. Status page — where each number comes from

| Field | Source |
|---|---|
| game address to query | `game_addr` in config, else `127.0.0.1:<CSGO_PORT>` read from the env file, else 27015 — never a hardcoded constant |
| up / down | A2S `info` reply within 2 s, retried 3x |
| hostname, map, players, max players, map rotation | A2S `info` |
| player names, scores, ping, time | A2S `players` |
| tickrate | A2S `rules` if the server reports it; else rcon `tick_interval` (128 tick = 0.0078125, so tickrate = round(1/value)); else the configured `CSGO_TICKRATE` |
| container state | `sudo systemctl is-active csgo` + `show -p MainPID,ExecMainStartTimestamp` for uptime |
| host CPU load, RAM, disk free on data dir | `/proc/loadavg`, `/proc/meminfo`, `statvfs` |
| srcds CPU / RSS | `/proc/<MainPID>/stat` + `/proc/<MainPID>/status` (delta between polls) |
| last game update | mtime of `<data>/serverfiles/csgo/` |

Status is polled by one background task every 5 s and cached; page requests read the cache,
so a browser refresh never fans out into a dozen network queries. The page subscribes over
SSE and re-renders the status card when the cache changes.

## 8. RCON

Source RCON is a tiny TCP protocol: 4-byte length, 4-byte id, 4-byte type, body, 2 null
bytes. Login is type 3 (the server echoes your id back on success, `-1` on bad password),
commands are type 2, responses are type 0. We write it ourselves so we can unit-test it
against a fake server in-process, and so there is no dependency whose defaults were built
for a different game.

Used for: `status`, `users` (who is here), `changelevel`, reading `tick_interval`, and
SourceMod's console commands. **Bans and kicks go through SourceMod (`sm_kick`, `sm_ban`,
`sm_unban`), not vanilla `kickid`/`banid`** — vanilla bans are not written to SourceMod's ban
file and do not behave the way players expect across a map change. Where a SourceMod command
might be absent (plugin unloaded, typo in an alias), fall back to the vanilla command and say
in the UI which one was used. Every rcon command issued from the web UI is written to the
action log with its full text.

## 9. Accounts and roles

- **Invite code → account.** An admin runs `arm invite` (or clicks on the Users page); it
  prints a one-time code. The player opens `/register`, pastes the code, picks a password.
  Codes are stored hashed, single-use, and expire (default 7 days).
- **Passwords**: argon2id, constant-time verify, never logged.
- **Sessions**: random 32-byte token, only its SHA-256 is stored, cookie is
  `HttpOnly; SameSite=Lax; Secure` — `Secure` unconditionally, because the documented
  deployment is always HTTPS via Caddy — 30-day sliding expiry, revocable per user.
- **Roles**: `admin` and `player`. One bootstrap admin is created by `arm user add --admin`
  on the command line, so the first admin never depends on the web app.
- **CSRF**: every POST carries a per-session token checked server-side.
- **Rate limiting** on login/register: 5 attempts per minute per client, then a 10-minute
  wait. "Per client" must be the *real* visitor address, not the TCP peer — behind Caddy every
  connection arrives from `127.0.0.1`, so without this the whole friend group shares one
  budget and five typos lock everyone out. Read `X-Forwarded-For`, and **only trust it when
  the TCP peer is in `trusted_proxies`** (default: loopback), otherwise a visitor could invent
  addresses and skip the limit entirely.
- **SteamID is optional metadata** on a profile (used for admin actions like kick/ban and
  for the admin list), not an identity proof. Real Steam login is a possible later swap-in.
- **No self-service password reset, on purpose.** There is no email in the system, so there is
  nothing to reset to. A forgotten password means an admin runs `arm user passwd <name>` (or
  uses the Users page) and tells them the new one in Discord. Documented in `ADMIN.md` so it
  reads as a design choice and not an omission.

## 10. Requests, votes, and the queue

### Request kinds

| Kind | Player supplies | What staging does |
|---|---|---|
| `map-workshop` | Workshop URL (id extracted) | see §11 |
| `map-zip` | direct URL to a `.zip` | download, open, require exactly one `.bsp`, require a `.nav` (warn if absent), copy `bsp/nav/mdl/vmt/vtf/png` into `maps/` |
| `map-upload` | a `.zip` uploaded in the browser | same as above, from the uploaded file |
| `plugin` | name + URL (GitHub release, forum link) + why | download, require `.smx`, check the header magic `SMC\0` and SourceMod version, store |
| `extension` | name + URL | require a Linux `.so` for x86_64, store in `addons/sourcemod/extensions/` |
| `other` | name + URL or upload | stored for admin eyes only, never auto-installed |

Uploads: 100 MB limit, streamed to a temp file (never buffered in RAM), extension + content
sniffed, deleted if rejected.

### Zip safety

Archives are the classic way to get a bad file onto a server. Staging rejects: absolute
paths, any `..` component, symlinks or hardlinks inside the archive, more than N files
(20 000), more than M uncompressed bytes (1 GB), and any file type not on the allow-list for
that request kind. Extraction writes only into a fresh staging directory it created.

### States

```
                    +----------> rejected (terminal, reason shown to player)
                    |
 pending --approve--> staged --apply--> applied
    |                    |                  |
    +--reject-------> rejected             +--verify fails--> failed --> rolled_back
    +--withdraw (by requester, while pending)
```

- Voting: one `+1`/`-1` per user per request, changeable, tally shown, plus free-form
  comments. Votes **inform** the admin; they never auto-approve. (Auto-approve by vote count
  is a nice way to lose a server.)
- Only admins approve/reject/apply. Requesters can withdraw while still `pending`.
- The queue page lists all `staged` changes with a diff-like summary ("will add 4 files to
  maps/, will add 1 plugin, will change rotation: +bhop_jenga") and one **Apply changes**
  button plus an optional "apply when server is empty" checkbox (checked = only applies when
  A2S reports 0 players; a background task does the waiting). **The wait is bounded:** default
  60 minutes, then the apply is cancelled, the queue stays staged, and the admin who asked is
  told it was cancelled — an unbounded wait means a change silently landing at 3am, or never.
  The queue page shows "waiting for the server to empty, 41 min left, cancel?" while it waits.

### Notifications (decided: Discord webhook, all events)

Admins hear about things through a Discord webhook. You create one in the server's channel
settings (Integrations → New Webhook → copy URL) and paste it into `armourer.toml` as
`notify.discord_webhook`. `notify.events` defaults to **all** and can be trimmed per event
later without a rebuild.

Events: `RequestNew`, `RequestVote`, `RequestComment`, `RequestApproved`, `RequestRejected`,
`ApplyStarted`, `ApplyDone`, `ApplyFailed`, `ServerDown`, `ServerRecovered`, `ServerAction`
(someone started/stopped/restarted it), `BackupRestored`. One line each, under 200 characters,
naming the actor and the object.

The rules that keep it from becoming a nuisance or a hazard:

- **The seam.** Every state change already funnels through the one function that writes an
  `actions` row, so the notifier hangs off that single point and no call site can forget it.
  `pub trait Notifier { fn notify(&self, ev: &Event); }` with a `Noop` used when no webhook is
  configured — so the app is fully functional with notifications off.
- **Never block a page on Discord.** Sends go to a background queue. A dead or slow webhook
  must not make "approve request" fail; it retries once (respecting `Retry-After` on 429) and
  then drops with a warning.
- **Discord limits webhooks to roughly 30 messages a minute.** The queue is rate-limited to
  about 25/min, and `RequestVote` is coalesced per request ("`bhop_jenga` is now +5") instead
  of one message per click, because a vote-happy lobby would otherwise fill the channel and hit
  the limit within seconds.
- **`ServerDown` is debounced**: only after 3 consecutive failed status polls, with a single
  `ServerRecovered` afterwards. One slow A2S reply must not announce an outage.
- **The webhook URL is a credential.** Anyone who has it can post as that bot, so it lives in
  the config file (640), is masked in `Debug`, logs and the settings page, and is never written
  to the database or to git. `arm doctor` sends a test ping.

### Apply engine (the dangerous part, so it is explicit)

1. Take a global lock (`flock` on `/run/lock/armourer.lock`); a second apply fails fast with
   "an operation is already running".
2. **Backup first**: tar.gz of `config/`, `addons/sourcemod/plugins/`, the tracked map files,
   the rotation file, and a snapshot of the SQLite db taken with `VACUUM INTO` (copying a live
   SQLite file can produce a corrupt copy). Recorded in the `backups` table.
   **Retention:** keep the newest 20 automatic pre-apply backups and delete older ones;
   manual backups are never deleted automatically. Retention runs after a *successful* apply
   only, so a failed apply cannot destroy its own evidence.
3. **Install**: move staged files into place, `0664`, correct group.
4. **Rotation**: write `config/maplist.custom.cfg` (needs PR #1 in §14).
5. **Restart**: `sudo systemctl restart csgo`.
6. **Verify**: poll A2S for up to 180 s; then rcon `status`; then scan the log lines written
   since the restart for `Plugin .* failed to load`, `Could not load plugin`, `Fatal error`,
   `Couldn't include file`.
7. **On any failure**: restore the backup, restart again, mark the changes `failed`, show the
   log excerpt that caused it. The server is left in the state it was in before the apply.
8. Record everything in `actions`.

## 11. Maps from the Workshop — the risky bit

`+host_workshop_map <id>` / `+host_workshop_collection <id>` make the game server download
Workshop items itself, and need a **Steam Web API key** passed as `-authkey`.

The problem specific to this project: this is **legacy/standalone CS:GO (App ID 4465480)**,
which is Source 1. Workshop items that were updated for CS2 now contain a Source 2 `.vpk`,
which a Source 1 server cannot use. Older items contain a `.bsp` and are fine. So Workshop
support is genuinely "works for some items", not "works".

Plan of record:

- **Spike S1 (before writing any Workshop code)** on the friend's box: try
  `host_workshop_map` with a known Source 1 item and a known CS2-updated item, and try
  `steamcmd +workshop_download_item 730 <id>` anonymously. Record what actually lands on
  disk. Half a day.
- **Preferred design if steamcmd works**: `armourer` downloads the item itself (via steamcmd
  run inside the existing image, which already contains steamcmd), looks for a `.bsp`, and
  installs it like any other map. One uniform pipeline, full validation, no `-authkey` in the
  game's launch line.
- **Fallback if only `host_workshop_map` works**: the request stores the Workshop id, and
  applying it means writing the id list to a file the entrypoint reads (PR #2 in §14) and
  restarting. Validation is weaker: the server tells us at start whether it worked.
- **Always-available fallback**: the player downloads the map from the Workshop page in their
  browser and uses **map-upload**. This path cannot break, which is why it is in v1 too.
- In all cases the request page must say, honestly: *"Workshop items updated for CS2 will not
  load on a 128-tick CS:GO server. If this one fails, upload the .bsp instead."*

## 12. Pages

| Route | Who | What |
|---|---|---|
| `/login`, `/register`, `/logout` | anon | invite-code registration, password login |
| `/` dashboard | any user | status card, players table, resource gauges, recent actions |
| `/server` | admin | start / stop / restart (confirm dialog), current unit state, action log |
| `/logs` | admin | live log, filter box, download last 5000 lines |
| `/requests` | any user | the board: list + filters, submit form, vote, comment |
| `/requests/:id` | any user | one request, its history, its comments |
| `/queue` | admin | staged changes, apply button, apply-when-empty |
| `/mods` | admin | installed plugins (enable/disable = move to/from `plugins/disabled/`), installed maps |
| `/maps` | admin | rotation editor (add/remove/reorder), preview of the file that will be written |
| `/backups` | admin | list, create, restore (confirm), delete; shows what retention will prune next |
| `/admins` | admin | the **in-game** admin list: SourceMod `admins.cfg` as a table of SteamID + flags, add/remove, and `sm_rehash` so it takes effect without a restart |
| `/players` | any user | who is online now + everyone seen, admin gets kick/mute/ban buttons |
| `/users` | admin | users, roles, create invite codes, revoke sessions, disable account |
| `/notes` | any user | shared notes board, admins can pin and hide |
| `/settings` | admin | hostname, max players, map group, game mode/type, tickrate (read-only display), Discord webhook (masked, with a **send test** button); listen address, TLS and base_url are *not* editable here — config file only |

**Two kinds of admin, deliberately separate.** An *armourer admin* can use the website.
An *in-game admin* has SourceMod flags in `admins.cfg` and can `sm_ban` from the console.
Being one does not make you the other: the `/admins` page edits the SourceMod list directly
and independently of armourer accounts, so granting website access can never silently grant
game privileges. The one convenience that is safe: the page can pre-fill a SteamID from the
armourer profile you are looking at, and it always shows what changed before it writes.

## 13. CLI

```
arm serve                 run the web server (this is what systemd runs)
arm status [--json]       print the same status the dashboard shows
arm invite [--days 7]     print a one-time invite code
arm user add <name> [--admin] | arm user passwd <name> | arm user list
arm apply [--dry-run]     apply the staged queue from the terminal
arm backup [--label x]    make a backup now
arm doctor                check the install: config readable, sudo works, journal group
                          ok, data dir writable, rcon answers, A2S answers, SELinux AVCs,
                          and the reverse proxy is forwarding correctly
arm migrate               run pending database migrations (also run automatically by serve)
```

`arm doctor` matters: it is how the friend proves his install is correct without reading a
manual, and how you debug his box over the phone.

**Updating armourer later** is a deploy script, not a CLI command: `deploy/update.sh` fetches
the release binary (or `git pull` + `cargo build --release` if he prefers), runs
`arm migrate`, restarts `armourer.service`, and runs `arm doctor`. It never touches the game
container, and it keeps the previous binary as `arm.old` so a bad update is one `mv` away.

## 14. Changes needed in `csgo-server` first

Small, and they belong there, not in `armourer`:

1. **PR #1 — rotation override.** In `files/entrypoint.sh`, if
   `config/maplist.custom.cfg` exists, `exec` that instead of regenerating `maplist.cfg`
   from `CSGO_MAP_ROTATION`. ~6 lines + a README note. Without this, `armourer`'s rotation
   edits are silently erased on the next start.
2. **PR #2 — Workshop support (only if spike S1 says `host_workshop_map` is the way).**
   New `CSGO_WORKSHOP_IDS` / `CSGO_WORKSHOP_COLLECTION` + `CSGO_WEBAPI_KEY` env vars, added
   as `-authkey` and `+host_workshop_*` launch args, read from a file in the data dir so
   `armourer` can edit it without touching `/etc`.
3. **PR #3 — stable log file.** Make sure srcds' own log path is predictable
   (`-logfile "logs/server.log"`), so the log page has a root-free fallback.
4. **PR #4 — `CSGO_QUIET_BOOT=0` style flag (optional).** Nothing that prints the rcon
   password to the journal. Worth checking; `entrypoint.sh` currently generates one if empty.

## 15. Deployment decisions (resolved with Timmy, 2026-12-08)

| # | Question | Decision | What it forces |
|---|---|---|---|
| 1 | How do players reach the page? | **His reverse proxy, with a real TLS certificate** | `armourer` binds `127.0.0.1:9090` only. Cookies are `Secure` always. No cert files to manage in the app. |
| 2 | Data dir path | **`/mnt/services/csgo`** | `install.sh --data-dir /mnt/services/csgo`; owner/group still to be confirmed on his box (see below). |
| 3 | Reverse proxy + domain available? | **Yes — Caddy, and he has a domain** | Ship a ready-made Caddyfile snippet (§15a). Caddy sets `X-Forwarded-For`/`-Proto` itself. |
| 4 | Who provides GSLT + Steam Web API key? | **Timmy's Steam account** | GSLT already lives in `/etc/csgo/csgo.env`. The Web API key is only needed if spike S1 picks the `host_workshop_map` route; it goes in `armourer.toml` (mode 640, never committed) and is revocable at steamcommunity.com/dev/apikey. Note for the handoff: the key is tied to Timmy's account, so if you two ever part ways he must swap in his own. |
| 5 | SELinux on his Fedora box | **Unresolved — spike S2** | See §16. |

Still to get from him, and none of it blocks writing code:

- **The Discord webhook URL itself** — you create it and paste it into the config; nothing
  about it needs him, but the channel choice does (a private admin channel, not the general one).
- The **hostname** the dashboard lives at (e.g. `arm.hisdomain.tld`) — it becomes `base_url`.
- The **owner:group of `/mnt/services/csgo`**, so `install.sh` knows which group to add
  `armourer` to instead of guessing `csgo`.
- Whether he wants the page reachable from the internet at all, or only via his VPN. A
  friends-only server does not need a public dashboard; if he can put it behind Tailscale
  *and* keep the domain, do that.

### 15a. Reverse proxy (Caddy)

Caddy is the easy case: automatic HTTPS, and it forwards the headers we need by itself. The
one thing it needs told is **do not buffer the streamed responses** — the live log page and
the status auto-refresh are SSE, and a buffering proxy makes them look frozen until the
buffer fills.

```caddyfile
# /etc/caddy/Caddyfile — add to his existing config
arm.hisdomain.tld {
    reverse_proxy 127.0.0.1:9090 {
        flush_interval -1   # stream SSE immediately instead of buffering
    }
}
```

Then `systemctl reload caddy`, and set `base_url = "https://arm.hisdomain.tld"` in
`armourer.toml`. Two supporting details in the app:

- Responses that stream (SSE) also send `X-Accel-Buffering: no` and
  `Cache-Control: no-store`, so it behaves even behind a proxy we did not configure.
- `arm doctor` checks the whole path end to end: it fetches `base_url` and complains if
  `X-Forwarded-Proto` did not arrive as `https` (means he proxied over plain HTTP or forgot
  the directive) or if the SSE endpoint arrives buffered.

If he ever moves `armourer` off Caddy, the fallback is `tls = { cert = ..., key = ... }` in
the config file, which makes the app serve HTTPS itself. Kept small and tested, but not
documented as the primary route.

## 16. SELinux (his box is Fedora Server, enforcing)

`csgo-server` bind-mounts the data dir with `:Z`, which relabels it to `container_file_t`.
A normal daemon reading that directory can be denied by SELinux even when Unix permissions
allow it — and the denial is silent unless you look. Mitigations, in order of preference:

1. Keep `armourer`'s own state (db, staging, backups) in `/var/lib/armourer`, which is
   normally labelled and needs no policy work. Only installs touch the game dir.
2. Run `armourer.service` as a plain service (it will land in `unconfined_service_t`, which
   is permissive-ish) and verify with a real install + `arm doctor`.
3. If `sudo ausearch -m avc -ts recent` shows denials, ship a small policy module generated
   with `audit2allow` from a reviewed denial log, in `deploy/selinux/`.

**Spike S2:** install on a Fedora VM (or his box with a screen share), run `arm doctor`, and
confirm no AVCs. Half a day, and it prevents a "works on my machine" handoff.

## 17. Testing

- **Unit**: config parsing, invite codes, password hashing, vote tallies, state-machine
  transitions (including "cannot apply a rejected request"), zip path safety, workshop URL →
  id parsing, rotation file generation.
- **Protocol**: a fake RCON server on `127.0.0.1:0` in-process (correct auth, bad auth,
  split packets, timeout). A2S is covered by the crate plus a wrapper test with a canned
  reply.
- **Database**: migrations on an in-memory DB; every query used by a page gets one test.
- **Web**: `axum::Router` tested with `tower::ServiceExt::oneshot` — status codes, redirects,
  "player gets 403 on /server", "expired session redirects to /login", CSRF rejection.
- **Proxy trust**: `client_ip()` uses `X-Forwarded-For` when the peer is loopback and ignores
  it when the peer is not; a spoofed `X-Forwarded-For` from a direct connection does not
  bypass the login rate limit; SSE responses carry `X-Accel-Buffering: no`.
- **Privilege code**: a fake `systemctl` shell script on `PATH` in tests, so the control
  module is tested without root, including "sudo refused" and "unit failed to come back".
- **Apply engine**: a temp-directory fake game dir; tests for happy path, plugin that fails
  to load (fake log line), rollback restoring the exact bytes, and the lock refusing a
  second concurrent apply.
- **Manual acceptance checklist** in `deploy/TESTING.md` for the friend's real box.

## 18. What "done" means

A friend who is not a programmer can: install it with one script, run `arm doctor` and see
all green, log in, restart the server from the page, and approve a map request such that the
map is playable 3 minutes later — and if it fails, the server comes back up exactly as it was.
