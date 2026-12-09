use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::str::FromStr;

use serde::Deserialize;
use url::Url;

use crate::error::{Error, Result, SecretString};

/// Where the game server lives on this box (confirmed with the friend).
pub const DEFAULT_DATA_DIR: &str = "/mnt/services/csgo";
pub const DEFAULT_ENV_FILE: &str = "/etc/csgo/csgo.env";
pub const DEFAULT_STATE_DIR: &str = "/var/lib/armourer";
pub const DEFAULT_LISTEN: &str = "127.0.0.1:9090";
pub const DEFAULT_GAME_PORT: u16 = 27015;

/// How maps from the Steam Workshop get onto the server. Decided by spike S1; the safe default
/// is upload-only because a Workshop item updated for CS2 cannot load on a Source 1 server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkshopMode {
    Steamcmd,
    HostWorkshop,
    #[default]
    UploadOnly,
}

#[derive(Debug, Clone)]
pub struct Tls {
    pub cert: PathBuf,
    pub key: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct Notify {
    pub discord_webhook: Option<SecretString>,
    /// Empty means "every event" (the agreed default).
    pub events: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub listen: SocketAddr,
    pub data_dir: PathBuf,
    pub container_unit: String,
    pub env_file: PathBuf,
    pub rcon_password: Option<SecretString>,
    pub state_dir: PathBuf,
    pub base_url: Url,
    pub trusted_proxies: Vec<ipnet::IpNet>,
    pub session_hours: u32,
    pub invite_days: u32,
    pub upload_limit_mb: u32,
    /// The game folder that staged files get copied into — the one that contains `csgo/`.
    ///
    /// For the csgo-server container the host directory is mounted at `/home/csgo/server`
    /// and the game itself lives in `serverfiles` inside it, so the default is
    /// `<data_dir>/serverfiles`. Pointing this at the mount root instead is the mistake that
    /// quietly installs maps nobody can load, so `arm doctor` checks it.
    pub game_dir: PathBuf,
    /// How long to wait after a restart for the server to answer before rolling back.
    pub apply_verify_secs: u64,
    /// The largest `arm backup` snapshot we are willing to write, in MiB. A folder full of
    /// custom maps is gigabytes, and a backup that fills the disk takes the server with it.
    pub snapshot_max_mb: u64,
    /// How many automatic `arm backup` snapshots to keep before the oldest is deleted. A
    /// snapshot someone gave a `--label` never counts against this.
    pub snapshot_keep: usize,
    /// How long "apply when the server is empty" is willing to wait before giving up and
    /// telling the admin who asked.
    pub apply_when_empty_minutes: u32,
    pub sudo_path: PathBuf,
    /// Where `systemctl` lives. Only worth a key because it differs between distributions.
    pub systemctl_path: PathBuf,
    pub tls: Option<Tls>,
    pub steam_web_api_key: Option<SecretString>,
    pub game_addr: Option<SocketAddr>,
    pub workshop_mode: WorkshopMode,
    pub allow_insecure_http: bool,
    pub notify: Notify,
    /// Non-fatal problems worth telling the operator about.
    pub warnings: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Raw {
    listen: Option<String>,
    data_dir: Option<String>,
    container_unit: Option<String>,
    env_file: Option<String>,
    rcon_password: Option<String>,
    state_dir: Option<String>,
    base_url: Option<String>,
    trusted_proxies: Option<Vec<String>>,
    session_hours: Option<u32>,
    invite_days: Option<u32>,
    upload_limit_mb: Option<u32>,
    game_dir: Option<String>,
    apply_verify_secs: Option<u64>,
    snapshot_max_mb: Option<u64>,
    snapshot_keep: Option<usize>,
    apply_when_empty_minutes: Option<u32>,
    sudo_path: Option<String>,
    systemctl_path: Option<String>,
    steam_web_api_key: Option<String>,
    game_addr: Option<String>,
    workshop_mode: Option<String>,
    allow_insecure_http: Option<bool>,
    tls: Option<TlsRaw>,
    notify: Option<NotifyRaw>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TlsRaw {
    cert: String,
    key: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct NotifyRaw {
    discord_webhook: Option<String>,
    events: Option<Vec<String>>,
}

impl Config {
    /// Read and validate a config file from disk.
    pub fn load(path: &std::path::Path) -> Result<Config> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::config(format!("cannot read {}: {e}", path.display())))?;
        let cfg = Config::parse(&text)?;
        if let Some(tls) = &cfg.tls {
            for p in [&tls.cert, &tls.key] {
                let meta = std::fs::metadata(p).map_err(|e| {
                    Error::config(format!("tls file {} is unreadable: {e}", p.display()))
                })?;
                if mode_other_readable(&meta) {
                    return Err(Error::config(format!(
                        "tls file {} is readable by everyone; chmod 600 it",
                        p.display()
                    )));
                }
            }
        }
        Ok(cfg)
    }

    /// Parse and validate config text. This is the testable core; `load` adds the filesystem.
    pub fn parse(text: &str) -> Result<Config> {
        let raw: Raw =
            toml::from_str(text).map_err(|e| Error::config(format!("invalid config: {e}")))?;
        let mut warnings = Vec::new();

        let listen = parse_addr("listen", raw.listen.as_deref(), DEFAULT_LISTEN)?;
        let base_url = raw
            .base_url
            .as_deref()
            .map(Url::parse)
            .transpose()
            .map_err(|e| Error::config(format!("base_url is not a valid URL: {e}")))?
            .ok_or_else(|| {
                Error::config("base_url is required, e.g. base_url = \"https://arm.example.tld\"")
            })?;
        let allow_insecure_http = raw.allow_insecure_http.unwrap_or(false);
        if base_url.scheme() != "https" {
            if !allow_insecure_http {
                return Err(Error::config(format!(
                    "base_url must start with https:// (got {}) — session cookies are always \
                     marked Secure, so an http:// address would lock everyone out. Set \
                     allow_insecure_http = true if you really mean plain HTTP.",
                    base_url.scheme()
                )));
            }
            warnings.push(format!(
                "base_url is {} with allow_insecure_http set: cookies go out without the \
                 Secure flag, so anyone on the same network can read them",
                base_url.scheme()
            ));
        }
        if base_url.host_str().is_none_or(is_loopback_host) {
            return Err(Error::config(
                "base_url must be the public name your proxy serves, not localhost",
            ));
        }

        let tls = raw.tls.map(|t| Tls {
            cert: PathBuf::from(t.cert),
            key: PathBuf::from(t.key),
        });
        if listen.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) && tls.is_none() && !allow_insecure_http {
            return Err(Error::config(format!(
                "listen is {listen} with no tls block: passwords would cross the network in \
                 clear text. Put Caddy in front and listen on 127.0.0.1, or set \
                 allow_insecure_http = true if you really mean it."
            )));
        }
        if tls.is_none() {
            warnings.push(
                "no TLS configured: this is fine only because a reverse proxy (Caddy) is \
                 expected to terminate HTTPS in front of armourer"
                    .to_string(),
            );
        }

        let trusted_proxies = match raw.trusted_proxies {
            Some(list) => list
                .iter()
                .map(|s| {
                    ipnet::IpNet::from_str(s)
                        .map_err(|e| Error::config(format!("trusted_proxies entry {s:?}: {e}")))
                })
                .collect::<Result<Vec<_>>>()?,
            None => vec![
                ipnet::IpNet::from_str("127.0.0.0/8").expect("valid"),
                ipnet::IpNet::from_str("::1/128").expect("valid"),
            ],
        };

        let workshop_mode = match raw.workshop_mode.as_deref() {
            None => WorkshopMode::default(),
            Some("steamcmd") => WorkshopMode::Steamcmd,
            Some("host-workshop") => WorkshopMode::HostWorkshop,
            Some("upload-only") => WorkshopMode::UploadOnly,
            Some(other) => {
                return Err(Error::config(format!(
                    "workshop_mode must be steamcmd, host-workshop or upload-only (got {other:?})"
                )));
            }
        };

        let unit = raw.container_unit.unwrap_or_else(|| "csgo".into());
        if !valid_unit_name(&unit) {
            return Err(Error::config(format!(
                "container_unit {unit:?} is not a safe systemd unit name"
            )));
        }

        let notify = match raw.notify {
            Some(n) => Notify {
                discord_webhook: n
                    .discord_webhook
                    .filter(|s| !s.trim().is_empty())
                    .map(SecretString::new),
                events: n.events.unwrap_or_default(),
            },
            None => Notify::default(),
        };
        if let Some(url) = notify
            .discord_webhook
            .as_ref()
            .map(|s| Url::parse(s.expose()))
            .transpose()
            .map_err(|e| Error::config(format!("notify.discord_webhook is not a valid URL: {e}")))?
            && (url.scheme() != "https"
                || !url.host_str().is_some_and(|h| h.ends_with("discord.com")))
        {
            return Err(Error::config(
                "notify.discord_webhook must be a https://discord.com/api/webhooks/... URL",
            ));
        }

        let data_dir: PathBuf = raw
            .data_dir
            .unwrap_or_else(|| DEFAULT_DATA_DIR.into())
            .into();
        let game_dir = raw
            .game_dir
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join("serverfiles"));

        Ok(Config {
            listen,
            data_dir,
            container_unit: unit,
            env_file: PathBuf::from(raw.env_file.unwrap_or_else(|| DEFAULT_ENV_FILE.into())),
            rcon_password: raw
                .rcon_password
                .filter(|s| !s.is_empty())
                .map(SecretString::new),
            state_dir: PathBuf::from(raw.state_dir.unwrap_or_else(|| DEFAULT_STATE_DIR.into())),
            base_url,
            trusted_proxies,
            session_hours: raw.session_hours.unwrap_or(24 * 30),
            invite_days: raw.invite_days.unwrap_or(7),
            upload_limit_mb: raw.upload_limit_mb.unwrap_or(100),
            game_dir,
            apply_verify_secs: raw.apply_verify_secs.unwrap_or(45),
            snapshot_max_mb: raw.snapshot_max_mb.unwrap_or(2048),
            snapshot_keep: raw.snapshot_keep.unwrap_or(5),
            apply_when_empty_minutes: raw.apply_when_empty_minutes.unwrap_or(60),
            sudo_path: PathBuf::from(raw.sudo_path.unwrap_or_else(|| "/usr/bin/sudo".into())),
            systemctl_path: PathBuf::from(
                raw.systemctl_path
                    .unwrap_or_else(|| "/usr/bin/systemctl".to_string()),
            ),
            tls,
            steam_web_api_key: raw
                .steam_web_api_key
                .filter(|s| !s.is_empty())
                .map(SecretString::new),
            game_addr: raw
                .game_addr
                .as_deref()
                .map(|s| parse_addr("game_addr", Some(s), DEFAULT_LISTEN))
                .transpose()?,
            workshop_mode,
            allow_insecure_http: raw.allow_insecure_http.unwrap_or(false),
            notify,
            warnings,
        })
    }

