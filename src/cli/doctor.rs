//! `arm doctor` — one command that answers "is this install actually wired up?".
//!
//! Every check is a small function returning `Check { name, ok, detail }`, so a check can be
//! tested on its own and so the output reads like a list of questions with answers. A check
//! that cannot run says `skipped:` rather than pretending to pass.
//!
//! Nothing here needs root beyond what the sudoers rule already allows, and nothing prints a
//! secret: the rcon password and the Discord webhook URL are compared and reported around,
//! never echoed.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::config::Config;
use crate::db::Db;
use crate::game::{a2s, control::Control, proc, rcon};

/// One question and its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

impl Check {
    pub fn good(name: &'static str, detail: impl Into<String>) -> Check {
        Check {
            name,
            ok: true,
            detail: detail.into(),
        }
    }

    pub fn bad(name: &'static str, detail: impl Into<String>) -> Check {
        Check {
            name,
            ok: false,
            detail: detail.into(),
        }
    }

    /// Not a failure and not a pass: the thing being checked is not in play here.
    fn skip(name: &'static str, detail: impl Into<String>) -> Check {
        Check {
            name,
            ok: true,
            detail: format!("skipped: {}", detail.into()),
        }
    }
}

/// Run a command with an argument list — never a shell string, so nothing typed anywhere can
/// end up in it.
fn command_output(program: &str, args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new(program).args(args).output()
}

/// The database file opens and has the current schema.
pub fn check_db(config: &Config) -> Check {
    let path = config.db_path();
    match Db::open(&path) {
        Ok(db) => match db.migrate() {
            Ok(()) => {
                let version = db.meta("schema_version").ok().flatten().unwrap_or_default();
                Check::good("database", format!("{} (schema {version})", path.display()))
            }
            Err(err) => Check::bad("database", format!("could not migrate: {err}")),
        },
        Err(err) => Check::bad(
            "database",
            format!("could not open {}: {err}", path.display()),
        ),
    }
}

/// A directory that exists and that this user can actually write into.
pub fn check_writable(name: &'static str, path: &Path) -> Check {
    if !path.exists() {
        return Check::bad(name, format!("{} does not exist", path.display()));
    }
    let probe = path.join(".armourer-write-test");
    match std::fs::write(&probe, b"probe") {
        Ok(()) => {
            std::fs::remove_file(&probe).ok();
            Check::good(name, path.display().to_string())
        }
        Err(err) => Check::bad(name, format!("cannot write to {}: {err}", path.display())),
    }
}

/// Does `game_dir` look like a game folder at all?
///
/// The one mistake that installs files nobody can load: pointing `game_dir` at the mount root
/// instead of the `serverfiles` folder inside it. The copy succeeds and the server never sees
/// a thing, which is a bad afternoon to debug.
pub fn check_game_dir(config: &Config) -> Check {
    let inside = config.game_dir.join("csgo");
    if inside.is_dir() {
        return Check::good("game folder", config.game_dir.display().to_string());
    }
    let guess = config.data_dir.join("serverfiles");
    Check::bad(
        "game folder",
        format!(
            "{} has no `csgo` folder inside it, so nothing copied there would be found. For a              csgo-server container it is usually {} — set game_dir in the config.",
            config.game_dir.display(),
            guess.display()
        ),
    )
}

