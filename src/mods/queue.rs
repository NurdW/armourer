//! The apply flow, kept in one place so the web page and `arm apply` cannot drift apart.
//!
//! The order of operations is the whole point of this program, so it is written once, here:
//! check the state, check the hashes, back up, copy in, restart, wait for it to come back
//! *newly* started, switch to the map, and put everything back if any of that fails.

use std::path::Path;
use std::time::Duration;

use crate::config::Config;
use crate::db::Db;
use crate::game::control::Control;
use crate::game::poller::{Snapshot, StatusCache};
use crate::game::rcon;
use crate::mods::{apply, requests, stage};
use crate::notify::Notifier;

/// Everything the flow needs. The web page builds one with an admin in it; the command line
/// builds one with `actor: None`, which the audit log prints as `system`.
pub struct Flow<'a> {
    pub db: &'a Db,
    pub config: &'a Config,
    pub control: &'a Control,
    pub cache: &'a StatusCache,
    pub notify: &'a Notifier,
    pub actor: Option<i64>,
}

/// What an apply did, in words that are safe to show the person who asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The files are in and the server came back up.
    Applied { files: usize, backup_id: i64 },
    /// Nothing was touched, and the reason.
    Refused { note: String },
    /// Something was copied in and then put back again.
    RolledBack { note: String, backup_id: i64 },
    /// A rollback the person asked for, done.
    Reverted { backup_id: i64 },
    /// Something went wrong and the result is not clean.
    Failed { note: String },
    /// `--dry-run`: what would have been copied in.
    Planned { title: String, files: Vec<String> },
}

impl Outcome {
    /// One line for a terminal.
    pub fn sentence(&self) -> String {
        match self {
            Outcome::Applied { files, backup_id } => {
                format!("applied {files} file(s); backup #{backup_id} if you need to undo it")
            }
            Outcome::Refused { note } => format!("refused: {note}"),
            Outcome::RolledBack { note, backup_id } => {
                format!("rolled back (backup #{backup_id}): {note}")
            }
            Outcome::Reverted { backup_id } => {
                format!("backup #{backup_id} restored and the server restarted")
            }
            Outcome::Failed { note } => format!("failed: {note}"),
            Outcome::Planned { title, files } => {
                let mut out = format!("would apply {title}:");
                for file in files {
                    out.push_str("\n    ");
                    out.push_str(file);
                }
                out
            }
        }
    }

    /// Did it end the way the person asking wanted?
    pub fn ok(&self) -> bool {
        matches!(
            self,
            Outcome::Applied { .. } | Outcome::Reverted { .. } | Outcome::Planned { .. }
        )
    }
}

/// The requests that are approved, staged and waiting.
pub fn waiting(db: &Db) -> crate::error::Result<Vec<requests::Request>> {
    requests::with_status(db, requests::Status::Staged)
}

