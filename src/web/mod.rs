//! The web server: state, router and the middleware that decides who you are.

pub mod audit;
pub mod cookies;
pub mod extract;
pub mod headers;
pub mod html;
pub mod limiter;
pub mod pages;
pub mod waiter;

use std::sync::Arc;

use axum::Router;
use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::Html;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};

use crate::auth::sessions;
use crate::config::Config;
use crate::db::Db;
use crate::game::control::Control;
use crate::game::poller::StatusCache;
use crate::notify::Notifier;
use crate::web::extract::Authed;
use crate::web::limiter::LoginAttempts;

/// Everything a handler might need. Cheap to clone: it is all `Arc`s.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: Arc<Db>,
    pub cache: StatusCache,
    pub control: Arc<Control>,
    pub attempts: Arc<LoginAttempts>,
    /// Discord, if configured. Cheap to clone and never blocks a request.
    pub notify: Notifier,
    /// Held for the length of a start/stop/restart. Two admins pressing buttons at the same
    /// time would otherwise queue up confusingly behind each other.
    pub control_busy: Arc<tokio::sync::Mutex<()>>,
}

/// Look up the session cookie once per request and hand the person to the handlers.
///
/// Deliberately not a `Session<T>` extractor: with the person already in the request
/// extensions, a handler that wants them just asks for `Authed` and the compiler decides
/// whether the page is protected.
async fn attach_session(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    if let Some(token) = extract::session_token(req.headers()) {
        let session = sessions::lookup(&state.db, &token).ok().flatten();
        if let Some(session) = session {
            // An active browser is not logged out mid-match.
            let _ = sessions::touch(&state.db, &token, state.config.session_hours);
            req.extensions_mut().insert(Authed {
                user: session.user,
                csrf: session.csrf,
                token,
            });
        }
    }
    next.run(req).await
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(pages::dashboard::index))
        .route("/partial/status", get(pages::dashboard::status_partial))
        .route(
            "/login",
            get(pages::auth::login_get).post(pages::auth::login_post),
        )
        .route(
            "/register",
            get(pages::auth::register_get).post(pages::auth::register_post),
        )
        .route("/logout", post(pages::auth::logout))
        .route(
            "/server",
            get(pages::server::page).post(pages::server::control),
        )
        .route("/logs", get(pages::logs::page))
        .route("/logs/stream", get(pages::logs::stream))
        .route(
            "/players",
            get(pages::players::page).post(pages::players::action),
        )
        .route("/admins", get(pages::admins::page))
        .route("/admins/add", post(pages::admins::add))
        .route("/admins/remove", post(pages::admins::remove))
        .route("/mods", get(pages::mods::page))
        .route("/mods/rotation", post(pages::mods::save_rotation))
        .route("/settings", get(pages::settings::page))
        .route("/settings", post(pages::settings::edit))
        .route("/notes", get(pages::notes::page))
        .route("/notes/new", post(pages::notes::create))
        .route("/notes/{id}/edit", post(pages::notes::edit))
        .route("/notes/{id}/pin", post(pages::notes::pin))
        .route("/notes/{id}/delete", post(pages::notes::remove))
        .route("/backups", get(pages::backups::page))
        .route("/backups/{id}/restore", post(pages::backups::restore))
        .route("/backups/{id}/delete", post(pages::backups::delete))
        .route("/users", get(pages::users::page))
        .route("/users/invite", post(pages::users::invite))
        .route("/users/password", post(pages::users::password))
        .route("/users/role", post(pages::users::role))
        .route("/users/disable", post(pages::users::disable))
        .route("/requests", get(pages::requests::list))
        .route(
            "/requests/new",
            get(pages::requests::new_get).post(pages::requests::new_post),
        )
        .route("/requests/{id}", get(pages::requests::detail))
        .route("/requests/{id}/vote", post(pages::requests::vote))
        .route("/requests/{id}/comment", post(pages::requests::comment))
        .route("/requests/{id}/withdraw", post(pages::requests::withdraw))
        .route("/requests/{id}/decide", post(pages::requests::decide))
        .route("/requests/{id}/stage", post(pages::apply::stage_now))
        .route("/requests/{id}/apply", post(pages::apply::apply_now))
        .route("/requests/{id}/rollback", post(pages::apply::rollback))
        .route("/requests/{id}/wait-empty", post(pages::apply::wait_empty))
        .route(
            "/requests/{id}/cancel-wait",
            post(pages::apply::cancel_wait),
        )
        // An upload gets its own body limit: it is the one place a big body is expected, and
        // it is refused before the body is read rather than after.
        .merge(
            Router::new()
                .route("/requests/{id}/upload", post(pages::upload::upload))
                // The upload page counts the bytes itself and stops as soon as it is over
                // the limit, so axum's blanket 2 MB cap is lifted here and the real limit is
                // the one in the config. Axum's own limit would answer first with a generic
                // "bad upload" error instead of "that file is too big".
                .layer(axum::extract::DefaultBodyLimit::max(usize::MAX)),
        )
        .route("/static/{*name}", get(static_asset))
        // The one page that needs no session: `arm doctor` uses it to prove the proxy path,
        // and it says nothing beyond "I am armourer and this is what I think you are".
        .route("/healthz", get(healthz))
        .layer(middleware::from_fn(headers::set_headers))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            attach_session,
        ))
        .with_state(state)
}

