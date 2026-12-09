//! Applying staged files to the game folder — the only place that touches the server.
//!
//! The order is deliberate and it is the whole point of this module:
//!
//! 1. back up whatever is already at those paths
//! 2. copy the new files in
//! 3. restart
//! 4. prove it came back and is running the new map
//! 5. if any of that went wrong, put the backup back and restart again
//!
//! Nothing here runs a shell. Every filesystem move is a copy of a path we built ourselves,
//! and every restart goes through the same narrow `systemctl` call the dashboard uses.

use std::path::{Path, PathBuf};

use rusqlite::OptionalExtension;

use crate::db::Db;
use crate::db::ids;
use crate::error::{Error, Result};
use crate::mods::stage::StagedFile;

/// A backup we have taken and can put back.
#[derive(Debug, Clone)]
pub struct Backup {
    pub id: i64,
    pub request_id: Option<i64>,
    pub path: PathBuf,
    pub created_at: String,
    pub restored_at: Option<String>,
}

/// Copy the files that are already at these paths into a backup folder.
///
/// Files that do not exist yet are noted in the manifest as absent, so a rollback deletes
/// them instead of leaving a half-installed map behind.
pub fn backup(
    db: &Db,
    state_dir: &Path,
    game_dir: &Path,
    request_id: Option<i64>,
    created_by: Option<i64>,
    files: &[StagedFile],
) -> Result<Backup> {
    let id = ids::next_id();
    let dir = state_dir.join("backups").join(id.to_string());
    std::fs::create_dir_all(&dir)
        .map_err(|e| Error::Io(e).context(format!("could not create {}", dir.display())))?;

    let mut manifest = String::new();
    for file in files {
        let current = game_dir.join(&file.target_relpath);
        if current.exists() {
            let target = dir.join(&file.target_relpath);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| Error::Io(e).context("could not create the backup folder"))?;
            }
            std::fs::copy(&current, &target).map_err(|e| {
                Error::Io(e).context(format!("could not back up {}", current.display()))
            })?;
            manifest.push_str(&format!("file\t{}\n", file.target_relpath));
        } else {
            // Nothing was there before, so "undo" means "delete".
            manifest.push_str(&format!("absent\t{}\n", file.target_relpath));
        }
    }
    std::fs::write(dir.join("MANIFEST"), &manifest)
        .map_err(|e| Error::Io(e).context("could not write the backup manifest"))?;

    let created_at = ids::now();
    let total_bytes: u64 = files.iter().map(|f| f.size_bytes).sum();
    let label = format!(
        "{} file(s){}",
        files.len(),
        request_id
            .map(|id| format!(" for request #{id}"))
            .unwrap_or_default()
    );
    {
        let conn = db.conn.lock().expect("db lock poisoned");
        conn.execute(
            "INSERT INTO backups(id,label,path,kind,size_bytes,created_at,created_by,request_id)
             VALUES(?1,?2,?3,'files',?4,?5,?6,?7)",
            rusqlite::params![
                id,
                label,
                dir.display().to_string(),
                total_bytes as i64,
                created_at,
                created_by,
                request_id
            ],
        )?;
    }
    Ok(Backup {
        id,
        request_id,
        path: dir,
        created_at,
        restored_at: None,
    })
}

/// What a backup row is (`files` or `snapshot`) and whether it is the newest one we hold.
///
/// The newest one gets special treatment on the page: throwing it away means there is no way
/// back from whatever is on the server right now, so it takes an extra tick-box.
pub fn kind_and_newest(db: &Db, id: i64) -> Result<Option<(String, bool)>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let found = conn
        .query_row(
            "SELECT kind, (SELECT MAX(id) FROM backups) FROM backups WHERE id = ?1",
            [id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? == id)),
        )
        .optional()?;
    Ok(found)
}

/// Throw a backup away: the folder it saved and the row that remembered it.
///
/// The caller decides *when* this is allowed (the newest backup needs an extra tick-box), so
/// this stays a plain delete.
pub fn remove(db: &Db, id: i64) -> Result<Option<Backup>> {
    let Some(backup) = by_id(db, id)? else {
        return Ok(None);
    };
    if backup.path.is_dir() {
        std::fs::remove_dir_all(&backup.path).map_err(|e| {
            Error::Io(e).context(format!("could not delete {}", backup.path.display()))
        })?;
    }
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute("DELETE FROM backups WHERE id = ?1", [id])?;
    Ok(Some(backup))
}

/// Copy staged files into the game folder.
pub fn install(game_dir: &Path, files: &[StagedFile]) -> Result<()> {
    for file in files {
        if !file.staged_path.exists() {
            return Err(Error::invalid(format!(
                "the staged file is gone: {}",
                file.staged_path.display()
            )));
        }
        let target = game_dir.join(&file.target_relpath);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| Error::Io(e).context("could not create a folder in the game dir"))?;
        }
        std::fs::copy(&file.staged_path, &target)
            .map_err(|e| Error::Io(e).context(format!("could not install {}", target.display())))?;
    }
    Ok(())
}

