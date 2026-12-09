//! The settings page: mostly a read-out of what armourer is doing, with five things you may
//! change without editing a file.
//!
//! Secrets are shown as `set` or `not set` and never as their value, not even masked
//! characters: a page that shows two characters of a password is a page someone screenshots.

use askama::Template;
use axum::extract::{Form, State};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::mods::settings::{self, Kind, Setting};
use crate::web::AppState;
use crate::web::audit;
use crate::web::extract::Admin;
use crate::web::html::Page;
use crate::web::pages::chrome;

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsPage {
    user: Option<crate::auth::users::User>,
    is_admin: bool,
    csrf: String,
    error: Option<String>,
    flash: Option<String>,
    fields: Vec<Field>,
    facts: Vec<(String, String)>,
    /// Where the editable values are written, so the page can say it out loud.
    file: String,
}

struct Field {
    key: &'static str,
    label: &'static str,
    hint: &'static str,
    value: String,
    /// Numbers get a number box, text gets a text box.
    numeric: bool,
}

fn build(
    state: &AppState,
    admin: &Admin,
    error: Option<String>,
    flash: Option<String>,
) -> SettingsPage {
    let (values, _) = settings::read(&state.config.game_dir).unwrap_or_default();
    let fields = settings::KEYS
        .iter()
        .map(|setting: &Setting| Field {
            key: setting.key,
            label: setting.label,
            hint: setting.hint,
            value: values.get(setting.key).cloned().unwrap_or_default(),
            numeric: matches!(setting.kind, Kind::Number { .. }),
        })
        .collect();

    // The read-only half: what armourer is actually pointed at. Secrets are reported as
    // present or absent, never as anything resembling the value.
    let config = &state.config;
    let set = |value: Option<&crate::error::SecretString>| {
        if value.is_some() {
            "set".to_string()
        } else {
            "not set".to_string()
        }
    };
    let facts = vec![
        ("Listening on", config.listen.to_string()),
        ("Public address", config.base_url.to_string()),
        ("Game folder", config.game_dir.display().to_string()),
        ("State folder", config.state_dir.display().to_string()),
        ("Data folder", config.data_dir.display().to_string()),
        ("Server unit", config.container_unit.clone()),
        ("Game address", config.resolve_game_addr().to_string()),
        ("Env file", config.env_file.display().to_string()),
        ("rcon password", set(config.rcon_password.as_ref())),
        (
            "Discord webhook",
            set(config.notify.discord_webhook.as_ref()),
        ),
        ("Steam web key", set(config.steam_web_api_key.as_ref())),
        ("Upload limit", format!("{} MiB", config.upload_limit_mb)),
        (
            "Apply wait",
            format!("{} seconds", config.apply_verify_secs),
        ),
        (
            "Snapshots",
            format!(
                "keep {keep}, up to {max} MiB each",
                keep = config.snapshot_keep,
                max = config.snapshot_max_mb
            ),
        ),
        (
            "Trusted proxies",
            if config.trusted_proxies.is_empty() {
                "none — the real visitor IP will be the proxy".to_string()
            } else {
                config
                    .trusted_proxies
                    .iter()
                    .map(|net| net.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            },
        ),
        ("Session length", format!("{} hours", config.session_hours)),
    ];

    let (user, is_admin, csrf, _, _) = chrome(Some(&admin.0));
    SettingsPage {
        user,
        is_admin,
        csrf,
        error,
        flash,
        fields,
        facts: facts
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect(),
        file: settings::path(&config.game_dir).display().to_string(),
    }
}

pub async fn page(State(state): State<AppState>, admin: Admin) -> Response {
    Page(build(&state, &admin, None, None)).into_response()
}

#[derive(Deserialize)]
pub struct EditForm {
    csrf: String,
    hostname: Option<String>,
    max_players: Option<String>,
    map_group: Option<String>,
    game_type: Option<String>,
    game_mode: Option<String>,
}

pub async fn edit(
    State(state): State<AppState>,
    admin: Admin,
    Form(form): Form<EditForm>,
) -> Response {
    if let Err(response) = admin.0.check_csrf(&form.csrf) {
        return response;
    }
    let sent = [
        ("hostname", form.hostname.as_deref()),
        ("max_players", form.max_players.as_deref()),
        ("map_group", form.map_group.as_deref()),
        ("game_type", form.game_type.as_deref()),
        ("game_mode", form.game_mode.as_deref()),
    ];
    let mut values = settings::Values::new();
    for (key, raw) in sent {
        let Some(setting) = settings::KEYS.iter().find(|setting| setting.key == key) else {
            continue;
        };
        let raw = raw.unwrap_or_default();
        if raw.trim().is_empty() {
            continue;
        }
        match settings::validate(*setting, raw) {
            Ok(value) => {
                values.insert(setting.key, value);
            }
            Err(err) => {
                let mut response =
                    Page(build(&state, &admin, Some(err.to_string()), None)).into_response();
                *response.status_mut() = axum::http::StatusCode::BAD_REQUEST;
                return response;
            }
        }
    }
    match settings::write(&state.config.game_dir, &values) {
        Ok(path) => {
            audit::record(
                &state.db,
                Some(admin.0.user.id),
                "settings.write",
                &format!(
                    "{} ({})",
                    path.display(),
                    values.keys().copied().collect::<Vec<_>>().join(", ")
                ),
            )
            .ok();
            Page(build(
                &state,
                &admin,
                None,
                Some(
                    "Saved. Most of these take effect the next time the server restarts."
                        .to_string(),
                ),
            ))
            .into_response()
        }
        Err(err) => {
            let mut response =
                Page(build(&state, &admin, Some(err.to_string()), None)).into_response();
            *response.status_mut() = axum::http::StatusCode::BAD_REQUEST;
            response
        }
    }
}
