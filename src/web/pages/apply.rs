//! The three admin buttons at the end of a request: stage it, apply it, roll it back.
//!
//! Apply is the only place in the program that writes to the game folder, and it does it in
//! a fixed order — back up, copy, restart, prove it came back — with the backup put straight
//! back if any step fails.

use std::path::Path;
use std::time::Duration;

use axum::extract::{Path as AxumPath, State};
use axum::response::Response;

use crate::game::rcon;
use crate::mods::{apply, requests, stage};
use crate::web::AppState;
use crate::web::extract::Admin;
use crate::web::pages::requests as board;

/// `POST /requests/{id}/stage` — fetch what the request asked for and set it aside.
pub async fn stage_now(
    State(state): State<AppState>,
    admin: Admin,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let request = match requests::by_id(&state.db, id) {
        Ok(request) => request,
        Err(err) => return board::error_page(&state, &admin.0, id, &err.to_string()),
    };
    if request.status != requests::Status::Approved {
        return board::error_page(
            &state,
            &admin.0,
            id,
            "only an approved request can be staged — approve it first",
        );
    }
    match stage::stage_request(
        &state.db,
        &state.config.state_dir,
        &request,
        state.config.upload_limit_mb as u64 * 1024 * 1024,
    )
    .await
    {
        Ok(files) => {
            let _ = requests::transition(
                &state.db,
                id,
                requests::Status::Staged,
                Some(admin.0.user.id),
                Some(&format!("staged {} file(s)", files.len())),
            );
            crate::web::audit::record(
                &state.db,
                Some(admin.0.user.id),
                "request.stage",
                &format!("#{id} ({} files)", files.len()),
            )
            .ok();
            board::ok_page(
                &state,
                &admin.0,
                id,
                &format!("Staged {} file(s). Nothing is installed yet.", files.len()),
            )
        }
        Err(err) => board::error_page(&state, &admin.0, id, &err.to_string()),
    }
}

/// `POST /requests/{id}/apply` — put the staged files on the server.
pub async fn apply_now(
    State(state): State<AppState>,
    admin: Admin,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let request = match requests::by_id(&state.db, id) {
        Ok(request) => request,
        Err(err) => return board::error_page(&state, &admin.0, id, &err.to_string()),
    };
    if request.status != requests::Status::Staged {
        return board::error_page(
            &state,
            &admin.0,
            id,
            "there is nothing staged for that request to apply",
        );
    }
    // One admin action at a time: applying while a restart is already running would leave
    // nobody sure which files the server actually booted with.
    let Ok(_guard) = state.control_busy.try_lock() else {
        return board::error_page(
            &state,
            &admin.0,
            id,
            "another server action is already running — try again in a moment",
        );
    };

    let files = match apply::staged_files(&state.db, id) {
        Ok(files) if !files.is_empty() => files,
        Ok(_) => {
            return board::error_page(&state, &admin.0, id, "nothing is staged for that request");
        }
        Err(err) => return board::error_page(&state, &admin.0, id, &err.to_string()),
    };
    // Hash what is staged before touching anything: a file that changed since it was checked
    // is not the file anyone approved.
    for file in &files {
        match apply::matches_hash(&file.staged_path, &file.sha256) {
            Ok(true) => {}
            Ok(false) => {
                return board::error_page(
                    &state,
                    &admin.0,
                    id,
                    &format!(
                        "{} is not the file that was approved — its hash changed. Reject this \
                         request and stage it again.",
                        file.target_relpath
                    ),
                );
            }
            Err(err) => return board::error_page(&state, &admin.0, id, &err.to_string()),
        }
    }

    let game_dir = state.config.game_dir.clone();
    let backup = match apply::backup(
        &state.db,
        &state.config.state_dir,
        &game_dir,
        Some(id),
        Some(admin.0.user.id),
        &files,
    ) {
        Ok(backup) => backup,
        Err(err) => return board::error_page(&state, &admin.0, id, &err.to_string()),
    };

    if let Err(err) = apply::install(&game_dir, &files) {
        let _ = apply::mark(
            &state.db,
            id,
            "failed",
            Some(admin.0.user.id),
            Some(&err.to_string()),
        );
        return board::error_page(&state, &admin.0, id, &err.to_string());
    }

    let before = state.cache.get().await;
    if let Err(err) = state.control.restart() {
        let note = format!("restart failed, backup restored: {err}");
        let _ = apply::restore(&state.db, &backup, &game_dir);
        let _ = apply::mark(
            &state.db,
            id,
            "rolled_back",
            Some(admin.0.user.id),
            Some(&note),
        );
        let _ = requests::transition(
            &state.db,
            id,
            requests::Status::Failed,
            Some(admin.0.user.id),
            Some(&note),
        );
        return board::error_page(&state, &admin.0, id, &note);
    }

    match wait_until_back(&state, &before).await {
        Ok(()) => {
            changelevel_if_we_can(&state, &files).await;
            let _ = apply::mark(&state.db, id, "applied", Some(admin.0.user.id), None);
            let _ = requests::transition(
                &state.db,
                id,
                requests::Status::Applied,
                Some(admin.0.user.id),
                Some(&format!("backup #{}", backup.id)),
            );
            crate::web::audit::record(
                &state.db,
                Some(admin.0.user.id),
                "request.apply",
                &format!("#{id} ({} files, backup #{})", files.len(), backup.id),
            )
            .ok();
            state.notify.send(
                "request.applied",
                format!("{} applied to the server", request.title),
            );
            board::ok_page(
                &state,
                &admin.0,
                id,
                &format!(
                    "Applied {} file(s). Backup #{} if you need to undo it.",
                    files.len(),
                    backup.id
                ),
            )
        }
        Err(why) => {
            let note = format!("{why} — backup #{} restored", backup.id);
            let _ = apply::restore(&state.db, &backup, &game_dir);
            let _ = state.control.restart();
            let _ = apply::mark(
                &state.db,
                id,
                "rolled_back",
                Some(admin.0.user.id),
                Some(&note),
            );
            let _ = requests::transition(
                &state.db,
                id,
                requests::Status::Failed,
                Some(admin.0.user.id),
                Some(&note),
            );
            crate::web::audit::record(
                &state.db,
                Some(admin.0.user.id),
                "request.apply.rolled-back",
                &format!("#{id}: {note}"),
            )
            .ok();
            state.notify.send(
                "request.rolled-back",
                format!("{} was rolled back: {note}", request.title),
            );
            board::error_page(&state, &admin.0, id, &note)
        }
    }
}