/// Apply one staged request.
pub async fn apply_one(flow: &Flow<'_>, id: i64, dry_run: bool) -> Outcome {
    let request = match requests::by_id(flow.db, id) {
        Ok(request) => request,
        Err(err) => {
            return Outcome::Refused {
                note: err.to_string(),
            };
        }
    };
    if request.status != requests::Status::Staged {
        return Outcome::Refused {
            note: format!(
                "that request is {}, not staged — there is nothing waiting to apply",
                request.status.label()
            ),
        };
    }

    let files = match apply::staged_files(flow.db, id) {
        Ok(files) if !files.is_empty() => files,
        Ok(_) => {
            return Outcome::Refused {
                note: "nothing is staged for that request".to_string(),
            };
        }
        Err(err) => {
            return Outcome::Failed {
                note: err.to_string(),
            };
        }
    };

    if dry_run {
        return Outcome::Planned {
            title: request.title.clone(),
            files: files
                .iter()
                .map(|file| format!("{} ({} bytes)", file.target_relpath, file.size_bytes))
                .collect(),
        };
    }

    // Hash what is staged before touching anything: a file that changed since it was checked
    // is not the file anyone approved.
    for file in &files {
        match apply::matches_hash(&file.staged_path, &file.sha256) {
            Ok(true) => {}
            Ok(false) => {
                return Outcome::Refused {
                    note: format!(
                        "{} is not the file that was approved — its hash changed. Reject this \
                         request and stage it again.",
                        file.target_relpath
                    ),
                };
            }
            Err(err) => {
                return Outcome::Failed {
                    note: err.to_string(),
                };
            }
        }
    }

    let game_dir = flow.config.game_dir.clone();
    let backup = match apply::backup(
        flow.db,
        &flow.config.state_dir,
        &game_dir,
        Some(id),
        flow.actor,
        &files,
    ) {
        Ok(backup) => backup,
        Err(err) => {
            return Outcome::Failed {
                note: err.to_string(),
            };
        }
    };

    if let Err(err) = apply::install(&game_dir, &files) {
        let _ = apply::mark(flow.db, id, "failed", flow.actor, Some(&err.to_string()));
        return Outcome::Failed {
            note: err.to_string(),
        };
    }

    let before = flow.cache.get().await;
    if let Err(err) = flow.control.restart() {
        let note = format!("restart failed, backup restored: {err}");
        let _ = apply::restore(flow.db, &backup, &game_dir);
        let _ = apply::mark(flow.db, id, "rolled_back", flow.actor, Some(&note));
        let _ = requests::transition(
            flow.db,
            id,
            requests::Status::Failed,
            flow.actor,
            Some(&note),
        );
        return Outcome::RolledBack {
            note,
            backup_id: backup.id,
        };
    }

    match wait_until_back(flow.cache, &before, flow.config.apply_verify_secs).await {
        Ok(()) => {
            changelevel_if_we_can(flow, &files).await;
            let _ = apply::mark(flow.db, id, "applied", flow.actor, None);
            let _ = requests::transition(
                flow.db,
                id,
                requests::Status::Applied,
                flow.actor,
                Some(&format!("backup #{}", backup.id)),
            );
            crate::web::audit::record(
                flow.db,
                flow.actor,
                "request.apply",
                &format!("#{id} ({} files, backup #{})", files.len(), backup.id),
            )
            .ok();
            flow.notify.send(
                "request.applied",
                format!("{} applied to the server", request.title),
            );
            Outcome::Applied {
                files: files.len(),
                backup_id: backup.id,
            }
        }
        Err(why) => {
            let note = format!("{why} — backup #{} restored", backup.id);
            let _ = apply::restore(flow.db, &backup, &game_dir);
            let _ = flow.control.restart();
            let _ = apply::mark(flow.db, id, "rolled_back", flow.actor, Some(&note));
            let _ = requests::transition(
                flow.db,
                id,
                requests::Status::Failed,
                flow.actor,
                Some(&note),
            );
            crate::web::audit::record(
                flow.db,
                flow.actor,
                "request.apply.rolled-back",
                &format!("#{id}: {note}"),
            )
            .ok();
            flow.notify.send(
                "request.rolled-back",
                format!("{} was rolled back: {note}", request.title),
            );
            Outcome::RolledBack {
                note,
                backup_id: backup.id,
            }
        }
    }
}

/// Put the last unused backup for a request back, restart, and say which backup did it.
pub async fn rollback_one(flow: &Flow<'_>, id: i64) -> Outcome {
    let request = match requests::by_id(flow.db, id) {
        Ok(request) => request,
        Err(err) => {
            return Outcome::Refused {
                note: err.to_string(),
            };
        }
    };
    let backups = match apply::for_request(flow.db, id) {
        Ok(backups) => backups,
        Err(err) => {
            return Outcome::Failed {
                note: err.to_string(),
            };
        }
    };
    // A backup that has already been restored is not a thing to restore twice.
    let Some(backup) = backups
        .into_iter()
        .find(|backup| backup.restored_at.is_none())
    else {
        return Outcome::Refused {
            note: "there is no backup left to put back for that request".to_string(),
        };
    };

    let game_dir = flow.config.game_dir.clone();
    if let Err(err) = apply::restore(flow.db, &backup, &game_dir) {
        return Outcome::Failed {
            note: err.to_string(),
        };
    }
    if let Err(err) = flow.control.restart() {
        return Outcome::Failed {
            note: format!(
                "the files are back the way they were, but the restart failed: {err} — do it                  yourself when you can"
            ),
        };
    }
    let _ = apply::mark(flow.db, id, "rolled_back", flow.actor, None);
    let _ = requests::transition(
        flow.db,
        id,
        requests::Status::RolledBack,
        flow.actor,
        Some(&format!("backup #{} restored", backup.id)),
    );
    crate::web::audit::record(
        flow.db,
        flow.actor,
        "request.rollback",
        &format!("#{id} (backup #{})", backup.id),
    )
    .ok();
    flow.notify.send(
        "request.rolled-back",
        format!("{} was rolled back (backup #{})", request.title, backup.id),
    );
    Outcome::Reverted {
        backup_id: backup.id,
    }
}

