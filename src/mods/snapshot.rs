//! Whole-server snapshots: the thing `arm backup` makes before you touch anything.
//!
//! The per-request backups in [`crate::mods::apply`] undo one install. This is the other kind
//! — "the server was fine this morning" — and it is what you reach for when something is wrong
//! and you are not sure what.
//!
//! What goes in, and why:
//!
//! - `csgo/addons/sourcemod/plugins` and `extensions` — small, and the first suspects.
//! - loose files in `csgo/maps` — stock maps live inside `pak01_0.vpk` and come back with a
//!   verify, so only the custom ones matter, and those are exactly the loose ones.
//! - the host `config/` folder next to the game folder — `server.custom.cfg`, and the map
//!   rotation if one is being managed from outside.
//! - `armourer.db` — the board, the votes, the accounts. Taken with `VACUUM INTO`, never by
//!   copying a live database file, which can produce an archive that only fails when you
//!   actually need it.

use std::fs::File;
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::write::GzEncoder;

use crate::db::{self, Db};
use crate::error::{Error, Result};

/// A snapshot we have taken and can unpack.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub id: i64,
    pub label: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub created_at: String,
    pub created_by: Option<i64>,
}

/// What `arm backup` collects, before anything is written.
#[derive(Debug, Default)]
pub struct Plan {
    /// Files to include, as (path on disk, name inside the archive).
    pub entries: Vec<(PathBuf, String)>,
    pub bytes: u64,
}

/// Work out what a snapshot would contain.
///
/// Every part is optional: a server with no plugins yet still has a database worth keeping.
pub fn plan(game_dir: &Path) -> Result<Plan> {
    let mut plan = Plan::default();
    let mut add = |path: PathBuf, name: String| {
        if let Ok(meta) = path.metadata() {
            plan.bytes += meta.len();
            plan.entries.push((path, name));
        }
    };

    for dir in [
        "csgo/addons/sourcemod/plugins",
        "csgo/addons/sourcemod/extensions",
    ] {
        let full = game_dir.join(dir);
        for path in files_in(&full, &[]) {
            let inside = path.strip_prefix(game_dir).unwrap_or(&path);
            add(path.clone(), format!("game/{}", inside.display()));
        }
    }

    // Only the map files themselves, not the folders the engine keeps next to them.
    for path in files_in(&game_dir.join("csgo/maps"), &["bsp", "nav"]) {
        let inside = path.strip_prefix(game_dir).unwrap_or(&path);
        add(path.clone(), format!("game/{}", inside.display()));
    }

    // The host-provided config folder sits next to the game folder: for a csgo-server
    // container that is `<mount>/config` while the game is `<mount>/serverfiles`.
    let host_config = game_dir
        .parent()
        .map(|parent| parent.join("config"))
        .unwrap_or_else(|| game_dir.join("config"));
    for path in files_in(&host_config, &[]) {
        let inside = path.strip_prefix(&host_config).unwrap_or(&path);
        add(path.clone(), format!("host-config/{}", inside.display()));
    }

    Ok(plan)
}

/// Every file under `dir`, sorted, optionally limited to these extensions (empty means all).
fn files_in(dir: &Path, extensions: &[&str]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            out.extend(files_in(&path, extensions));
            continue;
        }
        if extensions.is_empty()
            || path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| extensions.contains(&ext))
        {
            out.push(path);
        }
    }
    out.sort();
    out
}

/// Take a snapshot now.
///
/// `max_bytes` is a seatbelt: a folder full of custom maps can be gigabytes and a snapshot
/// that fills the disk takes the server down with it, so this refuses instead.
pub fn take(
    db: &Db,
    state_dir: &Path,
    game_dir: &Path,
    label: Option<&str>,
    created_by: Option<i64>,
    max_bytes: u64,
) -> Result<Snapshot> {
    let plan = plan(game_dir)?;
    if plan.bytes > max_bytes {
        return Err(Error::invalid(format!(
            "a snapshot would be {} MiB, over the limit of {} MiB. Raise snapshot_max_mb in the \
             config if you really want this, or point the state folder at bigger storage.",
            plan.bytes / (1024 * 1024),
            max_bytes / (1024 * 1024)
        )));
    }

    let id = db::ids::next_id();
    let dir = state_dir.join("snapshots").join(id.to_string());
    std::fs::create_dir_all(&dir)
        .map_err(|e| Error::Io(e).context(format!("could not create {}", dir.display())))?;
    let path = dir.join("snapshot.tar.gz");

    // The database goes in as a quiet copy, not as the live file.
    let db_copy = dir.join("armourer.db");
    db.snapshot_to(&db_copy)?;

    let file = File::create(&path)
        .map_err(|e| Error::Io(e).context(format!("could not create {}", path.display())))?;
    let mut encoder = GzEncoder::new(file, Compression::default());
    {
        let mut tar = tar::Builder::new(&mut encoder);
        for (source, name) in &plan.entries {
            tar.append_path_with_name(source, name)
                .map_err(|e| Error::Io(e).context(format!("could not add {}", source.display())))?;
        }
        tar.append_path_with_name(&db_copy, "armourer.db")
            .map_err(|e| Error::Io(e).context("could not add the database copy"))?;
        tar.finish()
            .map_err(|e| Error::Io(e).context("could not finish the archive"))?;
    }
    encoder
        .finish()
        .map_err(|e| Error::Io(e).context("could not finish the compressed archive"))?;
    // The plain copy was only ever staging for the archive.
    std::fs::remove_file(&db_copy).ok();

    let size_bytes = path.metadata().map(|meta| meta.len()).unwrap_or(plan.bytes);
    let created_at = db::ids::now();
    // The counts are columns of their own in `--list` and on the page, so the default label
    // says only what the person running the command could not already know: this one was
    // automatic, which is also what makes it safe for retention to delete.
    let label = label
        .map(str::to_string)
        .unwrap_or_else(|| format!("automatic ({} files)", plan.entries.len()));
    {
        let conn = db.conn.lock().expect("db lock poisoned");
        conn.execute(
            "INSERT INTO backups(id,label,path,kind,size_bytes,created_at,created_by,request_id)
             VALUES(?1,?2,?3,'snapshot',?4,?5,?6,NULL)",
            rusqlite::params![
                id,
                label,
                path.display().to_string(),
                size_bytes as i64,
                created_at,
                created_by
            ],
        )?;
    }
    Ok(Snapshot {
        id,
        label,
        path,
        size_bytes,
        created_at,
        created_by,
    })
}

