//! The backups page: what was saved, when, for which request, and a button to put it back.
//!
//! Roll back is also available from the request itself, but the page an admin actually needs
//! at 1am is "the map is wrong, which of these do I undo?" — so it lists them all.

use askama::Template;
use axum::extract::{Form, Path, State};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::mods::{apply, snapshot};
use crate::web::AppState;
use crate::web::audit;
use crate::web::extract::Admin;
use crate::web::html::Page;
use crate::web::pages::chrome;

#[derive(Template)]
#[template(path = "backups.html")]
struct BackupsPage {
    user: Option<crate::auth::users::User>,
    is_admin: bool,
    csrf: String,
    error: Option<String>,
    flash: Option<String>,
    rows: Vec<Row>,
    /// Whole-server snapshots from `arm backup`, kept apart because putting one back is a
    /// different and much bigger job than undoing one change.
    snapshots: Vec<SnapshotRow>,
    /// How many automatic snapshots survive retention, so the page can warn about the ones
    /// that will not.
    keep: usize,
}

struct SnapshotRow {
    id: i64,
    label: String,
    size_mib: u64,
    created_at: String,
    automatic: bool,
    /// Retention will delete this one the next time a snapshot is taken.
    prunable: bool,
}

struct Row {
    id: i64,
    /// What the backup was taken for, straight off the request.
    what: String,
    created_at: String,
    request_id: Option<i64>,
    /// Already used to put things back. Restoring twice would be restoring the wrong thing.
    restored: bool,
}

fn build(
    state: &AppState,
    admin: &Admin,
    error: Option<String>,
    flash: Option<String>,
) -> BackupsPage {
    let rows = apply::recent(&state.db, 50)
        .unwrap_or_default()
        .into_iter()
        .map(|(backup, title)| Row {
            id: backup.id,
            what: title,
            created_at: backup.created_at,
            request_id: backup.request_id,
            restored: backup.restored_at.is_some(),
        })
        .collect();
    let snapshots = {
        let keep = state.config.snapshot_keep;
        let mut automatic_seen = 0usize;
        snapshot::list(&state.db)
            .unwrap_or_default()
            .into_iter()
            .map(|snap| {
                let automatic = snap.created_by.is_none();
                automatic_seen += usize::from(automatic);
                SnapshotRow {
                    prunable: automatic && automatic_seen > keep,
                    id: snap.id,
                    label: snap.label,
                    size_mib: snap.size_bytes / (1024 * 1024),
                    created_at: snap.created_at,
                    automatic,
                }
            })
            .collect()
    };
    let (user, is_admin, csrf, _, _) = chrome(Some(&admin.0));
    BackupsPage {
        snapshots,
        keep: state.config.snapshot_keep,
        user,
        is_admin,
        csrf,
        error,
        flash,
        rows,
    }
}

pub async fn page(State(state): State<AppState>, admin: Admin) -> impl IntoResponse {
    Page(build(&state, &admin, None, None))
}

/// The page again with a complaint on it. The status says so too, so a script driving this
/// can tell the difference rather than grepping for a sentence.
fn bad(state: &AppState, admin: &Admin, message: String) -> Response {
    let mut response = Page(build(state, admin, Some(message), None)).into_response();
    *response.status_mut() = axum::http::StatusCode::BAD_REQUEST;
    response
}

#[derive(Deserialize)]
pub struct RestoreForm {
    csrf: String,
}

/// `POST /backups/{id}/restore` — put one backup back and restart.
pub async fn restore(
    State(state): State<AppState>,
    admin: Admin,
    Path(id): Path<i64>,
    Form(form): Form<RestoreForm>,
) -> Response {
    if let Err(response) = admin.0.check_csrf(&form.csrf) {
        return response;
    }
    let backup = match apply::by_id(&state.db, id) {
        Ok(Some(backup)) => backup,
        Ok(None) => {
            return bad(
                &state,
                &admin,
                format!("there is no backup #{id} on this machine"),
            );
        }
        Err(err) => return bad(&state, &admin, err.to_string()),
    };
    if backup.restored_at.is_some() {
        return bad(
            &state,
            &admin,
            format!(
                "backup #{id} has already been put back once; restoring it again would undo \
                 the wrong thing"
            ),
        );
    }
    let Ok(_guard) = state.control_busy.try_lock() else {
        return bad(
            &state,
            &admin,
            "another server action is already running — try again in a moment".to_string(),
        );
    };

    let game_dir = state.config.game_dir.clone();
    if let Err(err) = apply::restore(&state.db, &backup, &game_dir) {
        return bad(&state, &admin, err.to_string());
    }
    audit::record(
        &state.db,
        Some(admin.0.user.id),
        "backup.restore",
        &format!("backup #{id}"),
    )
    .ok();
    if let Err(err) = state.control.restart() {
        return bad(
            &state,
            &admin,
            format!(
                "the files are back the way they were, but the restart failed: {err} — do it \
                 from the server page when you can"
            ),
        );
    }
    state.notify.send(
        "request.rolled-back",
        format!(
            "{} restored backup #{} by hand",
            admin.0.user.username, backup.id
        ),
    );
    Page(build(
        &state,
        &admin,
        None,
        Some(format!(
            "Backup #{id} restored and the server restarted. It may take a moment to answer."
        )),
    ))
    .into_response()
}

#[derive(Deserialize)]
pub struct DeleteForm {
    csrf: String,
    /// Ticked for the newest backup, because that one is the last way back.
    confirm: Option<String>,
}

/// `POST /backups/{id}/delete` — throw a backup or a snapshot away for good.
pub async fn delete(
    State(state): State<AppState>,
    admin: Admin,
    Path(id): Path<i64>,
    Form(form): Form<DeleteForm>,
) -> Response {
    if let Err(response) = admin.0.check_csrf(&form.csrf) {
        return response;
    }
    let kind = match apply::kind_and_newest(&state.db, id) {
        Ok(Some((kind, newest))) => {
            if newest && form.confirm.is_none() {
                return bad(
                    &state,
                    &admin,
                    format!(
                        "#{id} is the newest thing we have. Throwing it away means there is no way back from what is on the server right now — tick the box if that is what you want."
                    ),
                );
            }
            kind
        }
        Ok(None) => {
            return bad(
                &state,
                &admin,
                format!("there is no backup #{id} on this machine"),
            );
        }
        Err(err) => return bad(&state, &admin, err.to_string()),
    };
    let what = match kind.as_str() {
        "snapshot" => match snapshot::remove(&state.db, id) {
            Ok(Some(_)) => Some("Snapshot"),
            Ok(None) => None,
            Err(err) => return bad(&state, &admin, err.to_string()),
        },
        _ => match apply::remove(&state.db, id) {
            Ok(Some(_)) => Some("Backup"),
            Ok(None) => None,
            Err(err) => return bad(&state, &admin, err.to_string()),
        },
    };
    let Some(what) = what else {
        return bad(
            &state,
            &admin,
            format!("there is no backup #{id} on this machine"),
        );
    };
    crate::web::audit::record(
        &state.db,
        Some(admin.0.user.id),
        "backup.delete",
        &format!("#{id} ({})", kind),
    )
    .ok();
    Page(build(
        &state,
        &admin,
        None,
        Some(format!("{what} #{id} deleted.")),
    ))
    .into_response()
}