    /// The address to query the game server on: explicit config, else `CSGO_PORT` from the
    /// env file, else the usual 27015. Never a hardcoded constant in the query code.
    /// Cookies get the `Secure` flag unless we are deliberately running plain HTTP — a test,
    /// or a LAN with no certificate. Without the flag a cookie could be sent in the clear.
    /// Where armourer's own database lives.
    pub fn db_path(&self) -> std::path::PathBuf {
        self.state_dir.join("armourer.db")
    }

    pub fn cookie_secure(&self) -> bool {
        !self.allow_insecure_http
    }

    /// Should we believe `X-Forwarded-For` on a request that came from `peer`? Only if that
    /// address is a proxy we named in `trusted_proxies`; otherwise the header is whatever a
    /// passing stranger typed.
    pub fn trusts_forwarding(&self, peer: Option<std::net::IpAddr>) -> bool {
        let Some(peer) = peer else {
            return false;
        };
        self.trusted_proxies
            .iter()
            .any(|net| net.addr() == peer || net.contains(&peer))
    }

    pub fn resolve_game_addr(&self) -> SocketAddr {
        if let Some(addr) = self.game_addr {
            return addr;
        }
        let port = env_file_value(&self.env_file, "CSGO_PORT")
            .and_then(|v| v.parse::<u16>().ok())
            .unwrap_or(DEFAULT_GAME_PORT);
        SocketAddr::from((IpAddr::V4(Ipv4Addr::LOCALHOST), port))
    }
}

