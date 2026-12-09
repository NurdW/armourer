//! Starting, stopping and asking about the game container.
//!
//! This is the only place in the program that runs a privileged command, and it is deliberately
//! tiny: five verbs, one unit, argument lists (never a shell string), and a sudoers rule that
//! allows nothing else. If a value came from a web request it never reaches this file.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::config::Config;
use crate::error::{Error, Result};

/// The only things armourer may ask systemd to do, and only to its own unit.
pub const ALLOWED: [&str; 5] = ["start", "stop", "restart", "is-active", "show"];

const SUDOERS_HINT: &str = "expected `sudo -n systemctl <verb> <unit>` to work without a \
                            password — check /etc/sudoers.d/armourer and re-run install.sh";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnitState {
    Active,
    Activating,
    Deactivating,
    Inactive,
    Failed,
    Unknown(String),
}

impl UnitState {
    pub fn is_up(&self) -> bool {
        matches!(self, UnitState::Active)
    }
    pub fn label(&self) -> String {
        match self {
            UnitState::Active => "running".into(),
            UnitState::Activating => "starting".into(),
            UnitState::Deactivating => "stopping".into(),
            UnitState::Inactive => "stopped".into(),
            UnitState::Failed => "failed".into(),
            UnitState::Unknown(other) => format!("unknown ({other})"),
        }
    }
}

#[derive(Clone)]
pub struct Control {
    unit: String,
    sudo: PathBuf,
    systemctl: PathBuf,
}

impl Control {
    pub fn from_config(config: &Config) -> Result<Control> {
        Control::new(
            &config.container_unit,
            &config.sudo_path,
            Path::new("/usr/bin/systemctl"),
        )
    }

    pub fn new(unit: &str, sudo: &Path, systemctl: &Path) -> Result<Control> {
        if !crate::config::valid_unit_name(unit) {
            return Err(Error::permission(format!(
                "{unit:?} is not a safe systemd unit name; refusing to run anything"
            )));
        }
        Ok(Control {
            unit: unit.to_string(),
            sudo: sudo.to_path_buf(),
            systemctl: systemctl.to_path_buf(),
        })
    }

    /// Point at a directory holding fake `sudo` and `systemctl` scripts, for tests.
    pub fn for_test(unit: &str, bin_dir: &Path) -> Result<Control> {
        Control::new(unit, &bin_dir.join("sudo"), &bin_dir.join("systemctl"))
    }

    pub fn unit(&self) -> &str {
        &self.unit
    }

    pub fn start(&self) -> Result<()> {
        self.run_verb("start", &[]).map(|_| ())
    }
    pub fn stop(&self) -> Result<()> {
        self.run_verb("stop", &[]).map(|_| ())
    }
    pub fn restart(&self) -> Result<()> {
        self.run_verb("restart", &[]).map(|_| ())
    }

    pub fn is_active(&self) -> Result<UnitState> {
        let out = self.run_verb("is-active", &[])?;
        Ok(match out.trim() {
            "active" => UnitState::Active,
            "activating" => UnitState::Activating,
            "deactivating" => UnitState::Deactivating,
            "inactive" => UnitState::Inactive,
            "failed" => UnitState::Failed,
            other => UnitState::Unknown(other.to_string()),
        })
    }

    /// The container's main process, used for CPU and memory numbers.
    pub fn main_pid(&self) -> Result<Option<u32>> {
        let out = self.run_verb("show", &["-p", "MainPID", "--value"])?;
        Ok(out.trim().parse::<u32>().ok().filter(|pid| *pid != 0))
    }

    /// When the unit last started, as systemd reports it.
    pub fn started_at(&self) -> Result<Option<String>> {
        let out = self.run_verb("show", &["-p", "ExecMainStartTimestamp", "--value"])?;
        let text = out.trim().to_string();
        Ok(if text.is_empty() || text == "n/a" {
            None
        } else {
            Some(text)
        })
    }

    fn run_verb(&self, verb: &str, extra: &[&str]) -> Result<String> {
        assert!(
            ALLOWED.contains(&verb),
            "programming error: {verb} is not an allowed systemctl verb"
        );
        let mut args = vec![
            "-n".to_string(),
            self.systemctl.to_string_lossy().to_string(),
            verb.to_string(),
            self.unit.clone(),
        ];
        args.extend(extra.iter().map(|s| s.to_string()));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();

        let output = Command::new(&self.sudo).args(&args).output().map_err(|e| {
            Error::permission(format!(
                "cannot run {} ({}): {e}. {SUDOERS_HINT}",
                self.sudo.display(),
                args.join(" ")
            ))
        })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            // sudo refuses with a specific message; anything else is systemd complaining.
            if stderr.contains("password")
                || stderr.contains("not allowed")
                || stderr.contains("sudo:")
            {
                return Err(Error::permission(format!(
                    "sudo refused `sudo -n systemctl {} {}`: {stderr}. {SUDOERS_HINT}",
                    verb, self.unit
                )));
            }
            return Err(Error::game(format!(
                "systemctl {} {} failed: {}",
                verb,
                self.unit,
                if stderr.is_empty() {
                    format!("exit {}", output.status)
                } else {
                    stderr
                }
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }
}
