//! Reading and writing the two cookies we use.
//!
//! Written by hand rather than pulled from a cookie crate because there are exactly two
//! cookies and the flags matter: `HttpOnly` so a cross-site script cannot read the session,
//! `SameSite=Lax` so other sites cannot post forms to us, and `Secure` when we are behind
//! the HTTPS proxy.

use axum::http::{HeaderMap, HeaderValue, header};

pub const SESSION_COOKIE: &str = "armourer_session";
pub const CSRF_COOKIE: &str = "armourer_csrf";

/// The value of one cookie, or `None`.
pub fn read(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    raw.split(';').find_map(|pair| {
        let (key, value) = pair.trim().split_once('=')?;
        (key == name).then(|| value.to_string())
    })
}

/// A `Set-Cookie` header value. `max_age` is in seconds; pass `None` for a cookie that dies
/// when the browser closes.
pub fn set(name: &str, value: &str, max_age: Option<u64>, secure: bool) -> HeaderValue {
    let mut out = format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax");
    if let Some(seconds) = max_age {
        out.push_str(&format!("; Max-Age={seconds}"));
    }
    if secure {
        out.push_str("; Secure");
    }
    HeaderValue::from_str(&out).expect("cookie value must be header-safe")
}

/// Expire a cookie now.
pub fn clear(name: &str, secure: bool) -> HeaderValue {
    let mut out = format!("{name}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0");
    if secure {
        out.push_str("; Secure");
    }
    HeaderValue::from_str(&out).expect("static cookie string")
}
