//! Who is making this request, and are they allowed to.

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use std::net::{IpAddr, SocketAddr};

use crate::auth::users::{Role, User};
use crate::web::AppState;
use crate::web::cookies;

/// A signed-in person. Handlers take this as an argument and the fact that it can only be
/// built from a live session is what protects the page.
#[derive(Clone)]
pub struct Authed {
    pub user: User,
    pub csrf: String,
    pub token: String,
}

impl Authed {
    pub fn is_admin(&self) -> bool {
        self.user.role == Role::Admin
    }

    /// Every state-changing form must carry the session's token. Without this, any page a
    /// friend opens could silently restart their server.
    pub fn check_csrf(&self, sent: &str) -> Result<(), Response> {
        if same(self.csrf.as_bytes(), sent.as_bytes()) {
            Ok(())
        } else {
            Err(forbidden(
                "That form had gone stale",
                "Reload the page and try again.",
            ))
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Authed {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Response> {
        parts.extensions.get::<Authed>().cloned().ok_or_else(|| {
            // Not a 401: a friend following an old link should land on the sign-in page,
            // and we keep the address they wanted so they arrive there afterwards.
            Redirect::to(&format!(
                "/login?next={}",
                next_target(Some(parts.uri.path()))
            ))
            .into_response()
        })
    }
}

/// An admin. Same as [`Authed`], but a signed-in player gets a plain explanation instead.
pub struct Admin(pub Authed);

impl<S: Send + Sync> FromRequestParts<S> for Admin {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Response> {
        let authed = Authed::from_request_parts(parts, state).await?;
        if authed.is_admin() {
            Ok(Admin(authed))
        } else {
            Err(forbidden(
                "Not for you",
                "That page is for the people who run the server. Ask an admin if you think \
                 that is wrong.",
            ))
        }
    }
}

fn forbidden(title: &str, body: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        Html(format!("<h1>{title}</h1><p>{body}</p>")),
    )
        .into_response()
}

/// Byte-for-byte comparison that does not stop early, so nobody can time their way through a
/// token one byte at a time.
fn same(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

/// The address to rate-limit against.
///
/// Behind Caddy every request arrives from `127.0.0.1`, so the real address is in
/// `X-Forwarded-For` — but that header is whatever the client says unless we chose to trust
/// the proxy in front of us, which is what `trust_xforwarded_for` records.
pub fn client_ip(
    trusted: &[ipnet::IpNet],
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
) -> IpAddr {
    let trusted = trusted
        .iter()
        .any(|net| peer.is_some_and(|p| net.contains(&p.ip())));
    // `.filter(|_| trusted)` keeps the header out of the picture entirely unless we agreed
    // to trust the proxy that sent it.
    if let Some(first) = forwarded_first(headers).filter(|_| trusted) {
        return first;
    }
    peer.map(|addr| addr.ip())
        .or_else(|| {
            headers
                .get("x-real-ip")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
}

/// The client address in `X-Forwarded-For`, which is a list: client, then each proxy it
/// passed, so the first one is the one we care about.
fn forwarded_first(headers: &HeaderMap) -> Option<IpAddr> {
    headers
        .get("x-forwarded-for")?
        .to_str()
        .ok()?
        .split(',')
        .next()?
        .trim()
        .parse()
        .ok()
}

/// Extractor form of [`client_ip`].
pub struct Ip(pub IpAddr);

impl FromRequestParts<AppState> for Ip {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0);
        Ok(Ip(client_ip(
            &state.config.trusted_proxies,
            &parts.headers,
            peer,
        )))
    }
}

/// The `?next=` argument. Restricted to paths this site actually serves, so the sign-in page
/// can never be turned into a redirect that hands our users to a stranger's site.
pub fn next_target(query: Option<&str>) -> &'static str {
    const ALLOWED: &[&str] = &["/", "/server", "/logs", "/players", "/users", "/requests"];
    query
        .and_then(|path| ALLOWED.iter().copied().find(|allowed| *allowed == path))
        .unwrap_or("/")
}

/// Used by the session middleware to find the cookie.
pub(crate) fn session_token(headers: &HeaderMap) -> Option<String> {
    cookies::read(headers, cookies::SESSION_COOKIE)
}
