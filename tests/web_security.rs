//! Headers, cookies and address trust — the parts that are invisible until they are wrong.

use std::sync::Arc;

use axum::http::HeaderMap;
use axum_test::{TestResponse, TestServer};

use armourer::auth::{Role, users};
use armourer::config::Config;
use armourer::db::Db;
use armourer::game::control::Control;
use armourer::game::poller::StatusCache;
use armourer::web::{self, AppState, extract::client_ip, limiter::LoginAttempts};

const PW: &str = "a-long-enough-password";

fn state(https: bool) -> AppState {
    let config = Config::parse(if https {
        r#"
listen = "127.0.0.1:0"
base_url = "https://arm.test"
data_dir = "/tmp"
state_dir = "/tmp"
container_unit = "csgo"
env_file = "/dev/null"
trusted_proxies = ["127.0.0.0/8"]
"#
    } else {
        r#"
listen = "127.0.0.1:0"
base_url = "http://arm.test"
allow_insecure_http = true
data_dir = "/tmp"
state_dir = "/tmp"
container_unit = "csgo"
env_file = "/dev/null"
"#
    })
    .unwrap();
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    users::create(&db, "boss", "Boss", PW, Role::Admin).unwrap();
    AppState {
        config: Arc::new(config),
        db: Arc::new(db),
        cache: StatusCache::new(),
        control: Arc::new(
            Control::new("csgo", "/usr/bin/true".as_ref(), "/usr/bin/true".as_ref()).unwrap(),
        ),
        attempts: Arc::new(LoginAttempts::default()),
        notify: armourer::notify::Notifier::disabled(),
        control_busy: Arc::new(tokio::sync::Mutex::new(())),
    }
}

fn header(res: &TestResponse, name: &str) -> Option<String> {
    res.headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.to_string())
}

fn cookie(res: &TestResponse, name: &str) -> Option<String> {
    res.headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|raw| {
            raw.split(';')
                .next()
                .and_then(|pair| pair.split_once('='))
                .filter(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        })
}

fn cookie_flags(res: &TestResponse, name: &str) -> String {
    res.headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|raw| raw.starts_with(&format!("{name}=")))
        .unwrap_or_default()
        .to_string()
}

#[tokio::test]
async fn every_page_carries_the_headers() {
    let server = TestServer::new(web::router(state(true)));
    for path in ["/login", "/no-such-page", "/static/app.css"] {
        let response = server.get(path).await;
        assert_eq!(
            header(&response, "x-content-type-options").as_deref(),
            Some("nosniff"),
            "{path}"
        );
        assert_eq!(
            header(&response, "x-frame-options").as_deref(),
            Some("DENY"),
            "{path}"
        );
        assert_eq!(
            header(&response, "referrer-policy").as_deref(),
            Some("no-referrer"),
            "{path}"
        );
        assert!(
            header(&response, "content-security-policy")
                .unwrap_or_default()
                .contains("default-src 'self'"),
            "{path} has no usable CSP"
        );
    }
}

#[tokio::test]
async fn the_policy_allows_no_inline_script_or_style() {
    let server = TestServer::new(web::router(state(true)));
    let csp = header(&server.get("/login").await, "content-security-policy").unwrap();
    assert!(
        !csp.contains("unsafe-inline"),
        "the templates are written so we never need it: {csp}"
    );
    assert!(
        !csp.contains("unsafe-eval"),
        "htmx does not need it either: {csp}"
    );
}

#[tokio::test]
async fn a_redirect_carries_them_too() {
    // Someone not signed in gets bounced; the bounce still has to be a well-behaved response.
    let server = TestServer::new(web::router(state(true)));
    let response = server.get("/requests").await;
    assert_eq!(
        header(&response, "content-security-policy")
            .as_deref()
            .map(|s| s.contains("default-src 'self'")),
        Some(true)
    );
}

#[tokio::test]
async fn the_session_cookie_is_locked_down_over_https() {
    let server = TestServer::new(web::router(state(true)));
    let page = server.get("/login").await;
    let csrf = cookie(&page, "armourer_csrf").expect("csrf cookie");
    let token = {
        const MARK: &str = "name=\"csrf\" value=\"";
        let start = page.text().find(MARK).unwrap() + MARK.len();
        page.text()[start..].split('"').next().unwrap().to_string()
    };
    let response = server
        .post("/login")
        .add_header("cookie", format!("armourer_csrf={csrf}"))
        .form(&[
            ("csrf", token.as_str()),
            ("next", "/requests"),
            ("username", "boss"),
            ("password", PW),
        ])
        .await;
    let flags = cookie_flags(&response, "armourer_session");
    assert!(flags.contains("HttpOnly"), "got: {flags}");
    assert!(flags.contains("Secure"), "got: {flags}");
    assert!(flags.contains("SameSite=Lax"), "got: {flags}");
}

#[tokio::test]
async fn turning_https_off_turns_the_secure_flag_off_and_says_so() {
    // The config refuses a plain http base_url unless you ask for it, so when it is asked for
    // we must not pretend the cookie is protected.
    let server = TestServer::new(web::router(state(false)));
    let page = server.get("/login").await;
    let csrf = cookie(&page, "armourer_csrf").unwrap();
    let token = {
        const MARK: &str = "name=\"csrf\" value=\"";
        let start = page.text().find(MARK).unwrap() + MARK.len();
        page.text()[start..].split('"').next().unwrap().to_string()
    };
    let response = server
        .post("/login")
        .add_header("cookie", format!("armourer_csrf={csrf}"))
        .form(&[
            ("csrf", token.as_str()),
            ("next", "/requests"),
            ("username", "boss"),
            ("password", PW),
        ])
        .await;
    let flags = cookie_flags(&response, "armourer_session");
    assert!(!flags.contains("Secure"), "got: {flags}");
    assert!(flags.contains("HttpOnly"), "still HttpOnly: {flags}");
}

#[tokio::test]
async fn the_probe_reports_the_protocol_the_proxy_said_it_arrived_as() {
    let server = TestServer::new(web::router(state(true)));
    let response = server
        .get("/healthz")
        .add_header("x-forwarded-proto", "https")
        .await;
    response.assert_status_ok();
    assert!(
        response.text().contains("proto=https"),
        "got: {}",
        response.text()
    );
}

#[test]
fn a_forwarded_address_is_believed_only_from_the_proxy_we_named() {
    let trusted: Vec<ipnet::IpNet> = vec!["127.0.0.0/8".parse().unwrap()];
    let mut headers = HeaderMap::new();
    headers.insert("x-forwarded-for", "203.0.113.9".parse().unwrap());

    // From the local Caddy: believe it, or the login rate limit guards nothing.
    assert_eq!(
        client_ip(&trusted, &headers, Some("127.0.0.1:51234".parse().unwrap())),
        "203.0.113.9".parse::<std::net::IpAddr>().unwrap()
    );
    // From anyone else: the header is a lie, so use the real peer.
    assert_eq!(
        client_ip(
            &trusted,
            &headers,
            Some("198.51.100.7:51234".parse().unwrap())
        ),
        "198.51.100.7".parse::<std::net::IpAddr>().unwrap()
    );
    // No proxy configured at all: even a loopback peer's header is ignored.
    assert_eq!(
        client_ip(&[], &headers, Some("127.0.0.1:51234".parse().unwrap())),
        "127.0.0.1".parse::<std::net::IpAddr>().unwrap()
    );
}
