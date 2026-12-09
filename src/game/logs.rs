//! Reading the game server's own log.
//!
//! `journalctl` is asked for the unit's lines — no shell, no globbing, and the unit name is
//! checked first for the same reason it is checked before `systemctl`.

use crate::config::valid_unit_name;
use crate::error::{Error, Result};

/// The last `lines` lines, oldest first.
pub fn recent(unit: &str, lines: u32) -> Result<Vec<String>> {
    if !valid_unit_name(unit) {
        return Err(Error::invalid(format!("{unit:?} is not a unit name")));
    }
    let count = lines.to_string();
    let output = std::process::Command::new("journalctl")
        .args(["-u", unit, "-n", &count, "--no-pager", "-o", "cat"])
        .output()
        .map_err(|e| {
            Error::Io(e).context("could not run journalctl — is systemd-journal installed?")
        })?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(Error::Permission(if why.is_empty() {
            "journalctl refused to show the log".to_string()
        } else {
            // Usually "access denied": the armourer user needs adding to the
            // systemd-journal group, or a sudoers rule for journalctl.
            format!("journalctl refused: {why}")
        }));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_string)
        .collect())
}

/// A `journalctl -f` process, for the live tail. Caller reads stdout and must reap it.
pub fn follow(unit: &str) -> Result<tokio::process::Child> {
    if !valid_unit_name(unit) {
        return Err(Error::invalid(format!("{unit:?} is not a unit name")));
    }
    tokio::process::Command::new("journalctl")
        .args(["-u", unit, "-f", "-n", "200", "-o", "cat"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| Error::Io(e).context("could not start journalctl to follow the log"))
}
