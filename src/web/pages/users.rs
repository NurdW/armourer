//! The people with accounts: make invites, change a password, change a role.
//!
//! There is no self-service reset anywhere in this app, because nothing here can prove who
//! you are. An admin generates a temporary password and reads it out to you.

use askama::Template;
use axum::extract::{Form, State};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::auth::users::Role;
use crate::auth::{invites, sessions, users};
use crate::db::ids;
use crate::web::AppState;
use crate::web::audit;
use crate::web::extract::Admin;
use crate::web::html::Page;
use crate::web::pages::chrome;

#[derive(Template)]
#[template(path = "users.html")]
struct UsersPage {
    user: Option<crate::auth::users::User>,
    is_admin: bool,
    csrf: String,
    error: Option<String>,
    flash: Option<String>,
    rows: Vec<Row>,
    invites: Vec<(String, String)>,
}

/// What the table shows. `sessions` is how many browsers are signed in as this person.
struct Row {
    id: i64,
    username: String,
    display_name: String,
    role: String,
    disabled: bool,
    sessions: i64,
}

#[derive(Deserialize)]
pub struct InviteForm {
    csrf: String,
    days: Option<u32>,
}

#[derive(Deserialize)]
pub struct UserForm {
    csrf: String,
    user_id: i64,
    value: Option<String>,
}

pub async fn page(State(state): State<AppState>, admin: Admin) -> impl IntoResponse {
    Page(build(&state, &admin, None, None).await)
}

async fn build(
    state: &AppState,
    admin: &Admin,
    error: Option<String>,
    flash: Option<String>,
) -> UsersPage {
    let mut rows = Vec::new();
    for user in users::list(&state.db).unwrap_or_default() {
        rows.push(Row {
            sessions: sessions::count_for(&state.db, user.id).unwrap_or(0),
            id: user.id,
            username: user.username,
            display_name: user.display_name,
            role: user.role.as_str().to_string(),
            disabled: user.disabled,
        });
    }
    let invites = invites::list_unused(&state.db)
        .unwrap_or_default()
        .into_iter()
        .map(|(_, created, expires)| (created, expires))
        .collect();
    let (user, is_admin, csrf, _, _) = chrome(Some(&admin.0));
    UsersPage {
        user,
        is_admin,
        csrf,
        error,
        flash,
        rows,
        invites,
    }
}

pub async fn invite(
    State(state): State<AppState>,
    admin: Admin,
    Form(form): Form<InviteForm>,
) -> Response {
    if let Err(response) = admin.0.check_csrf(&form.csrf) {
        return response;
    }
    let days = form.days.unwrap_or(state.config.invite_days).clamp(1, 365);
    match invites::create(&state.db, admin.0.user.id, days) {
        Ok(invite) => {
            audit::record(
                &state.db,
                Some(&admin.0.user.username),
                "invite.create",
                &format!("valid {days} days"),
            )
            .ok();
            // Shown exactly once, here. The database only keeps a hash, so if this page is
            // closed without copying it, the code is gone and you make another.
            let flash = format!(
                "Invite code (works for {days} days, one person only): {}",
                invite.code
            );
            Page(build(&state, &admin, None, Some(flash)).await).into_response()
        }
        Err(err) => Page(build(&state, &admin, Some(err.to_string()), None).await).into_response(),
    }
}

pub async fn password(
    State(state): State<AppState>,
    admin: Admin,
    Form(form): Form<UserForm>,
) -> Response {
    if let Err(response) = admin.0.check_csrf(&form.csrf) {
        return response;
    }
    let Some(target) = users::by_id(&state.db, form.user_id).unwrap_or(None) else {
        return Page(build(&state, &admin, Some("No such user.".into()), None).await)
            .into_response();
    };
    // An admin may set a known password with `value`; otherwise we make a temporary one.
    let (password, temporary) = match form.value.filter(|v| !v.is_empty()) {
        Some(chosen) => (chosen, false),
        None => (ids::random_password(), true),
    };
    match users::set_password(&state.db, target.id, &password) {
        Ok(()) => {
            audit::record(
                &state.db,
                Some(&admin.0.user.username),
                "user.password",
                &format!(
                    "{} ({})",
                    target.username,
                    if temporary { "temporary" } else { "set" }
                ),
            )
            .ok();
            let flash = if temporary {
                format!(
                    "{}'s new password is {password} — tell them to change it after signing in.",
                    target.display_name
                )
            } else {
                format!("{}'s password was set.", target.display_name)
            };
            Page(build(&state, &admin, None, Some(flash)).await).into_response()
        }
        Err(err) => Page(build(&state, &admin, Some(err.to_string()), None).await).into_response(),
    }
}

pub async fn role(
    State(state): State<AppState>,
    admin: Admin,
    Form(form): Form<UserForm>,
) -> Response {
    if let Err(response) = admin.0.check_csrf(&form.csrf) {
        return response;
    }
    let role = match form.value.as_deref().map(Role::parse) {
        Some(Ok(role)) => role,
        _ => {
            return Page(
                build(
                    &state,
                    &admin,
                    Some("Role must be admin or player.".into()),
                    None,
                )
                .await,
            )
            .into_response();
        }
    };
    match users::set_role(&state.db, form.user_id, role) {
        Ok(()) => {
            audit::record(
                &state.db,
                Some(&admin.0.user.username),
                "user.role",
                &format!("user {} is now {}", form.user_id, role.as_str()),
            )
            .ok();
            Page(build(&state, &admin, None, Some("Role updated.".into())).await).into_response()
        }
        Err(err) => Page(build(&state, &admin, Some(err.to_string()), None).await).into_response(),
    }
}

pub async fn disable(
    State(state): State<AppState>,
    admin: Admin,
    Form(form): Form<UserForm>,
) -> Response {
    if let Err(response) = admin.0.check_csrf(&form.csrf) {
        return response;
    }
    let disable = form.value.as_deref() != Some("0");
    match users::set_disabled(&state.db, form.user_id, disable) {
        Ok(()) => {
            audit::record(
                &state.db,
                Some(&admin.0.user.username),
                if disable {
                    "user.disable"
                } else {
                    "user.enable"
                },
                &format!("user {}", form.user_id),
            )
            .ok();
            let word = if disable { "disabled" } else { "enabled" };
            Page(build(&state, &admin, None, Some(format!("User {word}."))).await).into_response()
        }
        Err(err) => Page(build(&state, &admin, Some(err.to_string()), None).await).into_response(),
    }
}
