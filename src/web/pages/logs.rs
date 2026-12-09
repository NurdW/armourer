//! The server log: the last few hundred lines, then a live tail.

use askama::Template;
use axum::extract::{Query, State};
use axum::http::{HeaderName, HeaderValue};
use axum::response::AppendHeaders;
use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use serde::Deserialize;
use std::convert::Infallible;
use std::str::FromStr;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;

use crate::auth::users::User;
use crate::game::logs;
use crate::web::AppState;
use crate::web::extract::Authed;
use crate::web::html::Page;
use crate::web::pages::chrome;

const TAIL_LINES: u32 = 300;

#[derive(Template)]
#[template(path = "logs.html")]
struct LogsPage {
    user: Option<User>,
    is_admin: bool,
    csrf: String,
    error: Option<String>,
    flash: Option<String>,
    unit: String,
    lines: Vec<String>,
}

#[derive(Deserialize)]
pub struct FollowQuery {
    follow: Option<String>,
}

pub async fn page(
    State(state): State<AppState>,
    authed: Authed,
    Query(query): Query<FollowQuery>,
) -> impl IntoResponse {
    let unit = state.config.container_unit.clone();
    let following = query.follow.as_deref() == Some("1");
    let (lines, error) = match logs::recent(&unit, TAIL_LINES) {
        Ok(lines) => (lines, None),
        Err(err) => (Vec::new(), Some(err.to_string())),
    };
    let (user, is_admin, csrf, _, _) = chrome(Some(&authed));
    Page(LogsPage {
        user,
        is_admin,
        csrf,
        error,
        flash: following.then_some("Following — new lines appear below.".to_string()),
        unit,
        lines,
    })
}

/// New log lines as they happen.
///
/// A browser opens this with `EventSource`, which sends cookies on its own and reconnects by
/// itself if the line goes quiet, so it needs no CSRF token and no htmx extension.
/// Headers that make a proxy pass the stream through instead of buffering it. Caddy will
/// do the right thing on its own for `text/event-stream`, but "we hope the proxy guessed"
/// is not a good reason for the log page to sit blank.
pub const SSE_HEADERS: [(&str, &str); 3] = [
    ("cache-control", "no-store"),
    ("x-accel-buffering", "no"),
    ("connection", "keep-alive"),
];

pub async fn stream(State(state): State<AppState>, _authed: Authed) -> impl IntoResponse {
    let unit = state.config.container_unit.clone();
    let (tx, rx) = tokio::sync::mpsc::channel::<String>(64);

    tokio::spawn(async move {
        let mut child = match logs::follow(&unit) {
            Ok(child) => child,
            Err(err) => {
                let _ = tx.send(format!("cannot follow the log: {err}")).await;
                return;
            }
        };
        if let Some(stdout) = child.stdout.take() {
            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                // A broken pipe here just means the browser closed the tab.
                if tx.send(line).await.is_err() {
                    break;
                }
            }
        }
        let _ = child.kill().await;
    });

    let lines =
        ReceiverStream::new(rx).map(|line| Ok::<_, Infallible>(Event::default().data(line)));
    let headers: Vec<(HeaderName, HeaderValue)> = SSE_HEADERS
        .iter()
        .filter_map(|(name, value)| {
            Some((
                HeaderName::from_str(name).ok()?,
                HeaderValue::from_str(value).ok()?,
            ))
        })
        .collect();
    (
        AppendHeaders(headers),
        Sse::new(lines).keep_alive(KeepAlive::default()),
    )
}
