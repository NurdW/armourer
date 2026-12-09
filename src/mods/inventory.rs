//! What is actually installed on the server right now: plugins, extensions, maps, and which
//! of those maps the rotation is playing.
//!
//! This is a read of the game folder, not a guess from the database. The database knows what
//! armourer asked for; the folder knows what the server has. When they disagree, the folder is
//! the one that is right.

use std::path::{Path, PathBuf};

use crate::db::Db;
use crate::error::Result;
use crate::mods::maps;

/// The host-provided config folder next to the game folder.
///
/// For a csgo-server container the mount is `<mount>` and the game is `<mount>/serverfiles`,
/// so the folder the entrypoint reads is `<mount>/config`. This is the one place that knows
/// where it is: two guesses about it means one of them writes where nobody looks.
pub fn host_config_dir(game_dir: &Path) -> PathBuf {
    game_dir
        .parent()
        .map(|parent| parent.join("config"))
        .unwrap_or_else(|| game_dir.join("config"))
}

/// A SourceMod plugin or extension file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plugin {
    pub name: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub kind: PluginKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginKind {
    /// A `.smx` under `addons/sourcemod/plugins`.
    Plugin,
    /// A `.so` under `addons/sourcemod/extensions`.
    Extension,
}

impl PluginKind {
    pub fn label(self) -> &'static str {
        match self {
            PluginKind::Plugin => "plugin",
            PluginKind::Extension => "extension",
        }
    }
}

/// A map on disk, with the two things an admin actually wants to know about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapEntry {
    pub name: String,
    pub size_bytes: u64,
    /// Is it in the rotation the server is running? A map that is installed but not in the
    /// rotation is a map nobody will ever see, which is worth saying out loud.
    pub in_rotation: bool,
    /// The request that asked for it, when armourer is the one that put it there.
    pub requested_by: Option<Request>,
}

/// The request a file came from, for the "who asked for this?" column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub id: i64,
    pub title: String,
}

/// Every plugin and extension file in the game folder.
pub fn plugins(game_dir: &Path) -> Vec<Plugin> {
    let mut out = Vec::new();
    for (dir, kind) in [
        ("csgo/addons/sourcemod/plugins", PluginKind::Plugin),
        ("csgo/addons/sourcemod/extensions", PluginKind::Extension),
    ] {
        let full = game_dir.join(dir);
        let Ok(entries) = std::fs::read_dir(&full) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let extension = path.extension().and_then(|ext| ext.to_str());
            let matches = matches!(
                (kind, extension),
                (PluginKind::Plugin, Some("smx")) | (PluginKind::Extension, Some("so"))
            );
            if !matches {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            out.push(Plugin {
                name: name.to_string(),
                size_bytes: entry.metadata().map(|meta| meta.len()).unwrap_or(0),
                path,
                kind,
            });
        }
    }
    out.sort_by(|a, b| (a.kind.label(), &a.name).cmp(&(b.kind.label(), &b.name)));
    out
}

/// The map rotation the server is actually running.
///
/// The container writes this file from its own settings every time it starts, so reading it
/// is the only honest way to answer "is de_nuke in the rotation?". Writing it is a different
/// story: the same start-up would overwrite whatever we put there, which is why this module
/// does not try.
pub fn rotation(game_dir: &Path) -> Vec<String> {
    let path = game_dir.join("csgo").join("cfg").join("maplist.cfg");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    rotation_from_text(&text)
}

/// The map names in a `maplist.cfg`. Public because the parsing has edges worth testing
/// without a filesystem: comments, and words that merely start with `map`.
pub fn rotation_from_text(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let line = line.split("//").next().unwrap_or("").trim();
            let rest = line.strip_prefix("map")?;
            // "map de_nuke" yes; "mapchooser" no — the word after `map` has to be a separate
            // token, not a prefix of a longer one.
            let name = rest.strip_prefix([' ', '\t'])?.trim();
            (!name.is_empty()).then(|| name.to_string())
        })
        .collect()
}

/// The maps on disk, each with rotation membership and the request that asked for it.
pub fn maps_with_context(db: &Db, game_dir: &Path) -> Result<Vec<MapEntry>> {
    let rotation = rotation(game_dir);
    let requested = requested_by_target(db)?;
    Ok(maps::installed(game_dir)?
        .into_iter()
        .map(|map| MapEntry {
            in_rotation: rotation.iter().any(|name| name == &map.name),
            requested_by: requested
                .get(&format!("csgo/maps/{}.bsp", map.name))
                .cloned(),
            name: map.name,
            size_bytes: map.size_bytes,
        })
        .collect())
}

/// Which request each installed file came from, by the path it was copied to.
///
/// The newest applied change wins: a map that was requested twice is credited to the request
/// that put the current file there.
fn requested_by_target(db: &Db) -> Result<std::collections::HashMap<String, Request>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let mut stmt = conn.prepare(
        "SELECT c.target_relpath, r.id, r.title FROM changes c
         JOIN requests r ON r.id = c.request_id
         WHERE c.state = 'applied' ORDER BY c.staged_at",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            Request {
                id: row.get(1)?,
                title: row.get(2)?,
            },
        ))
    })?;
    let mut out = std::collections::HashMap::new();
    for row in rows.flatten() {
        out.insert(row.0, row.1);
    }
    Ok(out)
}