/// What armourer thinks of a request: how it arrived and who it came from.
///
/// `arm doctor` fetches this through the public address, which is the only way to find out
/// that a proxy is not forwarding `X-Forwarded-Proto` — a mistake that otherwise shows up as
/// "cookies keep disappearing" weeks later.
async fn healthz(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    peer: Option<axum::extract::Extension<ConnectInfo<std::net::SocketAddr>>>,
) -> String {
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("http")
        .to_string();
    // `Option` because a test server hands requests straight to the router and has no peer
    // address to report.
    let peer = peer.map(|axum::extract::Extension(ConnectInfo(addr))| addr);
    let ip = extract::client_ip(&state.config.trusted_proxies, &headers, peer);
    format!("armourer ok proto={proto} ip={ip}\n")
}

/// The static files compiled into the binary, with their sizes. For `arm doctor`.
pub fn embedded_assets() -> Vec<(&'static str, usize)> {
    vec![
        ("app.css", include_str!("../../static/app.css").len()),
        (
            "htmx.min.js",
            include_str!("../../static/htmx.min.js").len(),
        ),
        (
            "log-tail.js",
            include_str!("../../static/log-tail.js").len(),
        ),
        ("confirm.js", include_str!("../../static/confirm.js").len()),
    ]
}

/// Serve forever. Called by `arm serve`.
pub async fn serve(state: AppState) -> crate::error::Result<()> {
    let addr = state.config.listen;
    let listener = tokio::net::TcpListener::bind(addr).await.map_err(|e| {
        crate::error::Error::Internal(format!(
            "cannot listen on {addr}: {e} — is another armourer already running, or is the \
             port taken?"
        ))
    })?;
    tracing::info!(%addr, "armourer is listening");
    axum::serve(
        listener,
        router(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await
    .map_err(|e| crate::error::Error::Internal(format!("web server stopped: {e}")))
}

/// How an error looks in a browser.
///
/// The rule: anything the user caused gets explained, anything we caused gets a shrug on
/// screen and the real detail in the log. Error text we wrote is safe to show; a raw
/// `rusqlite` message is not.
impl IntoResponse for crate::error::Error {
    fn into_response(self) -> Response {
        use crate::error::Error;
        match self {
            Error::Invalid(message) => (
                StatusCode::BAD_REQUEST,
                Html(format!("<h1>Check that</h1><p>{message}</p>")),
            )
                .into_response(),
            Error::Permission(message) => (
                StatusCode::FORBIDDEN,
                Html(format!("<h1>Not allowed</h1><p>{message}</p>")),
            )
                .into_response(),
            other => {
                tracing::error!(error = %other, "request failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(
                        "<h1>Something broke on our side</h1><p>Try again in a moment. If it                          keeps happening, tell an admin what you were doing.</p>",
                    ),
                )
                    .into_response()
            }
        }
    }
}

/// The two static files, compiled into the binary.
///
/// There are exactly two of them and this removes a whole class of "the service cannot find
/// its CSS" problems: no install path to configure, no working directory to get wrong.
async fn static_asset(Path(name): Path<String>) -> impl IntoResponse {
    let (body, content_type) = match name.as_str() {
        "app.css" => (
            include_str!("../../static/app.css"),
            "text/css; charset=utf-8",
        ),
        "htmx.min.js" => (
            include_str!("../../static/htmx.min.js"),
            "text/javascript; charset=utf-8",
        ),
        "log-tail.js" => (
            include_str!("../../static/log-tail.js"),
            "text/javascript; charset=utf-8",
        ),
        "confirm.js" => (
            include_str!("../../static/confirm.js"),
            "text/javascript; charset=utf-8",
        ),
        _ => return (StatusCode::NOT_FOUND, "not found").into_response(),
    };
    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_str(content_type).expect("static content type"),
            ),
            // Cached hard; the file changes when the binary does, and the binary changes on
            // every upgrade.
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=86400"),
            ),
        ],
        body.to_string(),
    )
        .into_response()
}