/// Put a backup back: overwrite what we replaced, delete what we added.
pub fn restore(db: &Db, backup: &Backup, game_dir: &Path) -> Result<()> {
    let manifest = std::fs::read_to_string(backup.path.join("MANIFEST"))
        .map_err(|e| Error::Io(e).context("the backup has no manifest — refusing to restore"))?;
    for line in manifest.lines() {
        let Some((kind, relpath)) = line.split_once('\t') else {
            continue;
        };
        let target = game_dir.join(relpath);
        match kind {
            "file" => {
                let saved = backup.path.join(relpath);
                if saved.exists() {
                    std::fs::copy(&saved, &target).map_err(|e| {
                        Error::Io(e).context(format!("could not restore {}", target.display()))
                    })?;
                }
            }
            "absent" => {
                if target.exists() {
                    std::fs::remove_file(&target).map_err(|e| {
                        Error::Io(e).context(format!("could not remove {}", target.display()))
                    })?;
                }
            }
            other => {
                return Err(Error::Internal(format!(
                    "unknown line in the backup manifest: {other}"
                )));
            }
        }
    }
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute(
        "UPDATE backups SET restored_at = ?1 WHERE id = ?2",
        rusqlite::params![ids::now(), backup.id],
    )?;
    Ok(())
}

/// Backups taken for a request, newest first.
pub fn for_request(db: &Db, request_id: i64) -> Result<Vec<Backup>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let mut stmt = conn.prepare(
        "SELECT id,request_id,path,created_at,restored_at FROM backups
             WHERE request_id = ?1 ORDER BY id DESC",
    )?;
    let rows = stmt.query_map([request_id], |row| {
        Ok(Backup {
            id: row.get(0)?,
            request_id: row.get(1)?,
            path: PathBuf::from(row.get::<_, String>(2)?),
            created_at: row.get(3)?,
            restored_at: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?)
}

/// One backup by id, for the page that lists them.
pub fn by_id(db: &Db, id: i64) -> Result<Option<Backup>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let mut stmt = conn
        .prepare("SELECT id,request_id,path,created_at,restored_at FROM backups WHERE id = ?1")?;
    let mut rows = stmt.query_map([id], |row| {
        Ok(Backup {
            id: row.get(0)?,
            request_id: row.get(1)?,
            path: PathBuf::from(row.get::<_, String>(2)?),
            created_at: row.get(3)?,
            restored_at: row.get(4)?,
        })
    })?;
    match rows.next() {
        Some(row) => Ok(Some(row?)),
        None => Ok(None),
    }
}

/// Every backup, newest first, with the request it belongs to if any. The page that lists
/// them is where an admin goes after "the map is wrong but I don't remember which request".
pub fn recent(db: &Db, limit: i64) -> Result<Vec<(Backup, String)>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let mut stmt = conn.prepare(
        "SELECT b.id,b.request_id,b.path,b.created_at,b.restored_at,b.label,
                    COALESCE(r.title,'(no request)')
             FROM backups b LEFT JOIN requests r ON r.id = b.request_id
             ORDER BY b.id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit], |row| {
        Ok((
            Backup {
                id: row.get(0)?,
                request_id: row.get(1)?,
                path: PathBuf::from(row.get::<_, String>(2)?),
                created_at: row.get(3)?,
                restored_at: row.get(4)?,
            },
            row.get(6)?,
        ))
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?)
}

/// The staged files waiting for a request, as the apply step needs them.
pub fn staged_files(db: &Db, request_id: i64) -> Result<Vec<StagedFile>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let mut stmt = conn.prepare(
        "SELECT staged_path,target_relpath,sha256,size_bytes FROM changes
             WHERE request_id = ?1 AND state = 'staged' ORDER BY id",
    )?;
    let rows = stmt.query_map([request_id], |row| {
        Ok(StagedFile {
            staged_path: PathBuf::from(row.get::<_, String>(0)?),
            target_relpath: row.get(1)?,
            sha256: row.get(2)?,
            size_bytes: row.get::<_, i64>(3)? as u64,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?)
}

/// Mark staged rows as applied (or failed) once the server has taken them.
pub fn mark(
    db: &Db,
    request_id: i64,
    state: &str,
    admin_id: Option<i64>,
    error: Option<&str>,
) -> Result<()> {
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute(
        "UPDATE changes SET state = ?1, applied_at = ?2, applied_by = ?3, error = ?4
         WHERE request_id = ?5",
        rusqlite::params![state, ids::now(), admin_id, error, request_id],
    )?;
    Ok(())
}

/// Check a file still matches the hash we took when it was staged.
///
/// This is the check that catches a file that changed under us — someone hand-edited the
/// folder, or a partial write left a truncated map.
pub fn matches_hash(path: &Path, sha256: &str) -> Result<bool> {
    use sha2::Digest;
    let bytes = std::fs::read(path).map_err(|e| Error::Io(e).context("could not read the file"))?;
    let hash: String = sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(hash == sha256)
}
