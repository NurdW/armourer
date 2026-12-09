//! A Source RCON client.
//!
//! Written by hand rather than pulled from a crate because the ready-made ones are aimed at
//! Minecraft and Factorio and get the Source-specific details wrong (auth is a packet *type*,
//! not a `login` command, and a failed login is signalled by echoing back id `-1`). The whole
//! protocol is four integers and two NUL bytes, so it is cheaper to own it than to fight a
//! dependency — and it is easy to test against a fake server.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::error::{Error, Result};
use crate::game::{Player, Status};

const SERVERDATA_RESPONSE_VALUE: i32 = 0;
const SERVERDATA_EXECCOMMAND: i32 = 2;
const SERVERDATA_AUTH: i32 = 3;
const SERVERDATA_AUTH_RESPONSE: i32 = 2;

/// How long to wait for a single packet. `status` answers instantly; a map change does not.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq, Eq)]
pub struct Packet {
    pub id: i32,
    pub kind: i32,
    pub body: String,
}

/// `[len][id][type][body][\0][\0]`, little-endian, where `len` covers everything after it.
pub fn encode(id: i32, kind: i32, body: &str) -> Vec<u8> {
    let len = (body.len() + 4 + 4 + 2) as i32;
    let mut out = Vec::with_capacity(len as usize + 4);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(body.as_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

/// Parse one packet from a buffer that starts at its length field.
pub fn decode(bytes: &[u8]) -> Option<Packet> {
    if bytes.len() < 10 {
        return None;
    }
    let len = i32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
    if len < 6 || bytes.len() < len + 4 {
        return None;
    }
    let id = i32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let kind = i32::from_le_bytes(bytes[8..12].try_into().ok()?);
    let body = &bytes[12..4 + len - 2];
    Some(Packet {
        id,
        kind,
        body: String::from_utf8_lossy(body).to_string(),
    })
}

#[derive(Debug)]
pub struct Rcon {
    stream: TcpStream,
    next_id: i32,
    timeout: Duration,
}

impl Rcon {
    /// Connect and log in. A wrong password is reported as such, not as a timeout.
    pub async fn connect(addr: SocketAddr, password: &str, timeout: Duration) -> Result<Rcon> {
        let mut rcon = Rcon {
            stream: tokio::time::timeout(timeout, TcpStream::connect(addr))
                .await
                .map_err(|_| Error::game(format!("timed out connecting to rcon on {addr}")))?
                .map_err(|e| Error::game(format!("cannot reach rcon on {addr}: {e}")))?,
            next_id: 1,
            timeout,
        };

        let id = rcon.next_id;
        rcon.next_id += 1;
        rcon.write(SERVERDATA_AUTH, id, password).await?;

        // Some servers answer auth with an empty RESPONSE_VALUE before the AUTH_RESPONSE,
        // so keep reading until we see the one that matters.
        for _ in 0..4 {
            let packet = rcon.read().await?;
            if packet.kind == SERVERDATA_AUTH_RESPONSE {
                if packet.id == -1 {
                    return Err(Error::game(
                        "rcon authentication failed — wrong password in armourer.toml? \
                         (re-run install.sh --resync after rotating it)",
                    ));
                }
                return Ok(rcon);
            }
        }
        Err(Error::game("rcon server never answered the login"))
    }

    /// Send one console command and return its output.
    pub async fn command(&mut self, cmd: &str) -> Result<String> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.write(SERVERDATA_EXECCOMMAND, id, cmd).await?;
        // A Source server often sends an empty RESPONSE_VALUE first and the real output a
        // moment later, both with the same id. Returning the first one is how you end up
        // telling an admin the server has no players because you read the wrong packet, so
        // wait a short grace period after an empty answer before believing it.
        let mut empty_seen = false;
        loop {
            let packet = match if empty_seen {
                tokio::time::timeout(Duration::from_millis(400), self.read()).await
            } else {
                tokio::time::timeout(self.timeout, self.read()).await
            } {
                Ok(result) => result?,
                Err(_) => {
                    if empty_seen {
                        return Ok(String::new());
                    }
                    return Err(Error::game("rcon: no reply in time"));
                }
            };
            if packet.kind != SERVERDATA_RESPONSE_VALUE || packet.id != id {
                continue;
            }
            if packet.body.is_empty() {
                if empty_seen {
                    return Ok(packet.body);
                }
                empty_seen = true;
                continue;
            }
            return Ok(packet.body);
        }
    }

    async fn write(&mut self, kind: i32, id: i32, body: &str) -> Result<()> {
        let bytes = encode(id, kind, body);
        tokio::time::timeout(self.timeout, self.stream.write_all(&bytes))
            .await
            .map_err(|_| Error::game("rcon: server stopped reading"))?
            .map_err(|e| Error::game(format!("rcon write failed: {e}")))
    }

    async fn read(&mut self) -> Result<Packet> {
        let mut header = [0u8; 4];
        tokio::time::timeout(self.timeout, self.stream.read_exact(&mut header))
            .await
            .map_err(|_| Error::game("rcon: no reply in time"))?
            .map_err(|e| Error::game(format!("rcon read failed: {e}")))?;
        let len = i32::from_le_bytes(header) as usize;
        if !(6..=4096 * 1024).contains(&len) {
            return Err(Error::game(format!("rcon: nonsense packet length {len}")));
        }
        let mut rest = vec![0u8; len];
        tokio::time::timeout(self.timeout, self.stream.read_exact(&mut rest))
            .await
            .map_err(|_| Error::game("rcon: reply cut off mid-packet"))?
            .map_err(|e| Error::game(format!("rcon read failed: {e}")))?;

        let mut buf = header.to_vec();
        buf.extend_from_slice(&rest);
        decode(&buf).ok_or_else(|| Error::game("rcon: could not parse reply"))
    }
}

/// One-shot helper: connect, run one command, disconnect.
/// One number out of a cvar reply, e.g. `"128.000000" = "128.000000"`.
fn first_number(text: &str) -> Option<u32> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let digits: String = text[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// Parse what a Source server's `status` command prints.
///
/// This is the fallback when A2S is silent — which happens for real: a container whose Steam
/// initialisation failed still answers rcon, and a dashboard that says "down" to a server
/// full of players is worse than one that says "up, and here is how I know".
pub fn parse_status(text: &str) -> Option<Status> {
    /// `map : de_mirage` and `hostname: "local test 128"` are both this shape.
    fn field(text: &str, key: &str) -> Option<String> {
        text.lines().find_map(|line| {
            let rest = line.trim_start().strip_prefix(key)?;
            let rest = rest.trim_start();
            let value = rest.strip_prefix(':')?.trim();
            Some(value.trim_matches('"').to_string())
        })
    }

    /// `players : 0 humans, 0 bots (10/0 max)` — the first number in the brackets is the
    /// number of slots. Older servers print `maxplayers : 16` instead.
    fn max_slots(text: &str) -> Option<u8> {
        if let Some(value) = field(text, "maxplayers").and_then(|value| value.parse::<u8>().ok()) {
            return Some(value);
        }
        let players = field(text, "players")?;
        // The line can carry more than one bracket group, e.g. `(10/0 max) (hibernating)`,
        // so take the first group that starts with a digit.
        for (index, _) in players.match_indices('(') {
            let inside = &players[index + 1..];
            let head = inside.split(['/', ' ', ')']).next().unwrap_or_default();
            if let Ok(slots) = head.parse::<u8>() {
                return Some(slots);
            }
        }
        None
    }
    let hostname = field(text, "hostname")?;
    let map = field(text, "map").unwrap_or_default();
    let max_players = max_slots(text).unwrap_or(0);

    let mut players = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        // A player row is `# "Name" STEAM_1:0:1 0:12:34 ...`; the header row has no quotes.
        if !line.starts_with('#') || !line.contains('"') {
            continue;
        }
        let mut parts = line.split('"');
        let name = parts.nth(1)?.to_string();
        let rest = parts.next().unwrap_or_default().trim();
        let mut columns = rest.split_whitespace();
        let steamid = columns.next().map(|value| value.to_string());
        let seconds_on_server = columns.next().map(parse_clock).unwrap_or(0);
        players.push(Player {
            name,
            score: 0,
            seconds_on_server,
            steamid,
        });
    }

    Some(Status {
        up: true,
        hostname,
        map,
        players,
        max_players,
        tickrate: None,
        checked_at: crate::db::ids::now(),
        problem: None,
        degraded: None,
    })
}

/// `1:02:03` or `02:03` into seconds. A source of truth for "how long has this person been on".
fn parse_clock(text: &str) -> u32 {
    let parts: Vec<u32> = text
        .split(':')
        .filter_map(|part| part.parse::<u32>().ok())
        .collect();
    match parts.as_slice() {
        [seconds] => *seconds,
        [minutes, seconds] => minutes * 60 + seconds,
        [hours, minutes, seconds] => hours * 3600 + minutes * 60 + seconds,
        _ => 0,
    }
}

/// Ask a running server about itself over rcon instead of A2S.
pub async fn server_status(addr: SocketAddr, password: &str) -> Result<Status> {
    let mut rcon = Rcon::connect(addr, password, std::time::Duration::from_secs(5)).await?;
    let text = rcon.command("status").await?;
    let mut status = parse_status(&text)
        .ok_or_else(|| Error::game("the server answered, but not with anything like a status"))?;
    if let Ok(reply) = rcon.command("sv_tickrate").await {
        status.tickrate = first_number(&reply).filter(|value| *value > 0);
    }
    Ok(status)
}

pub async fn run(addr: SocketAddr, password: &str, cmd: &str) -> Result<String> {
    let mut rcon = Rcon::connect(addr, password, DEFAULT_TIMEOUT).await?;
    rcon.command(cmd).await
}
