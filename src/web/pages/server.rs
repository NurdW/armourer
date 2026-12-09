//! Start, stop and restart the server — the only page that changes anything outside the
//! database, which is why it is admin-only and writes to the audit log.

use askama::Template;
use axum::extract::{Form, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use serde::Deserialize;

use crate::auth::users::User;
use crate::web::AppState;
use crate::web::audit;
use crate::web::extract::Admin;
use crate::web::html::Page;
use crate::web::pages::chrome;

#[derive(Template)]
#[template(path = "server.html")]
struct ServerPage {
    user: Option<User>,
    is_admin: bool,
    csrf: String,
    error: Option<String>,
    flash: Option<String>,
    unit: String,
    unit_state: String,
    started_at: Option<String>,
    actions: Vec<(String, String, String, String)>,
}

#[derive(Deserialize)]
pub struct ControlForm {
    csrf: String,
    action: String,
}

pub async fn page(State(state): State<AppState>, admin: Admin) -> impl IntoResponse {
    let unit = state.config.container_unit.clone();
    let (unit_state, started_at) = describe(&state).await;
    let (user, is_admin, csrf, error, flash) = chrome(Some(&admin.0));
    Page(ServerPage {
        user,
        is_admin,
        csrf,
        error,
        flash,
        unit,
        unit_state,
        started_at,
        actions: audit::recent(&state.db, 15).unwrap_or_default(),
    })
}

async fn describe(state: &AppState) -> (String, Option<String>) {
    let control = state.control.clone();
    // systemd calls are blocking process spawns; keep them off the async runtime's threads.
    let (state_text, started) = tokio::task::spawn_blocking(move || {
        let state = control
            .is_active()
            .map(|s| s.label())
            .unwrap_or_else(|e| format!("unknown — {e}"));
        let started = control.started_at().ok().flatten();
        (state, started)
    })
    .await
    .unwrap_or_else(|_| ("unknown".into(), None));
    (state_text, started)
}

pub async fn control(
    State(state): State<AppState>,
    admin: Admin,
    Form(form): Form<ControlForm>,
) -> Response {
    if let Err(response) = admin.0.check_csrf(&form.csrf) {
        return response;
    }
    let verb = form.action.as_str();
    if !matches!(verb, "start" | "stop" | "restart") {
        return (StatusCode::BAD_REQUEST, Html("<h1>Unknown action</h1>")).into_response();
    }
    // One operation at a time: a restart that starts while another restart is still running
    // tells nobody anything useful.
    let guard = match state.control_busy.try_lock() {
        Ok(guard) => guard,
        Err(_) => {
            let (unit_state, started_at) = describe(&state).await;
            let mut response = Page(ServerPage {
                user: Some(admin.0.user.clone()),
                is_admin: true,
                csrf: admin.0.csrf.clone(),
                error: None,
                flash: Some("Someone else is already doing something to the server.".into()),
                unit: state.config.container_unit.clone(),
                unit_state,
                started_at,
                actions: audit::recent(&state.db, 15).unwrap_or_default(),
            })
            .into_response();
            *response.status_mut() = StatusCode::CONFLICT;
            return response;
        }
    };

    let control = state.control.clone();
    let verb_for_message = verb.to_string();
    let verb_in_task = verb.to_string();
    let outcome = tokio::task::spawn_blocking(move || match verb_in_task.as_str() {
        "start" => control.start().map(|()| "started".to_string()),
        "stop" => control.stop().map(|()| "stopped".to_string()),
        _ => control.restart().map(|()| "restarted".to_string()),
    })
    .await;

    drop(guard);
    let (word, detail) = match outcome {
        Ok(Ok(done)) => ("ok", format!("{verb_for_message} — {done}")),
        Ok(Err(err)) => ("error", format!("{verb_for_message} failed — {err}")),
        Err(_) => ("error", format!("{verb_for_message} did not finish")),
    };
    audit::record(
        &state.db,
        Some(admin.0.user.id),
        &format!("server.{verb}"),
        &detail,
    )
    .ok();
    tracing::info!(actor = %admin.0.user.username, %verb, %detail, "server control");
    state.notify.send(
        "server.control",
        crate::notify::describe_control(&admin.0.user.username, verb, &detail),
    );

    let (unit_state, started_at) = describe(&state).await;
    let message = if word == "ok" { detail } else { detail.clone() };
    let (user, is_admin, csrf, _, _) = chrome(Some(&admin.0));
    let (error, flash) = if word == "ok" {
        (None, Some(message))
    } else {
        (Some(message), None)
    };
    Page(ServerPage {
        user,
        is_admin,
        csrf,
        error,
        flash,
        unit: state.config.container_unit.clone(),
        unit_state,
        started_at,
        actions: audit::recent(&state.db, 15).unwrap_or_default(),
    })
    .into_response()
}
