//! The in-game admin list page. Separate from armourer's own accounts on purpose: a website
//! login is not a game privilege, and the two lists must never be joined by a shortcut.
//!
//! Every change is shown as the file it will produce before it is written, because this file
//! is read by SourceMod and a stray brace locks everybody out.

use askama::Template;
use axum::extract::{Form, State};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::game::rcon;
use crate::mods::sourcemod_admins::{self, Admins};
use crate::web::AppState;
use crate::web::audit;
use crate::web::extract::Admin;
use crate::web::html::Page;
use crate::web::pages::chrome;

#[derive(Template)]
#[template(path = "admins.html")]
struct AdminsPage {
    user: Option<crate::auth::users::User>,
    is_admin: bool,
    csrf: String,
    error: Option<String>,
    flash: Option<String>,
    entries: Vec<Row>,
    /// The file as it would be written, shown whenever a change is waiting on a second click.
    /// Empty when nothing is pending; the template only shows it in that branch.
    preview: String,
    file: String,
    /// What the pending change is, echoed back into the confirm form.
    pending: Option<Pending>,
    warning: &'static str,
}

struct Row {
    steam_id: String,
    name: String,
    flags: String,
}

#[derive(Deserialize)]
struct Pending {
    action: String,
    steam_id: String,
    name: String,
    flags: String,
}

fn build(
    state: &AppState,
    admin: &Admin,
    error: Option<String>,
    flash: Option<String>,
    admins: &Admins,
    pending: Option<Pending>,
) -> AdminsPage {
    let (user, is_admin, csrf, _, _) = chrome(Some(&admin.0));
    AdminsPage {
        user,
        is_admin,
        csrf,
        error,
        flash,
        entries: admins
            .entries
            .iter()
            .map(|entry| Row {
                steam_id: entry.steam_id.clone(),
                name: entry.name.clone(),
                flags: entry.flags.clone(),
            })
            .collect(),
        preview: if pending.is_some() {
            sourcemod_admins::render(admins)
        } else {
            String::new()
        },
        file: sourcemod_admins::path(&state.config.game_dir)
            .display()
            .to_string(),
        pending,
        warning: "This writes SourceMod's file (picked up now) and the host config copy that a \
                  container can prefer over CSGO_ADMINS, so the change survives a restart. A \
                  container that does not know about that host file will rebuild this one from \
                  CSGO_ADMINS next time it starts.",
    }
}

fn bad(state: &AppState, admin: &Admin, message: String, admins: &Admins) -> Response {
    let mut response = Page(build(state, admin, Some(message), None, admins, None)).into_response();
    *response.status_mut() = axum::http::StatusCode::BAD_REQUEST;
    response
}

pub async fn page(State(state): State<AppState>, admin: Admin) -> Response {
    let admins = sourcemod_admins::read(&state.config.game_dir).unwrap_or_default();
    Page(build(&state, &admin, None, None, &admins, None)).into_response()
}

#[derive(Deserialize)]
pub struct AddForm {
    csrf: String,
    steam_id: String,
    name: String,
    flags: String,
    /// Absent means "show me the file first"; `1` means write it.
    confirm: Option<String>,
}

pub async fn add(
    State(state): State<AppState>,
    admin: Admin,
    Form(form): Form<AddForm>,
) -> Response {
    if let Err(response) = admin.0.check_csrf(&form.csrf) {
        return response;
    }
    let mut admins = sourcemod_admins::read(&state.config.game_dir).unwrap_or_default();
    if let Err(err) = sourcemod_admins::add(&mut admins, &form.steam_id, &form.name, &form.flags) {
        return bad(&state, &admin, err.to_string(), &admins);
    }
    if form.confirm.is_none() {
        // Show the file before writing it. This file locks people out when it is wrong.
        let pending = Pending {
            action: "add".to_string(),
            steam_id: form.steam_id.clone(),
            name: form.name.clone(),
            flags: form.flags.clone(),
        };
        return Page(build(
            &state,
            &admin,
            None,
            Some("Check the file below, then confirm.".to_string()),
            &admins,
            Some(pending),
        ))
        .into_response();
    }
    commit(&state, &admin, admins, "add", &form.steam_id).await
}

#[derive(Deserialize)]
pub struct RemoveForm {
    csrf: String,
    steam_id: String,
    confirm: Option<String>,
}

pub async fn remove(
    State(state): State<AppState>,
    admin: Admin,
    Form(form): Form<RemoveForm>,
) -> Response {
    if let Err(response) = admin.0.check_csrf(&form.csrf) {
        return response;
    }
    let mut admins = sourcemod_admins::read(&state.config.game_dir).unwrap_or_default();
    if let Err(err) = sourcemod_admins::remove(&mut admins, &form.steam_id) {
        return bad(&state, &admin, err.to_string(), &admins);
    }
    if form.confirm.is_none() {
        let pending = Pending {
            action: "remove".to_string(),
            steam_id: form.steam_id.clone(),
            name: String::new(),
            flags: String::new(),
        };
        return Page(build(
            &state,
            &admin,
            None,
            Some("Check the file below, then confirm.".to_string()),
            &admins,
            Some(pending),
        ))
        .into_response();
    }
    commit(&state, &admin, admins, "remove", &form.steam_id).await
}

/// Write the file, tell SourceMod, and say honestly whether it took effect now or later.
async fn commit(
    state: &AppState,
    admin: &Admin,
    admins: Admins,
    action: &str,
    steam_id: &str,
) -> Response {
    let written = match sourcemod_admins::write(&state.config.game_dir, &admins) {
        Ok(written) => written,
        Err(err) => return bad(state, admin, err.to_string(), &admins),
    };
    audit::record(
        &state.db,
        Some(admin.0.user.id),
        &format!("admins.{action}"),
        &format!(
            "{steam_id} ({}{})",
            written.live.display(),
            match written.durable.as_ref() {
                Some(host) => format!(" and {}", host.display()),
                None => String::new(),
            }
        ),
    )
    .ok();
    state.notify.send(
        "admins.changed",
        format!(
            "{} {steam_id} from the in-game admin list",
            if action == "add" { "added" } else { "removed" }
        ),
    );

    let rehash = match state.config.rcon_password.as_ref() {
        Some(password) => {
            let addr = state.config.resolve_game_addr();
            rcon::run(addr, password.expose(), "sm_rehash admins.cfg")
                .await
                .is_ok()
        }
        None => false,
    };
    let mut flash = if rehash {
        "Saved, and SourceMod has picked it up.".to_string()
    } else {
        "Saved. I could not tell SourceMod to reload, so it takes effect the next time the \
         server restarts."
            .to_string()
    };
    // Say out loud whether this survives a restart: a container that rebuilds admins.cfg from
    // its own settings would quietly undo the edit.
    let survival = match (&written.durable, &written.durable_problem) {
        (Some(_), _) => " It is also in the host config file, so a restart keeps it.".to_string(),
        (None, Some(problem)) => {
            format!(" I could not write the host copy that makes it survive a restart — {problem}")
        }
        (None, None) => String::new(),
    };
    flash.push_str(&survival);
    let after = sourcemod_admins::read(&state.config.game_dir).unwrap_or_default();
    Page(build(state, admin, None, Some(flash), &after, None)).into_response()
}