/// Snapshots we have, newest first.
pub fn list(db: &Db) -> Result<Vec<Snapshot>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let mut stmt = conn.prepare(
        "SELECT id, label, path, size_bytes, created_at, created_by FROM backups
         WHERE kind = 'snapshot' ORDER BY created_at DESC, id DESC",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(Snapshot {
            id: row.get(0)?,
            label: row.get(1)?,
            path: PathBuf::from(row.get::<_, String>(2)?),
            size_bytes: row.get::<_, i64>(3)? as u64,
            created_at: row.get(4)?,
            created_by: row.get(5)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?)
}

/// Delete old automatic snapshots, keeping the newest `keep`.
///
/// A snapshot someone asked for by name is never touched: those are the ones they made before
/// a risky change and would like to still exist next month.
pub fn prune(db: &Db, keep: usize) -> Result<Vec<PathBuf>> {
    let snapshots: Vec<Snapshot> = list(db)?
        .into_iter()
        .filter(|snapshot| snapshot.created_by.is_none())
        .collect();
    let mut removed = Vec::new();
    for snapshot in snapshots.iter().skip(keep) {
        std::fs::remove_dir_all(snapshot.path.parent().unwrap_or(&snapshot.path)).ok();
        let conn = db.conn.lock().expect("db lock poisoned");
        conn.execute("DELETE FROM backups WHERE id = ?1", [snapshot.id])?;
        removed.push(snapshot.path.clone());
    }
    Ok(removed)
}

/// Throw a snapshot away, file and row together.
pub fn remove(db: &Db, id: i64) -> Result<Option<Snapshot>> {
    let found = list(db)?.into_iter().find(|snapshot| snapshot.id == id);
    let Some(snapshot) = found else {
        return Ok(None);
    };
    if let Some(dir) = snapshot.path.parent() {
        std::fs::remove_dir_all(dir)
            .map_err(|e| Error::Io(e).context(format!("could not delete {}", dir.display())))?;
    }
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute("DELETE FROM backups WHERE id = ?1", [id])?;
    Ok(Some(snapshot))
}

/// Unpack a snapshot into `dest` (which must not exist yet). Returns the names it wrote.
///
/// Every entry goes through the same checks as any other archive this program opens, so a
/// snapshot that was edited by hand cannot write outside the folder you pointed at.
pub fn unpack(archive: &Path, dest: &Path) -> Result<Vec<String>> {
    let file = File::open(archive)
        .map_err(|e| Error::Io(e).context(format!("could not open {}", archive.display())))?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(decoder);
    std::fs::create_dir_all(dest)
        .map_err(|e| Error::Io(e).context(format!("could not create {}", dest.display())))?;

    let mut written = Vec::new();
    for entry in tar.entries().map_err(Error::Io)? {
        let mut entry = entry.map_err(Error::Io)?;
        let name = entry
            .path()
            .map_err(|e| Error::Io(e).context("an entry in the archive has no usable name"))?
            .to_string_lossy()
            .to_string();
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let target = crate::mods::safepath::safe_join(dest, &name)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| Error::Io(e).context("could not create a folder while unpacking"))?;
        }
        let mut out = File::create(&target)
            .map_err(|e| Error::Io(e).context(format!("could not write {}", target.display())))?;
        std::io::copy(&mut entry, &mut out)
            .map_err(|e| Error::Io(e).context(format!("could not unpack {name}")))?;
        written.push(name);
    }
    Ok(written)
}
