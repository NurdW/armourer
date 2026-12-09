//! Server status via the A2S protocol — the same query a server browser sends.
//!
//! This is read-only and needs no password, which is why the dashboard can poll it every few
//! seconds without touching the game server in any way that matters.

use std::net::SocketAddr;
use std::time::Duration;

use crate::error::{Error, Result};
use crate::game::{Player, Status};

/// One A2S round trip. Source servers answer in milliseconds; two seconds means a genuinely
/// unreachable server is reported as down quickly.
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
/// Retries before declaring the server down. A single dropped UDP packet is normal on the
/// internet and should not make the dashboard lie.
pub const ATTEMPTS: usize = 3;

/// Blocking query. The `a2s` crate is synchronous, so callers on the async side use
/// [`query_async`].
pub fn query(addr: SocketAddr) -> Result<Status> {
    let mut client = a2s::A2SClient::new().map_err(|e| Error::game(format!("a2s: {e}")))?;
    client
        .set_timeout(QUERY_TIMEOUT)
        .map_err(|e| Error::game(format!("a2s timeout: {e}")))?;

    let info = client
        .info(addr)
        .map_err(|e| Error::game(format!("no answer from {addr}: {e}")))?;

    // Players and rules are nice-to-have: if either fails we still have a live server, and
    // showing "up, map unknown" beats showing "down".
    let players = client.players(addr).unwrap_or_default();
    let rules = client.rules(addr).unwrap_or_default();

    Ok(Status {
        up: true,
        hostname: info.name.clone(),
        map: info.map.clone(),
        players: players
            .iter()
            .map(|p| Player {
                name: p.name.clone(),
                score: p.score,
                seconds_on_server: (p.duration.max(0.0)) as u32,
                steamid: None,
            })
            .collect(),
        max_players: info.max_players,
        tickrate: tickrate_from_rules(&rules),
        checked_at: crate::db::ids::now(),
        problem: None,
        degraded: None,
    })
}

/// Async wrapper: runs the blocking query off the runtime and gives up after
/// `QUERY_TIMEOUT * ATTEMPTS`.
pub async fn query_async(addr: SocketAddr) -> Result<Status> {
    let budget = QUERY_TIMEOUT * (ATTEMPTS as u32 + 1);
    let work = tokio::task::spawn_blocking(move || {
        let mut last = None;
        for _ in 0..ATTEMPTS {
            match query(addr) {
                Ok(status) => return Ok(status),
                Err(err) => last = Some(err),
            }
        }
        Err(last.unwrap_or_else(|| Error::game("no answer")))
    });

    match tokio::time::timeout(budget, work).await {
        Ok(joined) => joined.map_err(|e| Error::game(format!("query task died: {e}")))?,
        Err(_) => Err(Error::game(format!(
            "no answer from {addr} after {budget:?}"
        ))),
    }
}

/// CS:GO reports its tickrate in the A2S rules; if it is missing we fall back to
/// `tick_interval` over rcon elsewhere.
fn tickrate_from_rules(rules: &[a2s::rules::Rule]) -> Option<u32> {
    rules
        .iter()
        .find(|r| r.name.eq_ignore_ascii_case("tickrate"))
        .and_then(|r| tickrate_from_value(&r.value))
}

/// Turn a `tickrate` rule value or a `tick_interval` into whole ticks per second.
/// 128 tick is `tick_interval 0.0078125`, so the answer is `round(1 / interval)`.
pub fn tickrate_from_value(value: &str) -> Option<u32> {
    let value = value.trim();
    if let Ok(whole) = value.parse::<u32>() {
        return (whole > 0).then_some(whole);
    }
    let interval: f64 = value.parse().ok()?;
    if interval <= 0.0 {
        return None;
    }
    let ticks = (1.0 / interval).round();
    if ticks > 0.0 && ticks < 1000.0 {
        Some(ticks as u32)
    } else {
        None
    }
}
