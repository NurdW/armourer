//! What maps are actually sitting in the game folder right now.
//!
//! The board is full of "can we have de_ancient?" and the honest answer is often "it is
//! already there, someone just never put it in the rotation" — so the program should know.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// One `.bsp` found under `<game_dir>/csgo/maps`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Map {
    /// The name you type into `changelevel`: the file stem, no folder, no extension.
    pub name: String,
    pub path: PathBuf,
    pub size_bytes: u64,
}

/// Where maps live under a game root. The `csgo/` prefix is the game folder inside the
/// server install, not a mistake.
pub fn maps_dir(game_dir: &Path) -> PathBuf {
    game_dir.join("csgo").join("maps")
}

/// Every map file in the game folder, sorted by name.
///
/// A missing folder is not an error: a fresh install has no maps of its own yet, and the
/// answer to "is de_nuke installed?" is still "no".
pub fn installed(game_dir: &Path) -> Result<Vec<Map>> {
    let dir = maps_dir(game_dir);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(Error::Io(err).context(format!("could not read {}", dir.display())));
        }
    };
    let mut maps = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("bsp") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let size_bytes = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
        maps.push(Map {
            name: name.to_string(),
            path,
            size_bytes,
        });
    }
    maps.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(maps)
}

/// Is a map already on the server?
pub fn is_installed(game_dir: &Path, name: &str) -> bool {
    maps_dir(game_dir).join(format!("{name}.bsp")).is_file()
}

/// The prefixes Source map names start with. Anything else is a guess, and a wrong "already
/// installed" on someone's request is worse than no answer.
const MAP_PREFIXES: [&str; 16] = [
    "de", "cs", "ar", "dm", "awp", "bhop", "kz", "surf", "jm", "ty", "zb", "gg", "es", "tr", "rc",
    "gd",
];

/// The name a map request is really about, when we can tell.
///
/// `de_ancient remake` is about `de_ancient`. `a nicer version of dust` is about nothing we
/// can name, and saying so is the honest answer.
pub fn map_name_in(text: &str) -> Option<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .find(|word| {
            let Some((prefix, rest)) = word.split_once('_') else {
                return false;
            };
            MAP_PREFIXES.contains(&prefix)
                && !rest.is_empty()
                && rest
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
        .map(str::to_string)
}
