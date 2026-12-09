# armourer

A small web page and command-line tool for a CS:GO 1.128-tick server you run for your
friends. Command name: `arm`.

You sign in with an account an admin made for you, see whether the server is up and who is
on it, read the log as it scrolls, and — if you are an admin — start, restart or stop the
server. Later versions add a board where players ask for maps and vote on them.

It is one Rust binary. No Node, no npm, no JavaScript build, no database server.

## What works

- **Status** — is the server answering, which map, who is on it, tickrate, load, free disk.
  Refreshes itself every few seconds without reloading the page.
- **Server control** — start, stop, restart. Admin only, every use written down with a name
  against it, one operation at a time.
- **Live log** — the game server's journal, last few hundred lines then streaming.
- **Players** — who is on, and kick/ban buttons for admins (through SourceMod's `sm_kick`
  and `sm_ban`).
- **Accounts** — invite codes from an admin, argon2id passwords, sessions you can revoke,
  and no way to reset a password by email because there is no email anywhere in this system.
- **Requests** — players ask for a map, plugin or extension and say why; everyone votes and
  comments; an admin approves or turns it down with a reason.
- **Staging** — an approved request is downloaded or uploaded, checked, and set aside. A zip
  that climbs out of its folder, contains a symlink, is oversized, or holds a file type a
  Source server has no business holding is refused. Files are judged by their first bytes,
  not their names.
- **Apply and roll back** — back up, copy in, restart, wait for the server to answer again.
  If it does not answer, the backup goes straight back. One button undoes an apply.
- **Apply when the server is empty** — an admin says now, it goes on when the last player logs
  off. The wait is bounded (an hour by default) and on expiry the change stays staged and the
  admin who asked is told, because an unbounded wait is a change that never happens while
  everyone believes it is coming.
- **Backups page** — every backup taken, what it was for, and a button to put one back. Whole
  snapshots from `arm backup` are listed alongside, with the ones retention is about to delete
  marked in advance, and the newest one refusing to be thrown away without a second thought.
- **Installed page** — the maps, plugins and extensions actually in the game folder, which of
  the maps the rotation plays, and which request each one came from. Read-only: the rotation
  file is rewritten by the container on every start, so editing it from here would be a button
  that quietly does nothing.
- **In-game admins page** — SourceMod's `admins.cfg`, edited from the browser and shown as the
  exact file before it is written. Separate from armourer accounts on purpose: a website login
  is not a game privilege. It refuses to remove the last admin, and says so if SourceMod could
  not be told to reload.
- **Settings page** — five server settings you may change (name, slots, map group, game type,
  game mode), written into the one file the container is built to append. Everything else is
  shown read-only, and secrets are reported as `set` or `not set` — never as characters of the
  secret.
- **Notes page** — small notices with an audience. Anyone signed in can post; only admins can
  pin one or write it for admins only, and admin-only notes are filtered out in the query.
- **`arm doctor`** — sixteen checks that say what is wrong with an install and how to fix it,
  including whether the folders the settings and admin pages write to are actually writable.
- **Installer** — `deploy/install.sh` sets up the account, the sudoers rule, the config and
  the systemd unit, then runs the doctor. `--dry-run` shows every step first.
- **Discord** — one line per event (server down, back up, someone restarted it, a new
  account, a request applied or rolled back) into a channel you pick.

## What does not exist yet

- **Workshop maps.** Staging refuses them and says so out loud: how a legacy CS:GO server
  takes a Workshop item is still unproven (spike S1 in the plan), and guessing would install
  the wrong files on a live server. Map zips and browser uploads work.
- **Editing the map rotation** needs the container change that lets a host file win. armourer
  writes `config/maprotation.cfg` in the game folder and says plainly that the server picks it
  up on the next restart — it never touches `csgo/cfg/maplist.cfg`, because the container
  regenerates that one and would be right to. The container side (`host-managed-rotation`
  branch of csgo-server) has to be deployed for the file to be read.
