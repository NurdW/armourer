# Vendored files

armourer has no build step and no package manager: everything it needs is in the repository,
so `cargo build` on a machine with no internet still produces a working binary.

## static/htmx.min.js

| | |
| --- | --- |
| Project | htmx |
| Version | 2.0.8 |
| Downloaded from | `https://unpkg.com/htmx.org@2.0.8/dist/htmx.min.js` |
| Upstream | <https://github.com/bigskysoftware/htmx> |
| License | 0BSD (Zero-Clause BSD) |
| Downloaded | 2026-12-08 |
| Size | 51,250 bytes |

**Why it is here rather than from a CDN:** the page is served to a handful of friends on a
machine you own. Pulling a script from someone else's server on every page load would mean
(a) the dashboard is broken when that CDN is down or blocked, (b) your friends' browsers
tell a third party every time they check the server, and (c) an outage at the CDN becomes an
outage for us.

**How to update:** download the new file over the old one, run the test suite (the pages that
use htmx are covered by `tests/web_dashboard.rs` and `tests/web_server.rs`), and change the
version in the table above.

```sh
curl -sfsL -o static/htmx.min.js https://unpkg.com/htmx.org@<version>/dist/htmx.min.js
```

## static/app.css

Written for this project. No third-party CSS framework, so nothing to track.
