# Changelog

Everything notable, newest first. The format is the one on keepachangelog.com: `Added` for
new things, `Fixed` for things that were broken, `Changed` for things that work differently.

## Unreleased

The request half: players ask, admins decide, and the server gets the map — with a way back.

### Added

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
- Discord events `request.new`, `request.approved`, `request.rejected`, `request.applied`,
  `request.rolled-back`.

### Not here yet

- Workshop maps: staging refuses them and says so, until spike S1 settles how a legacy CS:GO
  server takes a Workshop item.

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