/// `POST /requests/{id}/rollback` — put the last backup for this request back.
pub async fn rollback(
    State(state): State<AppState>,
    admin: Admin,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let request = match requests::by_id(&state.db, id) {
        Ok(request) => request,
        Err(err) => return board::error_page(&state, &admin.0, id, &err.to_string()),
    };
    let backups = match apply::for_request(&state.db, id) {
        Ok(backups) => backups,
        Err(err) => return board::error_page(&state, &admin.0, id, &err.to_string()),
    };
    let Some(backup) = backups.into_iter().find(|b| b.restored_at.is_none()) else {
        return board::error_page(
            &state,
            &admin.0,
            id,
            "there is no backup left to put back for that request",
        );
    };
    let Ok(_guard) = state.control_busy.try_lock() else {
        return board::error_page(
            &state,
            &admin.0,
            id,
            "another server action is already running — try again in a moment",
        );
    };

    let game_dir = state.config.game_dir.clone();
    if let Err(err) = apply::restore(&state.db, &backup, &game_dir) {
        return board::error_page(&state, &admin.0, id, &err.to_string());
    }
    if let Err(err) = state.control.restart() {
        return board::error_page(
            &state,
            &admin.0,
            id,
            &format!(
                "the files are back the way they were, but the restart failed: {err} — do it \
                 from the server page when you can"
            ),
        );
    }
    let _ = apply::mark(&state.db, id, "rolled_back", Some(admin.0.user.id), None);
    let _ = requests::transition(
        &state.db,
        id,
        requests::Status::RolledBack,
        Some(admin.0.user.id),
        Some(&format!("backup #{} restored", backup.id)),
    );
    crate::web::audit::record(
        &state.db,
        Some(admin.0.user.id),
        "request.rollback",
        &format!("#{id} (backup #{})", backup.id),
    )
    .ok();
    state.notify.send(
        "request.rolled-back",
        format!("{} was rolled back (backup #{})", request.title, backup.id),
    );
    board::ok_page(
        &state,
        &admin.0,
        id,
        &format!("Backup #{} restored and the server restarted.", backup.id),
    )
}

/// Wait for the server to answer again after a restart.
///
/// "Answering" has to mean *this* instance answering, not the old one that never went away,
/// so we also ask for a fresh start time when there was a live server before.
async fn wait_until_back(
    state: &AppState,
    before: &crate::game::poller::Snapshot,
) -> std::result::Result<(), String> {
    let deadline =
        tokio::time::Instant::now() + Duration::from_secs(state.config.apply_verify_secs);
    loop {
        let now = state.cache.get().await;
        if now.status.up && (!before.status.up || now.started_at != before.started_at) {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "the server did not come back within {} seconds",
                state.config.apply_verify_secs
            ));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// If the request was a map and we can reach rcon, switch to it. Best effort: the files are
/// installed either way, and an admin can `changelevel` by hand.
async fn changelevel_if_we_can(state: &AppState, files: &[stage::StagedFile]) {
    let addr = state.config.resolve_game_addr();
    let Some(password) = state.config.rcon_password.as_ref() else {
        return;
    };
    let Some(map) = files.iter().find_map(|f| {
        let path = Path::new(&f.target_relpath);
        (path.extension()? == "bsp")
            .then(|| path.file_stem().map(|s| s.to_string_lossy().to_string()))
            .flatten()
    }) else {
        return;
    };
    if let Err(err) = rcon::run(addr, password.expose(), &format!("changelevel {map}")).await {
        tracing::warn!(%err, map, "installed the map but could not changelevel to it");
    }
}
