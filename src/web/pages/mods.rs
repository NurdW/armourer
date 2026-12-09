//! The mods page: what is on the server, not what was asked for.
//!
//! Read-only on purpose. Writing to the rotation means writing a file the container
//! re-generates on every start, and a button that quietly does nothing is worse than no
//! button. See `docs/plans/2026-12-08-armourer.md`, Milestone 12.

use askama::Template;
use axum::extract::{Form, State};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::mods::{inventory, rotation};
use crate::web::AppState;
use crate::web::audit;
use crate::web::extract::{Admin, Authed};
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
    /// The rotation as text, for admins only. `None` means no editor on the page.
    editor_text: Option<String>,
    /// Where that text came from, so "saving this does what" is not a guess. Empty when the
    /// editor is not on the page.
    editor_source: String,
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
    render(&state, &authed, None, None)
}

/// The page itself, with whatever message the caller wants shown at the top.
fn render(
    state: &AppState,
    authed: &Authed,
    error: Option<String>,
    flash: Option<String>,
) -> Response {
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
    let (user, is_admin, csrf, _, _) = chrome(Some(authed));
    // Only admins get the editor; everyone else reads the same list.
    let editor = is_admin.then(|| rotation_editor(&state.config.game_dir));
    Page(ModsPage {
        user,
        is_admin,
        csrf,
        error,
        flash,
        rotation: inventory::rotation(&state.config.game_dir),
        game_dir: state.config.game_dir.display().to_string(),
        editor_text: editor.as_ref().map(|(_, text, _)| text.clone()),
        editor_source: editor
            .as_ref()
            .map(|(_, _, source)| (*source).to_string())
            .unwrap_or_default(),
        plugins,
        maps,
    })
    .into_response()
}

/// The rotation as the file would look, plus where it came from.
fn rotation_editor(game_dir: &std::path::Path) -> (Vec<String>, String, &'static str) {
    let read = rotation::read(game_dir);
    let text = read.maps.iter().map(|map| format!("map {map}\n")).collect();
    (read.maps, text, read.source.label())
}

/// Save the rotation. This writes the host file the container prefers and leaves the live
/// `csgo/cfg/maplist.cfg` alone, because the container regenerates that one.
#[derive(Deserialize)]
pub struct SaveRotation {
    rotation: String,
}

/// Save the rotation. This writes the host file the container prefers and leaves the live
/// `csgo/cfg/maplist.cfg` alone, because the container regenerates that one on every start.
pub async fn save_rotation(
    State(state): State<AppState>,
    admin: Admin,
    Form(form): Form<SaveRotation>,
) -> crate::error::Result<Response> {
    let bad = |problem: String| Ok(render(&state, &admin.0, Some(problem), None));
    let maps = match rotation::validate(&form.rotation) {
        Ok(maps) => maps,
        Err(problem) => return bad(format!("the rotation was not saved: {problem}")),
    };
    let installed: Vec<String> = crate::mods::maps::installed(&state.config.game_dir)
        .unwrap_or_default()
        .into_iter()
        .map(|map| map.name)
        .collect();
    let missing: Vec<&str> = maps
        .iter()
        .filter(|map| !installed.contains(map))
        .map(String::as_str)
        .collect();
    let file = match rotation::write(&state.config.game_dir, &maps) {
        Ok(file) => file,
        Err(problem) => return bad(format!("the rotation was not saved: {problem}")),
    };
    audit::record(
        &state.db,
        Some(admin.0.user.id),
        "rotation.save",
        &format!(
            "wrote {} map(s) to {}: {}",
            maps.len(),
            file.display(),
            maps.join(" ")
        ),
    )?;
    state.notify.send(
        "rotation.saved",
        format!(
            "{} · rotation is now {} map(s): {}",
            admin.0.user.username,
            maps.len(),
            maps.join(" ")
        ),
    );
    let mut note = format!(
        "Saved {} map(s). The server picks this up on its next restart.",
        maps.len()
    );
    if !missing.is_empty() {
        note.push_str(&format!(
            " Not installed yet, so they will be skipped until they are: {}.",
            missing.join(", ")
        ));
    }
    Ok(render(&state, &admin.0, None, Some(note)))
}