/// Wait for the server to answer *and* to have started since we restarted it.
///
/// "Still answering" is not "restarted": the old instance answers for a few seconds after the
/// new one is on its way, and a rollback decided on a stale reading undoes good installs.
async fn wait_until_back(
    cache: &StatusCache,
    before: &Snapshot,
    secs: u64,
) -> std::result::Result<(), String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let now = cache.get().await;
        if now.status.up && (!before.status.up || now.started_at != before.started_at) {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "the server did not come back within {secs} seconds"
            ));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// If the request was a map and we can reach rcon, switch to it. Best effort: the files are
/// installed either way, and an admin can `changelevel` by hand.
async fn changelevel_if_we_can(flow: &Flow<'_>, files: &[stage::StagedFile]) {
    let addr = flow.config.resolve_game_addr();
    let Some(password) = flow.config.rcon_password.as_ref() else {
        return;
    };
    let Some(map) = files.iter().find_map(|file| {
        let path = Path::new(&file.target_relpath);
        (path.extension()? == "bsp")
            .then(|| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().to_string())
            })
            .flatten()
    }) else {
        return;
    };
    if let Err(err) = rcon::run(addr, password.expose(), &format!("changelevel {map}")).await {
        tracing::warn!(%err, map, "installed the map but could not changelevel to it");
    }
}

// --- waiting for the server to empty ---------------------------------------

/// A staged change that is waiting for the last player to log off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wait {
    pub request_id: i64,
    pub requested_by: Option<i64>,
    pub created_at: String,
    pub expires_at: String,
}

/// Ask for a staged request to be applied as soon as the server is empty.
///
/// The wait has an end. An open-ended one is how a change ends up never happening while
/// everyone believes it is queued.
pub fn wait_for_empty(
    db: &Db,
    request_id: i64,
    requested_by: Option<i64>,
    minutes: u32,
) -> crate::error::Result<Wait> {
    let request = requests::by_id(db, request_id)?;
    if request.status != requests::Status::Staged {
        return Err(crate::error::Error::invalid(
            "only a staged request can wait for the server to empty",
        ));
    }
    let now = crate::db::ids::now();
    let expires = crate::db::ids::now_plus_minutes(minutes as i64);
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute(
        "INSERT INTO apply_waits(request_id, requested_by, created_at, expires_at)
         VALUES(?1,?2,?3,?4)
         ON CONFLICT(request_id) DO UPDATE SET requested_by = ?2, created_at = ?3, expires_at = ?4",
        rusqlite::params![request_id, requested_by, now, expires],
    )?;
    Ok(Wait {
        request_id,
        requested_by,
        created_at: now,
        expires_at: expires,
    })
}

pub fn waits(db: &Db) -> crate::error::Result<Vec<Wait>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let mut stmt = conn.prepare(
        "SELECT request_id, requested_by, created_at, expires_at FROM apply_waits ORDER BY created_at",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(Wait {
            request_id: row.get(0)?,
            requested_by: row.get(1)?,
            created_at: row.get(2)?,
            expires_at: row.get(3)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?)
}

pub fn stop_waiting(db: &Db, request_id: i64) -> crate::error::Result<bool> {
    let conn = db.conn.lock().expect("db lock poisoned");
    Ok(conn.execute(
        "DELETE FROM apply_waits WHERE request_id = ?1",
        [request_id],
    )? > 0)
}

/// Minutes left on a wait, or None if it has already run out.
/// Minutes left on a wait, or `None` once it has run out.
pub fn minutes_left(wait: &Wait) -> Option<i64> {
    crate::db::ids::minutes_until(&wait.expires_at).filter(|left| *left >= 0)
}