/// Read `KEY=value` out of a shell-style env file, ignoring comments and blank lines.
pub fn env_file_value(path: &std::path::Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let prefix = format!("{key}=");
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix(&prefix) {
            return Some(unquote(rest.trim()));
        }
    }
    None
}

fn unquote(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        value[1..value.len() - 1].to_string()
    } else {
        value.to_string()
    }
}

fn parse_addr(what: &str, text: Option<&str>, default: &str) -> Result<SocketAddr> {
    let text = text.unwrap_or(default);
    text.parse::<SocketAddr>().map_err(|e| {
        Error::config(format!(
            "{what} = {text:?} is not an address like \
            127.0.0.1:9090: {e}"
        ))
    })
}

/// A systemd unit name we are willing to pass as an argument. It must start with a letter or
/// digit (so it can never look like an option to systemctl), contain no spaces, semicolons or
/// slashes, and be short. The control runner uses the same check.
pub fn valid_unit_name(unit: &str) -> bool {
    let mut chars = unit.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    unit.len() <= 128
        && first.is_ascii_alphanumeric()
        && unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '@' | '-'))
}

fn is_loopback_host(host: &str) -> bool {
    host == "localhost" || host == "127.0.0.1" || host == "::1"
}

#[cfg(unix)]
fn mode_other_readable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o044 != 0
}

#[cfg(not(unix))]
fn mode_other_readable(_meta: &std::fs::Metadata) -> bool {
    false
}
