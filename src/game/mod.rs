//! Everything that talks to the game server or the machine it runs on.

pub mod a2s;
pub mod control;
pub mod logs;
pub mod poller;
pub mod proc;
pub mod rcon;

/// One player as reported by the server.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Player {
    pub name: String,
    pub score: i32,
    pub seconds_on_server: u32,
    pub steamid: Option<String>,
}

/// A snapshot of "how is the server right now", cached and refreshed by the poller.
#[derive(Debug, Clone)]
pub struct Status {
    pub up: bool,
    pub hostname: String,
    pub map: String,
    pub players: Vec<Player>,
    pub max_players: u8,
    pub tickrate: Option<u32>,
    pub checked_at: String,
    /// Why the server looks down, for the dashboard. Never a secret.
    pub problem: Option<String>,
    /// The server is up, but we could only learn this the hard way — for example A2S is
    /// silent and we had to ask over rcon. Worth telling an admin, because it means the
    /// status page is one broken thing away from lying.
    pub degraded: Option<String>,
}

impl Status {
    pub fn unknown() -> Status {
        Status {
            up: false,
            hostname: String::new(),
            map: String::new(),
            players: Vec::new(),
            max_players: 0,
            tickrate: None,
            checked_at: crate::db::ids::now(),
            problem: Some("not checked yet".into()),
            degraded: None,
        }
    }

    pub fn down(problem: impl Into<String>) -> Status {
        Status {
            problem: Some(problem.into()),
            ..Status::unknown()
        }
    }

    /// Mark this reading as second-hand, with the reason.
    pub fn degraded(mut self, note: impl Into<String>) -> Status {
        self.degraded = Some(note.into());
        self
    }

    pub fn player_count(&self) -> usize {
        self.players.len()
    }

    /// What the dashboard shows as a headline.
    pub fn headline(&self) -> String {
        if self.up {
            format!(
                "{} · {} · {}/{} players",
                self.hostname,
                self.map,
                self.players.len(),
                self.max_players
            )
        } else {
            format!("down — {}", self.problem.clone().unwrap_or_default())
        }
    }
}
