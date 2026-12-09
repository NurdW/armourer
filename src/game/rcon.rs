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
        loop {
            let packet = self.read().await?;
            if packet.kind == SERVERDATA_RESPONSE_VALUE && packet.id == id {
                return Ok(packet.body);
            }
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
pub async fn run(addr: SocketAddr, password: &str, cmd: &str) -> Result<String> {
    let mut rcon = Rcon::connect(addr, password, DEFAULT_TIMEOUT).await?;
    rcon.command(cmd).await
}
