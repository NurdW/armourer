//! The security headers, sent by armourer itself rather than by whatever proxy is in front.
//!
//! The supported setup is Caddy terminating TLS, and the Caddy example sets these too — but a
//! header that only exists when someone remembered to copy a config file is a header that is
//! missing on the day it matters. Belt and braces.

use axum::extract::Request;
use axum::http::header;
use axum::middleware::Next;
use axum::response::Response;

/// Everything is same-origin: the CSS, the two scripts, htmx's own requests, and nothing else.
///
/// There is deliberately no `'unsafe-inline'` anywhere. That is why the templates use
/// `data-confirm` plus `static/confirm.js` instead of `onclick=` — an inline handler would
/// need the one thing this policy refuses.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; style-src \
                                           'self'; img-src 'self' data:; font-src 'self'; \
                                           connect-src 'self'; object-src 'none'; \
                                           base-uri 'none'; form-action 'self'; \
                                           frame-ancestors 'none'";

/// Add the headers to a response on its way out.
pub async fn set_headers(req: Request, next: Next) -> Response {
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    // Never let a browser decide for itself what a file is: a downloaded .txt that turns out
    // to be a script is how a stored upload becomes an attack.
    insert(headers, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    // No page of ours is a frame target, so there is nothing to click-jack.
    insert(headers, header::X_FRAME_OPTIONS, "DENY");
    insert(
        headers,
        header::CONTENT_SECURITY_POLICY,
        CONTENT_SECURITY_POLICY,
    );
    // A session cookie must not leak through a Referer header to a link we point at.
    insert(headers, header::REFERRER_POLICY, "no-referrer");
    response
}

fn insert(headers: &mut axum::http::HeaderMap, name: header::HeaderName, value: &'static str) {
    headers.insert(name, axum::http::HeaderValue::from_static(value));
}
