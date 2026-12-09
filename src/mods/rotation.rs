//! The map rotation.
//!
//! The container writes `csgo/cfg/maplist.cfg` from its own settings on every start, so
//! editing that file is a button that quietly does nothing. What gets edited here is
//! `<mount>/config/maprotation.cfg`, which the container (since the `host-managed-rotation`
//! change) prefers over its env var. That is also why this page says "takes effect on the
//! next restart" instead of pretending to be live.
//!
//! The parsing rules match the container's, deliberately: `//` comments, `map de_nuke` or a
//! bare `de_nuke`, one per line.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::mods::inventory::host_config_dir;

/// Where the host's own rotation lives.
pub fn path(game_dir: &Path) -> PathBuf {
    host_config_dir(game_dir).join("maprotation.cfg")
}

/// Where the running server keeps its rotation, which is what we show when there is no host
/// file yet — better than an empty box.
pub fn live_path(game_dir: &Path) -> PathBuf {
    game_dir.join("csgo/cfg/maplist.cfg")
}

/// Where a rotation came from, because "editing this does what" depends on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `<mount>/config/maprotation.cfg` — the one that wins, and the one this page writes.
    HostFile,
    /// `csgo/cfg/maplist.cfg` — what the server is using now, regenerated at every start.
    LiveFile,
    /// Neither exists, so the container's own settings decide.
    ServerDefaults,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::HostFile => "the host file (this is what the server will use)",
            Source::LiveFile => "the live file (the container rewrites this at every start)",
            Source::ServerDefaults => "nothing yet (the container's own settings decide)",
        }
    }
}

/// A rotation and where it came from.
#[derive(Debug, Clone)]
pub struct Rotation {
    pub maps: Vec<String>,
    pub source: Source,
}

/// Read the rotation, preferring the host file.
pub fn read(game_dir: &Path) -> Rotation {
    let host = path(game_dir);
    if let Ok(text) = fs::read_to_string(&host) {
        return Rotation {
            maps: parse(&text),
            source: Source::HostFile,
        };
    }
    let live = live_path(game_dir);
    if let Ok(text) = fs::read_to_string(&live) {
        return Rotation {
            maps: parse(&text),
            source: Source::LiveFile,
        };
    }
    Rotation {
        maps: Vec::new(),
        source: Source::ServerDefaults,
    }
}

/// Pull map names out of rotation text. Anything that is not a usable map name is ignored
/// here and skipped with a warning by the container, so the two agree.
pub fn parse(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.split("//").next().unwrap_or("");
        let mut parts = line.split_whitespace();
        let first = match parts.next() {
            Some(word) => word,
            None => continue,
        };
        let name = if first.eq_ignore_ascii_case("map") {
            match parts.next() {
                Some(name) => name,
                None => continue,
            }
        } else {
            first
        };
        if is_map_name(name) && !out.iter().any(|have| have == name) {
            out.push(name.to_string());
        }
    }
    out
}

/// A map name is a bare word: letters, digits, underscores. Anything else could be a
/// semicolon-and-a-second-command, and this is a file the server executes.
pub fn is_map_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Check what someone typed and return the clean list.
pub fn validate(text: &str) -> std::result::Result<Vec<String>, String> {
    let mut maps = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let bare = line.split("//").next().unwrap_or("").trim().to_string();
        if bare.is_empty() {
            continue;
        }
        let mut parts = bare.split_whitespace();
        let first = parts.next().unwrap_or("");
        let name = if first.eq_ignore_ascii_case("map") {
            parts.next().unwrap_or("")
        } else {
            first
        };
        if name.is_empty() {
            return Err(format!(
                "line {}: a `map` with no name after it",
                number + 1
            ));
        }
        if !is_map_name(name) {
            return Err(format!(
                "line {}: `{name}` is not a map name — letters, numbers and underscores only",
                number + 1
            ));
        }
        if maps.iter().any(|have| have == name) {
            return Err(format!("line {}: {name} is in the list twice", number + 1));
        }
        maps.push(name.to_string());
    }
    if maps.is_empty() {
        return Err(
            "a rotation with no maps in it would leave the server with nothing to play — put at \
             least one map on a line"
                .to_string(),
        );
    }
    Ok(maps)
}

/// Render the file. Comments are kept out because this file is generated from the form.
pub fn render(maps: &[String]) -> String {
    let mut out = String::from(
        "// Map rotation, written by armourer.\n\
         // One map per line: `map de_nuke`, or the name on its own.\n\
         // The container uses this file instead of its own settings when it is here.\n",
    );
    for map in maps {
        out.push_str("map ");
        out.push_str(map);
        out.push('\n');
    }
    out
}

/// Write the rotation. The folder is created if it is not there — that folder is the mount's
/// config directory, which is where the other host files already live.
pub fn write(game_dir: &Path, maps: &[String]) -> Result<PathBuf> {
    let file = path(game_dir);
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).map_err(|source| {
            Error::Io(source).context(format!("creating {}", parent.display()))
        })?;
    }
    fs::write(&file, render(maps))
        .map_err(|source| Error::Io(source).context(format!("writing {}", file.display())))?;
    Ok(file)
}