/// Can the pages that write files actually write them?
///
/// The settings page writes `<mount>/config/server.custom.cfg` and the in-game admin page
/// writes `csgo/addons/sourcemod/configs/admins.cfg`. Both fail with a permission error that
/// looks like a web bug, so say it here instead.
pub fn check_writable_by_pages(config: &Config) -> Vec<Check> {
    use crate::mods::{inventory, sourcemod_admins};
    let mut checks = Vec::new();

    // The host config folder: it may not exist yet, in which case what matters is whether we
    // could create it.
    let host_config = inventory::host_config_dir(&config.game_dir);
    let (what, detail) = if host_config.is_dir() {
        (
            std::fs::metadata(&host_config).is_ok_and(|meta| meta.permissions().readonly()),
            format!("{} is read-only", host_config.display()),
        )
    } else {
        let parent = host_config
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| config.game_dir.clone());
        (
            !parent.is_dir(),
            format!(
                "{} does not exist and {} is not a folder either, so the settings page cannot                  write there",
                host_config.display(),
                parent.display()
            ),
        )
    };
    checks.push(if what {
        Check::bad(
            "settings folder",
            format!("{detail} — the settings page cannot save"),
        )
    } else {
        Check::good("settings folder", host_config.display().to_string())
    });

    // SourceMod's configs folder. No SourceMod at all is a warning, not a failure: the page
    // is simply not useful on that server yet.
    let configs = sourcemod_admins::path(&config.game_dir)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    checks.push(if configs.is_dir() {
        if std::fs::metadata(&configs).is_ok_and(|meta| meta.permissions().readonly()) {
            Check::bad(
                "sourcemod configs",
                format!("{} is read-only, so the admin list cannot be edited", configs.display()),
            )
        } else {
            Check::good("sourcemod configs", configs.display().to_string())
        }
    } else {
        Check::skip(
            "sourcemod configs",
            format!(
                "{} is not there, so SourceMod is not installed yet and the in-game admin page has nothing to edit",
                configs.display()
            ),
        )
    });
    checks
}

/// Can we actually tell systemd to start and stop the server? This is the sudoers rule being
/// proven rather than assumed.
pub fn check_control(config: &Config) -> Check {
    match Control::from_config(config).and_then(|control| control.is_active()) {
        Ok(state) => Check::good(
            "server control",
            format!("sudo + systemctl work; the unit is {state:?}"),
        ),
        Err(err) => Check::bad(
            "server control",
            format!(
                "`sudo -n systemctl is-active {}` failed: {err} — check the sudoers drop-in \
                 and that the unit exists",
                config.container_unit
            ),
        ),
    }
}

