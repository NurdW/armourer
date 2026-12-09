//! The front page: is the server up, who is on it, and what happened last.

use askama::Template;
use axum::extract::State;
use axum::response::IntoResponse;

use crate::auth::users::User;
use crate::game::Status;
use crate::game::proc::HostMetrics;
use crate::web::AppState;
use crate::web::audit;
use crate::web::extract::Authed;
use crate::web::html::{Fragment, Page};
use crate::web::pages::chrome;

#[derive(Template)]
#[template(path = "dashboard.html")]
struct Dashboard {
    user: Option<User>,
    is_admin: bool,
    csrf: String,
    error: Option<String>,
    flash: Option<String>,
    status: Status,
    metrics: HostMetrics,
    unit: String,
    unit_state: String,
    started_at: Option<String>,
    actions: Vec<(String, String, String, String)>,
}

#[derive(Template)]
#[template(path = "partials/status.html")]
struct StatusCard {
    status: Status,
    metrics: HostMetrics,
    unit_state: String,
    started_at: Option<String>,
}

pub async fn index(State(state): State<AppState>, authed: Authed) -> impl IntoResponse {
    let snap = state.cache.get().await;
    let actions = audit::recent(&state.db, 8).unwrap_or_default();
    let (user, is_admin, csrf, error, flash) = chrome(Some(&authed));
    Page(Dashboard {
        user,
        is_admin,
        csrf,
        error,
        flash,
        status: snap.status,
        metrics: snap.metrics,
        unit: snap.unit,
        unit_state: snap.unit_state,
        started_at: snap.started_at,
        actions,
    })
}

/// The part htmx re-fetches every few seconds, so the page does not need a full reload.
pub async fn status_partial(State(state): State<AppState>) -> impl IntoResponse {
    let snap = state.cache.get().await;
    Fragment(StatusCard {
        status: snap.status,
        metrics: snap.metrics,
        unit_state: snap.unit_state,
        started_at: snap.started_at,
    })
}
