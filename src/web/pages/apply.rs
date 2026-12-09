//! The three admin buttons at the end of a request: stage it, apply it, roll it back.
//!
//! Apply is the only place in the program that writes to the game folder. The order of
//! operations lives in `crate::mods::queue`, shared with `arm apply`, so the button and the
//! command line cannot drift into two different definitions of "applied". What is left here is
//! the web-shaped part: the one-action-at-a-time guard and the page to show afterwards.

use axum::extract::{Path as AxumPath, State};
use axum::response::Response;

use crate::mods::{queue, requests, stage};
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
    let flow = queue::Flow {
        db: &state.db,
        config: &state.config,
        control: &state.control,
        cache: &state.cache,
        notify: &state.notify,
        actor: Some(admin.0.user.id),
    };
    match queue::apply_one(&flow, id, false).await {
        queue::Outcome::Applied { files, backup_id } => board::ok_page(
            &state,
            &admin.0,
            id,
            &format!("Applied {files} file(s). Backup #{backup_id} if you need to undo it."),
        ),
        other => board::error_page(&state, &admin.0, id, &other.sentence()),
    }
}

/// `POST /requests/{id}/rollback` — put the last backup for this request back.
pub async fn rollback(
    State(state): State<AppState>,
    admin: Admin,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let Ok(_guard) = state.control_busy.try_lock() else {
        return board::error_page(
            &state,
            &admin.0,
            id,
            "another server action is already running — try again in a moment",
        );
    };
    let flow = queue::Flow {
        db: &state.db,
        config: &state.config,
        control: &state.control,
        cache: &state.cache,
        notify: &state.notify,
        actor: Some(admin.0.user.id),
    };
    match queue::rollback_one(&flow, id).await {
        queue::Outcome::Reverted { backup_id } => board::ok_page(
            &state,
            &admin.0,
            id,
            &format!("Backup #{backup_id} restored and the server restarted."),
        ),
        other => board::error_page(&state, &admin.0, id, &other.sentence()),
    }
}

/// `POST /requests/{id}/wait-empty` — apply it when the last player has gone.
pub async fn wait_empty(
    State(state): State<AppState>,
    admin: Admin,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let minutes = state.config.apply_when_empty_minutes;
    match queue::wait_for_empty(&state.db, id, Some(admin.0.user.id), minutes) {
        Ok(wait) => {
            crate::web::audit::record(
                &state.db,
                Some(admin.0.user.id),
                "request.wait",
                &format!("#{id} (up to {minutes} minutes)"),
            )
            .ok();
            board::ok_page(
                &state,
                &admin.0,
                id,
                &format!(
                    "It will go on as soon as the server is empty. If nobody logs off within                      {minutes} minutes I will give up and leave it staged — that was the deal,                      not a failure (waiting until {}).",
                    wait.expires_at
                ),
            )
        }
        Err(err) => board::error_page(&state, &admin.0, id, &err.to_string()),
    }
}

/// `POST /requests/{id}/cancel-wait` — stop waiting; the change stays staged.
pub async fn cancel_wait(
    State(state): State<AppState>,
    admin: Admin,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    match queue::stop_waiting(&state.db, id) {
        Ok(true) => {
            crate::web::audit::record(
                &state.db,
                Some(admin.0.user.id),
                "request.wait.cancelled",
                &format!("#{id}"),
            )
            .ok();
            board::ok_page(
                &state,
                &admin.0,
                id,
                "Stopped waiting. Nothing has been applied and it is still staged.",
            )
        }
        Ok(false) => board::error_page(
            &state,
            &admin.0,
            id,
            "that request was not waiting for the server to empty",
        ),
        Err(err) => board::error_page(&state, &admin.0, id, &err.to_string()),
    }
}
