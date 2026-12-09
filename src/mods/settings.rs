//! The handful of server settings that are safe to change from a web page.
//!
//! These are not "all the cvars". They are the five that a friend with a keyboard can be
//! trusted with, each with its own validation, written into the one file the container is
//! designed to append (`config/server.custom.cfg`). Everything else stays in the env file,
//! where someone has to think about it before editing.
//!
//! The rule for anything added to this list: it must be a value, not a command. A cvar that
//! takes a path, a URL or a quoted string with spaces in it is a footgun waiting for a
//! determined fourteen-year-old.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::mods::inventory::host_config_dir;

/// The five settings the page may change, in the order they are shown.
pub const KEYS: [Setting; 5] = [
    Setting {
        key: "hostname",
        cvar: "hostname",
        label: "Server name",
        hint: "What the server is called in the browser list.",
        kind: Kind::Text(64),
    },
    Setting {
        key: "max_players",
        cvar: "maxplayers",
        label: "Player slots",
        hint: "Changing this restarts the server.",
        kind: Kind::Number { min: 1, max: 32 },
    },
    Setting {
        key: "map_group",
        cvar: "map_group",
        label: "Map group",
        hint: "For example de_mirage. Leave blank to use the rotation.",
        kind: Kind::Word(32),
    },
    Setting {
        key: "game_type",
        cvar: "game_type",
        label: "Game type",
        hint: "0 classic competitive, 1 arms race, 2 wingman.",
        kind: Kind::Number { min: 0, max: 2 },
    },
    Setting {
        key: "game_mode",
        cvar: "game_mode",
        label: "Game mode",
        hint: "Depends on the game type; 0 is the usual one.",
        kind: Kind::Number { min: 0, max: 7 },
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setting {
    /// The name in the form and in armourer's own vocabulary.
    pub key: &'static str,
    /// The cvar it writes.
    pub cvar: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Free text up to N characters, no quotes or semicolons.
    Text(usize),
    /// A bare word up to N characters: letters, digits, `_`, `-`, space.
    Word(usize),
    Number {
        min: i64,
        max: i64,
    },
}

/// The settings page's view of the server: what is set, and what is only a default.
pub type Values = BTreeMap<&'static str, String>;

/// Where the file goes.
pub fn path(game_dir: &Path) -> PathBuf {
    host_config_dir(game_dir).join("server.custom.cfg")
}

/// Read back what armourer wrote last time. Anything not in the whitelist is left alone when
/// the file is rewritten, so a hand-written cvar in the same file is not silently lost.
pub fn read(game_dir: &Path) -> Result<(Values, Vec<String>)> {
    let path = path(game_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok((Values::new(), Vec::new()));
        }
        Err(err) => {
            return Err(Error::Io(err).context(format!("could not read {}", path.display())));
        }
    };
    let mut values = Values::new();
    let mut other = Vec::new();
    for line in text.lines() {
        let line = line.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((name, rest)) = line.split_once(char::is_whitespace) else {
            other.push(line.to_string());
            continue;
        };
        let value = rest.trim().trim_matches('"').to_string();
        match KEYS.iter().find(|setting| setting.cvar == name) {
            Some(setting) => {
                values.insert(setting.key, value);
            }
            None => other.push(line.to_string()),
        }
    }
    Ok((values, other))
}

/// Check one value against its setting. Returns the cleaned value.
pub fn validate(setting: Setting, raw: &str) -> Result<String> {
    let value = raw.trim();
    match setting.kind {
        Kind::Text(max) | Kind::Word(max) => {
            if value.chars().count() > max {
                return Err(Error::invalid(format!(
                    "{} is at most {max} characters",
                    setting.label
                )));
            }
            // A quote or a semicolon here would let a value end the line and start a new
            // command, which is exactly how a settings page becomes a console.
            if value.contains(['"', ';', '\n', '\r']) {
                return Err(Error::invalid(format!(
                    "{} cannot contain a quote, a semicolon or a new line",
                    setting.label
                )));
            }
            if setting.kind == Kind::Word(32)
                && !value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' '))
            {
                return Err(Error::invalid(format!(
                    "{} may only use letters, numbers, spaces, - and _",
                    setting.label
                )));
            }
            Ok(value.to_string())
        }
        Kind::Number { min, max } => {
            let number: i64 = value
                .parse()
                .map_err(|_| Error::invalid(format!("{} must be a whole number", setting.label)))?;
            if !(min..=max).contains(&number) {
                return Err(Error::invalid(format!(
                    "{} must be between {min} and {max}",
                    setting.label
                )));
            }
            Ok(number.to_string())
        }
    }
}

/// Write the file. Values not in the whitelist that were already there are kept verbatim.
pub fn write(game_dir: &Path, values: &Values) -> Result<PathBuf> {
    let path = path(game_dir);
    let (_, other) = read(game_dir)?;
    let mut out = String::from(
        "// Written by armourer's settings page, plus anything you added by hand.\n\
         // The container copies this file in and execs it last, so these win over server.cfg.\n",
    );
    for setting in KEYS {
        if let Some(value) = values.get(setting.key) {
            let value = validate(setting, value)?;
            if value.is_empty() {
                continue;
            }
            match setting.kind {
                Kind::Number { .. } => {
                    out.push_str(&format!("{} {}\n", setting.cvar, value));
                }
                _ => out.push_str(&format!("{} \"{}\"\n", setting.cvar, value)),
            }
        }
    }
    for line in other {
        out.push_str(&line);
        out.push('\n');
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Error::Io(e).context(format!("could not create {}", parent.display())))?;
    }
    std::fs::write(&path, out)
        .map_err(|e| Error::Io(e).context(format!("could not write {}", path.display())))?;
    Ok(path)
}
