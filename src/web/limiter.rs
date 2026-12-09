//! Slowing down password guessing.
//!
//! The box is on the open internet and the usernames are friends' names, so a bot will
//! eventually guess one. Five wrong tries per address per quarter of an hour is generous for
//! a person who fumbles their password and useless for a script.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const MAX_ATTEMPTS: u32 = 5;
pub const WINDOW: Duration = Duration::from_secs(15 * 60);

#[derive(Default)]
pub struct LoginAttempts {
    tries: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl LoginAttempts {
    /// `None` when the address may try, `Some(message)` when it may not.
    pub fn check(&self, ip: IpAddr) -> Option<String> {
        let tries = self.tries.lock().expect("limiter lock poisoned");
        let now = Instant::now();
        match tries.get(&ip) {
            Some((count, first))
                if now.duration_since(*first) < WINDOW && *count >= MAX_ATTEMPTS =>
            {
                let left = WINDOW - now.duration_since(*first);
                Some(format!(
                    "Too many failed attempts. Try again in {} minutes.",
                    left.as_secs().div_ceil(60).max(1)
                ))
            }
            _ => None,
        }
    }

    pub fn failure(&self, ip: IpAddr) {
        let mut tries = self.tries.lock().expect("limiter lock poisoned");
        let now = Instant::now();
        match tries.get_mut(&ip) {
            Some((count, first)) if now.duration_since(*first) < WINDOW => *count += 1,
            _ => {
                tries.insert(ip, (1, now));
            }
        }
    }

    pub fn success(&self, ip: IpAddr) {
        self.tries
            .lock()
            .expect("limiter lock poisoned")
            .remove(&ip);
    }

    /// Forget old entries so the table cannot grow forever on a busy box.
    pub fn sweep(&self) {
        let now = Instant::now();
        self.tries
            .lock()
            .expect("limiter lock poisoned")
            .retain(|_, (_, first)| now.duration_since(*first) < WINDOW);
    }
}