/// Can we read the game server's journal? The log page depends on it.
pub fn check_journal(unit: &str) -> Check {
    match command_output("journalctl", &["-o", "cat", "-n", "1", "-u", unit]) {
        Ok(out) if out.status.success() => Check::good("journal", format!("readable for {unit}")),
        Ok(out) => Check::bad(
            "journal",
            format!(
                "journalctl said: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ),
        Err(err) => Check::bad("journal", format!("could not run journalctl: {err}")),
    }
}

/// Pull one `KEY=value` out of a shell-style env file, ignoring comments and quotes.
fn env_value(path: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if name.trim() == key {
            return Some(
                value
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .to_string(),
            );
        }
    }
    None
}

/// The rcon password copied into `armourer.toml` still matches the one the game server is
/// using. This is the failure mode of copying it at install time: someone rotates the password
/// and armourer goes quiet about why.
pub fn check_rcon_drift(config: &Config) -> Check {
    let Some(ours) = config.rcon_password.as_ref() else {
        return Check::skip(
            "rcon password",
            "no rcon_password in the config, so rcon features are off",
        );
    };
    let env = &config.env_file;
    if !env.exists() {
        return Check::bad(
            "rcon password",
            format!(
                "{} is not readable, so the password cannot be compared",
                env.display()
            ),
        );
    }
    let Some(theirs) = env_value(env, "CSGO_RCON_PW") else {
        return Check::bad(
            "rcon password",
            format!("no CSGO_RCON_PW in {}", env.display()),
        );
    };
    if theirs == ours.expose() {
        Check::good("rcon password", "matches the game server's")
    } else {
        Check::bad(
            "rcon password",
            format!(
                "the password in {} is not the one in the config — someone rotated it. Re-run \
                 install.sh --resync.",
                env.display()
            ),
        )
    }
}

/// Ask the running server itself. "Wrong password" and "nothing is listening" are different
/// answers and the fix is different, so they are reported differently.
pub async fn check_rcon(config: &Config) -> Check {
    let Some(password) = config.rcon_password.as_ref() else {
        return Check::skip("rcon", "no rcon_password in the config");
    };
    let addr = config.resolve_game_addr();
    match tokio::time::timeout(
        Duration::from_secs(5),
        rcon::run(addr, password.expose(), "status"),
    )
    .await
    {
        Err(_) => Check::bad("rcon", format!("{addr} did not answer within 5s")),
        Ok(Ok(reply)) => {
            let first = reply.lines().next().unwrap_or("").trim();
            Check::good("rcon", format!("answered: {first}"))
        }
        Ok(Err(err)) => {
            let text = err.to_string();
            if text.contains("authentication failed") {
                Check::bad(
                    "rcon",
                    "connects but refuses the password — wrong password in the config, or it was rotated",
                )
            } else if text.contains("refused") || text.contains("unreachable") {
                Check::bad(
                    "rcon",
                    format!("nothing listening on {addr} — is the server up?"),
                )
            } else {
                Check::bad("rcon", text)
            }
        }
    }
}

/// The A2S status query the dashboard is built on.
pub async fn check_a2s(config: &Config) -> Check {
    let addr = config.resolve_game_addr();
    match tokio::time::timeout(Duration::from_secs(5), a2s::query_async(addr)).await {
        Err(_) => Check::bad("a2s", format!("{addr} did not answer within 5s")),
        Ok(Ok(status)) => Check::good(
            "a2s",
            format!(
                "{} — {} player(s) on {}",
                status.hostname,
                status.players.len(),
                status.map
            ),
        ),
        Ok(Err(err)) => Check::bad("a2s", format!("{addr}: {err}")),
    }
}

/// Free space on the game volume. A full disk mid-copy is the worst time to find out.
pub fn check_disk(config: &Config) -> Check {
    match proc::disk_usage(&config.data_dir) {
        Ok((_total, free)) => {
            const GB: u64 = 1024 * 1024 * 1024;
            if free < GB {
                Check::bad(
                    "disk space",
                    format!(
                        "only {} MB free on {} — an apply needs room for backups",
                        free / (1024 * 1024),
                        config.data_dir.display()
                    ),
                )
            } else {
                Check::good("disk space", format!("{} GB free", free / GB))
            }
        }
        Err(err) => Check::bad("disk space", err.to_string()),
    }
}

/// TLS fallback files, if configured: present and not readable by the world.
pub fn check_tls(config: &Config) -> Check {
    let Some(tls) = &config.tls else {
        return Check::skip(
            "tls",
            "no [tls] section — a reverse proxy is expected to terminate HTTPS",
        );
    };
    for (what, path) in [("cert", &tls.cert), ("key", &tls.key)] {
        let Ok(meta) = std::fs::metadata(path) else {
            return Check::bad("tls", format!("{what} {} does not exist", path.display()));
        };
        // A private key readable by anyone on the box is not a private key.
        if what == "key" && meta.permissions().mode() & 0o077 != 0 {
            return Check::bad(
                "tls",
                format!(
                    "{} is readable by group or others (mode {:o}) — chmod 600 it",
                    path.display(),
                    meta.permissions().mode() & 0o777
                ),
            );
        }
    }
    Check::good("tls", "certificate and key present, key not world-readable")
}

/// The CSS and JS are compiled into the binary, so this can only fail if the binary was built
/// from a broken tree. Cheap to prove anyway.
pub fn check_assets() -> Check {
    let assets = crate::web::embedded_assets();
    if assets.iter().any(|(_, bytes)| *bytes == 0) {
        Check::bad("static assets", "one of the embedded files is empty")
    } else {
        let names: Vec<&str> = assets.iter().map(|(name, _)| *name).collect();
        Check::good("static assets", names.join(", "))
    }
}

/// SELinux, because the friend's box is Fedora and enforcing. Denials are printed as they came
/// out of `ausearch` rather than paraphrased.
pub fn check_selinux() -> Check {
    let Ok(out) = command_output("getenforce", &[]) else {
        return Check::skip(
            "selinux",
            "getenforce is not installed (not a Fedora/RHEL box?)",
        );
    };
    let mode = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if mode.eq_ignore_ascii_case("disabled") || mode.eq_ignore_ascii_case("permissive") {
        return Check::good("selinux", mode.clone());
    }
    match command_output("ausearch", &["-m", "avc", "-ts", "1hour"]) {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            let denials: Vec<&str> = text
                .lines()
                .filter(|line| line.contains("avc:"))
                .rev()
                .take(3)
                .collect();
            if denials.is_empty() {
                Check::good("selinux", "enforcing, no denials in the last hour")
            } else {
                Check::bad(
                    "selinux",
                    format!(
                        "enforcing, and it refused things in the last hour:\n{}",
                        denials.join("\n")
                    ),
                )
            }
        }
        // ausearch exits non-zero when there is nothing to find, which is the good case.
        Ok(_) => Check::good("selinux", "enforcing, no denials found"),
        Err(_) => Check::good("selinux", "enforcing (ausearch not available to confirm)"),
    }
}

