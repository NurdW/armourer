//! The mods page: what is on the server, not what was asked for.
//!
//! Read-only on purpose. Writing to the rotation means writing a file the container
//! re-generates on every start, and a button that quietly does nothing is worse than no
//! button. See `docs/plans/2026-12-08-armourer.md`, Milestone 12.

use askama::Template;
use axum::extract::State;
use axum::response::{IntoResponse, Response};

use crate::mods::inventory;
use crate::web::AppState;
use crate::web::extract::Authed;
use crate::web::html::Page;
use crate::web::pages::chrome;

#[derive(Template)]
#[template(path = "mods.html")]
struct ModsPage {
    user: Option<crate::auth::users::User>,
    is_admin: bool,
    csrf: String,
    error: Option<String>,
    flash: Option<String>,
    plugins: Vec<PluginRow>,
    maps: Vec<MapRow>,
    rotation: Vec<String>,
    game_dir: String,
}

struct PluginRow {
    name: String,
    kind: &'static str,
    size_mib: String,
}

struct MapRow {
    name: String,
    size_mib: String,
    in_rotation: bool,
    request_id: Option<i64>,
    request_title: Option<String>,
}

fn mib(bytes: u64) -> String {
    // Maps are tens of megabytes; a raw byte count is unreadable and a float is noise.
    format!("{}", (bytes / (1024 * 1024)).max(1))
}

pub async fn page(State(state): State<AppState>, authed: Authed) -> Response {
    let plugins = inventory::plugins(&state.config.game_dir)
        .into_iter()
        .map(|plugin| PluginRow {
            name: plugin.name,
            kind: plugin.kind.label(),
            size_mib: mib(plugin.size_bytes),
        })
        .collect();
    let maps = inventory::maps_with_context(&state.db, &state.config.game_dir)
        .unwrap_or_default()
        .into_iter()
        .map(|map| MapRow {
            name: map.name,
            size_mib: mib(map.size_bytes),
            in_rotation: map.in_rotation,
            request_id: map.requested_by.as_ref().map(|request| request.id),
            request_title: map.requested_by.map(|request| request.title),
        })
        .collect();
    let (user, is_admin, csrf, error, flash) = chrome(Some(&authed));
    Page(ModsPage {
        user,
        is_admin,
        csrf,
        error,
        flash,
        rotation: inventory::rotation(&state.config.game_dir),
        game_dir: state.config.game_dir.display().to_string(),
        plugins,
        maps,
    })
    .into_response()
}