- **A container that ignores host files still wins.** `/admins` writes both SourceMod's
  `admins.cfg` (picked up now) and `config/admins.cfg` (the one a container can prefer over
  `CSGO_ADMINS`). If the host copy cannot be written the page says so, because a quiet undo at
  the next restart is the worst kind of bug.
- **Nothing reaches the game server without a restart except `sm_rehash`.** There is no
  live-reload of maps or plugins, because Source does not really support it.

## Getting it running

You need Rust (1.85 or newer, because the crate uses edition 2024).

```sh
git clone https://github.com/NurdW/armourer
cd armourer
cargo build --release
```

The binary is `target/release/arm`.

1. **Write the config.** Copy `deploy/armourer.toml.example` to `/etc/armourer/armourer.toml`
   and edit it. The two things you must set are `base_url` (the https address your proxy
   serves) and `rcon_password` (copied from your game server's env file).
2. **Make the first account.** There is a chicken-and-egg problem: the web page needs an
   admin, and the first admin has to be made on the command line.

   ```sh
   sudo arm user add yourname --admin
   ```
3. **Run it.**

   ```sh
   sudo arm serve
   ```

   It listens on `127.0.0.1:9090` and expects something else (Caddy) to terminate HTTPS in
   front of it. `deploy/armourer.service` is the systemd unit for that.

Without a config it will tell you what is missing in a sentence rather than a stack trace.

## Commands

| Command | What it does |
| --- | --- |
| `arm serve` | Run the web server (this is what systemd runs) |
| `arm status` | Print what the dashboard says; `--json` for scripts |
| `arm invite [--days N]` | Print a one-time invite code for a new player |
| `arm user add <name> [--admin]` | Make an account, prompting for the password twice |
| `arm user passwd <name>` | Set someone's password and sign their other browsers out |
| `arm user list
arm maps            # what is in the game folder right now
arm apply --dry-run # what the staged queue would do, changing nothing
arm apply           # the same thing the Apply button does, over ssh
arm backup          # one archive: plugins, maps, host config and the database
arm backup --list` | List accounts |
| `arm migrate` | Apply pending database changes (every command does this anyway) |

`arm -c /path/to/armourer.toml <command>` points it somewhere else than
`/etc/armourer/armourer.toml`.

## How it keeps you safe

- **It is not root.** Server control goes through one `sudo` rule that allows exactly
  `systemctl start|stop|restart|is-active|show csgo` and nothing else. See
  `deploy/sudoers-armourer`.
- **Nothing user-typed becomes a shell command.** Every external call is an argument list,
  so there is no string to inject into.
- **Loopback only.** It binds `127.0.0.1`. The public address belongs to your proxy, which
  has the real certificate.
- **Cookies are `HttpOnly`, `SameSite=Lax` and `Secure`** (unless you deliberately run plain
  HTTP, which it warns you about on every start).
- **Secrets stay out of logs.** The rcon password, session tokens, invite codes and the
  Discord webhook URL are never printed. Invite codes and session tokens are only ever
  stored as hashes, so a stolen database cannot be used to sign in or register.
- **Password guessing is slowed down.** Five wrong tries from one address in fifteen minutes
  and that address waits.

## Tests

```sh
cargo test              # everything
cargo clippy --all-targets -- -D warnings
```

The tests never need root, a game server, or the internet: `sudo` and `systemctl` are
replaced by small fakes in `tests/fake-bin`, Discord is a local fake server, and the
database is a fresh in-memory SQLite for each test.

## How the code is laid out

| Path | What lives there |
| --- | --- |
| `src/main.rs` | the `arm` command line |
| `src/config.rs` | the config file and its complaints |
| `src/db.rs`, `src/db/ids.rs` | SQLite, migrations, ids and hashes |
| `src/auth/` | passwords, invites, users, sessions |
| `src/game/` | everything that touches the game server or the machine: a2s status, rcon, `/proc`, `systemctl`, the log, the poller |
| `src/web/` | the pages, the router, who-is-this-request middleware |
| `templates/`, `static/` | the HTML and the one CSS file |
| `migrations/` | the schema, in order |
| `docs/plans/` | the design and the build plan, including why things are the way they are |