/// Discord, if configured. The URL is never printed, not even on failure.
pub async fn check_discord(config: &Config, ping: bool) -> Check {
    let Some(webhook) = config.notify.discord_webhook.as_ref() else {
        return Check::skip("discord", "no webhook configured — nothing will be posted");
    };
    if !ping {
        return Check::good(
            "discord",
            "configured (pass --notify to send a test message)",
        );
    }
    let body = serde_json::json!({
        "content": "armourer doctor: this is a test message",
    });
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap_or_default();
    match client.post(webhook.expose()).json(&body).send().await {
        Ok(response) if response.status().is_success() => {
            Check::good("discord", "test message posted")
        }
        Ok(response) => Check::bad(
            "discord",
            format!("the webhook answered {}", response.status()),
        ),
        Err(_) => Check::bad(
            "discord",
            "could not reach the webhook (network, or a deleted webhook)",
        ),
    }
}

/// The whole path a browser takes: proxy, TLS, forwarded headers.
///
/// This is the check that catches "it works on localhost but not through the domain", which
/// is the most common way an install like this fails.
pub async fn check_proxy(config: &Config) -> Check {
    if !config.base_url.scheme().starts_with("http") {
        return Check::bad("proxy path", "base_url is not an http(s) address");
    }
    if config.base_url.scheme() == "http" {
        return Check::skip(
            "proxy path",
            "base_url is plain http, so there is no proxy to prove",
        );
    }
    let url = config
        .base_url
        .join("/healthz")
        .unwrap_or_else(|_| config.base_url.clone());
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_default();
    let response = match client.get(url.clone()).send().await {
        Ok(response) => response,
        Err(err) => {
            return Check::bad(
                "proxy path",
                format!("could not fetch {url}: {err} — is the proxy running and the name right?"),
            );
        }
    };
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Check::bad(
            "proxy path",
            format!("{url} answered {status} — armourer may not be running behind it"),
        );
    }
    // The probe tells us what armourer thought the request was: https (so the proxy said so)
    // and over what address.
    if !body.contains("proto=https") {
        return Check::bad(
            "proxy path",
            format!(
                "the page loaded but armourer did not see it as https — the proxy is not \
                 sending X-Forwarded-Proto (it said {:?})",
                body.trim()
            ),
        );
    }
    Check::good("proxy path", format!("{url} reached armourer over https"))
}

/// Every check, in the order someone would fix them: config and disk first, then the server,
/// then the outside world.
pub async fn run(config: &Config, ping_notify: bool) -> Vec<Check> {
    let mut checks = vec![
        check_writable("data dir", &config.data_dir),
        check_writable("state dir", &config.state_dir),
        check_game_dir(config),
        check_db(config),
        check_disk(config),
        check_assets(),
        check_tls(config),
        check_selinux(),
        check_control(config),
        check_journal(&config.container_unit),
        check_rcon_drift(config),
        check_a2s(config).await,
        check_rcon(config).await,
        check_discord(config, ping_notify).await,
        check_proxy(config).await,
    ];
    // The pages that write files get their own checks, because a permission error on a web
    // form looks like a bug in the form.
    checks.splice(3..3, check_writable_by_pages(config));
    checks
}

/// Plain-text output, one line per check.
pub fn render(checks: &[Check]) -> String {
    let width = checks
        .iter()
        .map(|check| check.name.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for check in checks {
        let mark = if check.ok { "ok  " } else { "FAIL" };
        out.push_str(&format!(
            "[{mark}] {:width$}  {}\n",
            check.name,
            check.detail,
            width = width
        ));
    }
    let failed = checks.iter().filter(|check| !check.ok).count();
    out.push_str(&if failed == 0 {
        format!("\n{} checks, nothing to fix.\n", checks.len())
    } else {
        format!("\n{} of {} checks failed.\n", failed, checks.len())
    });
    out
}

/// Did everything pass? `arm doctor` uses this for its exit code.
pub fn all_ok(checks: &[Check]) -> bool {
    checks.iter().all(|check| check.ok)
}
