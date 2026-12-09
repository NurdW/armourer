//! Who is on the server right now, and what an admin can do about them.

use askama::Template;
use axum::extract::{Form, State};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::auth::users::{User, is_valid_steamid};
use crate::game::Player;
use crate::game::rcon;
use crate::web::AppState;
use crate::web::audit;
use crate::web::extract::{Admin, Authed};
use crate::web::html::Page;
use crate::web::pages::chrome;

#[derive(Template)]
#[template(path = "players.html")]
struct PlayersPage {
    user: Option<User>,
    is_admin: bool,
    csrf: String,
    error: Option<String>,
    flash: Option<String>,
    players: Vec<Player>,
    max_players: u8,
    up: bool,
    map: String,
}

#[derive(Deserialize)]
pub struct ActionForm {
    csrf: String,
    action: String,
    steamid: String,
}

pub async fn page(State(state): State<AppState>, authed: Authed) -> impl IntoResponse {
    let snap = state.cache.get().await;
    let (user, is_admin, csrf, error, flash) = chrome(Some(&authed));
    Page(PlayersPage {
        user,
        is_admin,
        csrf,
        error,
        flash,
        players: snap.status.players,
        max_players: snap.status.max_players,
        up: snap.status.up,
        map: snap.status.map,
    })
}

pub async fn action(
    State(state): State<AppState>,
    admin: Admin,
    Form(form): Form<ActionForm>,
) -> Response {
    let render = |error: Option<String>, flash: Option<String>| {
        let (user, is_admin, csrf, _, _) = chrome(Some(&admin.0));
        Page(PlayersPage {
            user,
            is_admin,
            csrf,
            error,
            flash,
            players: Vec::new(),
            max_players: 0,
            up: false,
            map: String::new(),
        })
    };

    if let Err(response) = admin.0.check_csrf(&form.csrf) {
        return response;
    }
    // The steamid goes straight into an rcon command, so it is checked as strictly as a
    // filename would be: no spaces, no semicolons, no quoting tricks.
    if !is_valid_steamid(&form.steamid) {
        return render(Some("That is not a SteamID.".to_string()), None).into_response();
    }
    let command = match form.action.as_str() {
        "kick" => format!("sm_kick {}", form.steamid),
        "ban" => format!("sm_ban {}", form.steamid),
        _ => {
            return render(Some("I do not know that action.".to_string()), None).into_response();
        }
    };

    let Some(password) = state.config.rcon_password.as_ref() else {
        return render(
            Some(
                "There is no rcon password in the config, so I cannot talk to the server."
                    .to_string(),
            ),
            None,
        )
        .into_response();
    };
    let addr = state.config.resolve_game_addr();
    match rcon::run(addr, password.expose(), &command).await {
        Ok(reply) => {
            audit::record(
                &state.db,
                Some(&admin.0.user.username),
                &format!("player.{}", form.action),
                &format!("{} — {}", form.steamid, reply.trim()),
            )
            .ok();
            let page = render(None, Some(format!("The server said: {}", reply.trim())));
            page.into_response()
        }
        Err(err) => {
            render(Some(format!("Could not reach the server: {err}")), None).into_response()
        }
    }
}
