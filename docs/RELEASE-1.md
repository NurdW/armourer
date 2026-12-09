# Release 1 — what you are getting

Tagged `v0.1.0`. This is the version to put on the real box, because it is the useful part
on its own and it is the part that proves the assumptions everything else depends on.

## What works

| Page | What you can do |
| --- | --- |
| `/` | See whether the server is answering, why not if it is not, the map, the players, tickrate, load, free memory and disk, and the last few actions. Updates itself. |
| `/server` | Start, stop, restart. Admin only. One at a time. Written down with your name on it. |
| `/logs` | The game server's journal: last few hundred lines, then live. |
| `/players` | Who is on. Admins can kick and ban through SourceMod. |
| `/users` | Admin only: make invite codes, reset a password, change a role, disable an account. |
| `/login`, `/register` | Sign in, or use an invite code to make your account. |

Command line: `arm status [--json]`, `arm invite`, `arm user add|passwd|list`, `arm migrate`,
`arm serve`.

100 tests, `cargo clippy --all-targets -- -D warnings` clean. The tests need no root, no game
server and no internet.

## What does not exist yet

Do not look for these; they are later milestones.

- The request board — no maps, plugins or extensions can be asked for, voted on or commented
  on.
- Nothing downloads anything. No Workshop, no zip URLs, no uploads.
- Nothing writes to the game directory. There is no staging area, no apply, no backup and no
  rollback.
- `arm doctor` is a stub that says so. The checks it will do (sudo rule, journal access,
  rcon, SELinux, config drift) are done by hand for now.
- No installer. `deploy/` has the unit file, the sudoers file and a Caddy fragment; you copy
  them yourself.
- No in-game admin list page (`/admins`), no `seen_players` history page, no notes.

## The three things that could still change the design

1. **Spike S1 — Workshop maps on legacy CS:GO.** The plan assumes a Workshop subscription
   still works for CS:GO 1.128. Items updated for CS2 ship Source 2 `.vpk` files that the
   old engine cannot mount, so some maps may simply not work, and the answer may change what
   the request board is allowed to offer. Do this on a machine with a working local install
   before deleting it.
2. **Spike S2 — SELinux on the Fedora box.** The friend's machine is SELinux enforcing. The
   plan assumes armourer reads the journal as a member of `systemd-journal` and shells out
   through `sudo` with `NoNewPrivileges=false` in its unit. Either of those can be refused in
   ways that only show up on the real box, and a refusal changes how the log page and the
   control page are built.
3. **Notification volume.** Every event goes to one Discord channel, with identical messages
   inside a minute collapsed. Nobody has lived with that for a week. If a flapping network or
   a busy Friday makes it noise, the fix is probably per-event channels or a quieter default
   list — which changes the config format.

## Rough edges we already know about

- The status page polls `/partial/status` every five seconds rather than being pushed. With a
  dozen people that is nothing; it is also the simplest thing that works, and the SSE plumbing
  for the log page is already there if it ever needs changing.
- A kick or ban needs SourceMod. Without it the button reports what the server said
  (`Unknown command`) rather than falling back to a vanilla command.
- The login rate limit is per address and in memory, so a restart clears it.
- There is no forgotten-password flow at all, on purpose: nothing in this system can prove who
  you are, so an admin makes a new password and reads it out to you.

## Trying it

```sh
cargo build --release
sudo mkdir -p /etc/armourer /var/lib/armourer
sudo cp deploy/armourer.toml.example /etc/armourer/armourer.toml   # then edit it
sudo arm user add yourname --admin
arm serve            # then open http://127.0.0.1:9090 on the box
```

For anything real, put Caddy in front (`deploy/Caddyfile.example`) and run it as a service
(`deploy/armourer.service`, `deploy/sudoers.d-armourer`).
