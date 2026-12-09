//! The background poller: ask the game server how it is doing, every few seconds, and keep
//! the answer in memory so a page refresh never fans out into a dozen network queries.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{RwLock, broadcast};

use crate::config::Config;
use crate::game::Status;
use crate::game::a2s;
use crate::game::control::{Control, UnitState};
use crate::game::proc::{self, HostMetrics};

pub const POLL_SECONDS: u64 = 5;
/// One dropped UDP packet is not an outage. Say "down" only after this many failed polls.
pub const DOWN_AFTER: usize = 3;

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub status: Status,
    pub metrics: HostMetrics,
    pub unit: String,
    pub unit_state: String,
    pub started_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    StatusChanged,
    ServerDown,
    ServerRecovered,
}

/// The cached answer plus a way for the web layer to hear about changes.
#[derive(Clone)]
pub struct StatusCache {
    inner: Arc<RwLock<Snapshot>>,
    tx: broadcast::Sender<Event>,
}

impl StatusCache {
    pub fn new() -> StatusCache {
        let (tx, _) = broadcast::channel(64);
        StatusCache {
            inner: Arc::new(RwLock::new(Snapshot {
                status: Status::unknown(),
                metrics: HostMetrics::default(),
                unit: String::new(),
                unit_state: "unknown".into(),
                started_at: None,
            })),
            tx,
        }
    }

    pub async fn get(&self) -> Snapshot {
        self.inner.read().await.clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.tx.subscribe()
    }

    /// Record a new snapshot and tell subscribers what happened.
    pub async fn store(&self, snapshot: Snapshot, events: Vec<Event>) {
        *self.inner.write().await = snapshot;
        for event in events {
            let _ = self.tx.send(event);
        }
    }
}

impl Default for StatusCache {
    fn default() -> Self {
        Self::new()
    }
}

/// Decides when the server has *really* gone down or come back, so a flaky packet does not
/// spam Discord. Pure, so it can be tested without a network.
#[derive(Debug, Default)]
pub struct Tracker {
    fails: usize,
    announced_down: bool,
    last_up: Option<bool>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Edge {
    pub changed: bool,
    pub went_down: bool,
    pub recovered: bool,
}

impl Tracker {
    pub fn observe(&mut self, up: bool) -> Edge {
        let mut edge = Edge::default();
        if up {
            self.fails = 0;
            if self.announced_down {
                self.announced_down = false;
                edge.recovered = true;
            }
        } else {
            self.fails += 1;
            if self.fails >= DOWN_AFTER && !self.announced_down {
                self.announced_down = true;
                edge.went_down = true;
            }
        }
        edge.changed = self.last_up != Some(up);
        self.last_up = Some(up);
        edge
    }
}

/// Two snapshots worth showing the same page for?
pub fn materially_changed(prev: &Status, next: &Status) -> bool {
    prev.up != next.up
        || prev.hostname != next.hostname
        || prev.map != next.map
        || prev.players.len() != next.players.len()
        || prev.tickrate != next.tickrate
        || prev.problem != next.problem
}

/// One poll. Blocking work (systemctl, /proc) runs off the async runtime.
pub async fn poll_once(config: &Config, control: &Control) -> Snapshot {
    let addr = config.resolve_game_addr();
    let status = match a2s::query_async(addr).await {
        Ok(status) => status,
        Err(err) => Status::down(err.to_string()),
    };

    let unit = control.unit().to_string();
    let control = control.clone();
    let blocking = tokio::task::spawn_blocking(move || {
        let state = control
            .is_active()
            .unwrap_or(UnitState::Unknown("error".into()));
        let pid = control.main_pid().unwrap_or(None);
        let started = control.started_at().unwrap_or(None);
        (state, pid, started)
    })
    .await;

    let (unit_state, pid, started_at) =
        blocking.unwrap_or((UnitState::Unknown("error".into()), None, None));
    let metrics = proc::collect(pid, None);

    Snapshot {
        status,
        metrics,
        unit,
        unit_state: unit_state.label(),
        started_at,
    }
}
/// The loop `arm serve` starts. It never returns unless the process is going away.
pub async fn run(
    cache: StatusCache,
    config: Arc<Config>,
    control: Arc<Control>,
    notify: crate::notify::Notifier,
) {
    let mut tracker = Tracker::default();
    let mut previous: Option<Status> = None;
    let mut cpu_sample: Option<(f64, Instant)> = None;

    loop {
        let addr = config.resolve_game_addr();
        let status = match a2s::query_async(addr).await {
            Ok(status) => status,
            Err(err) => Status::down(err.to_string()),
        };

        let (unit_state, pid, started_at) = {
            let control = Arc::clone(&control);
            tokio::task::spawn_blocking(move || {
                let state = control
                    .is_active()
                    .unwrap_or(UnitState::Unknown("error".into()));
                let pid = control.main_pid().unwrap_or(None);
                let started = control.started_at().unwrap_or(None);
                (state, pid, started)
            })
            .await
            .unwrap_or((UnitState::Unknown("error".into()), None, None))
        };

        let metrics = proc::collect(pid, cpu_sample);
        cpu_sample = pid
            .and_then(proc::read_process_cpu)
            .map(|ticks| (ticks, Instant::now()));

        let edge = tracker.observe(status.up);
        let changed = previous
            .as_ref()
            .is_some_and(|prev| materially_changed(prev, &status));
        previous = Some(status.clone());

        let mut events = Vec::new();
        if edge.went_down {
            events.push(Event::ServerDown);
        }
        if edge.recovered {
            events.push(Event::ServerRecovered);
        }
        if changed {
            events.push(Event::StatusChanged);
        }

        for event in &events {
            match event {
                Event::ServerDown => {
                    notify.send(
                        "server.down",
                        crate::notify::describe_down(
                            status.problem.as_deref().unwrap_or("no reason given"),
                            control.unit(),
                        ),
                    );
                }
                Event::ServerRecovered => {
                    notify.send(
                        "server.recovered",
                        crate::notify::describe_recovered(control.unit()),
                    );
                }
                Event::StatusChanged => {}
            }
        }

        cache
            .store(
                Snapshot {
                    status,
                    metrics,
                    unit: control.unit().to_string(),
                    unit_state: unit_state.label(),
                    started_at,
                },
                events,
            )
            .await;

        tokio::time::sleep(Duration::from_secs(POLL_SECONDS)).await;
    }
}
