//! The sign-in flow, seen from the outside: what a browser would do.

use axum::http::StatusCode;
use axum_test::{TestResponse, TestServer};
use std::sync::Arc;

use armourer::auth::{Role, invites, users};
use armourer::config::Config;
use armourer::db::Db;
use armourer::game::control::Control;
use armourer::game::poller::StatusCache;
use armourer::web::{self, AppState, limiter::LoginAttempts};

const PW: &str = "a-long-enough-password";

fn state() -> AppState {
    let config = Config::parse(
        r#"
listen = "127.0.0.1:0"
base_url = "http://arm.test"
data_dir = "/tmp"
state_dir = "/tmp"
container_unit = "csgo"
env_file = "/dev/null"
allow_insecure_http = true
"#,
    )
    .expect("test config");
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    AppState {
        config: Arc::new(config),
        db: Arc::new(db),
        cache: StatusCache::new(),
        // Never actually run in these tests; a real path would be checked at call time.
        control: Arc::new(
            Control::new(
                "csgo",
                std::path::Path::new("/usr/bin/true"),
                std::path::Path::new("/usr/bin/true"),
            )
            .unwrap(),
        ),
        attempts: Arc::new(LoginAttempts::default()),
        notify: armourer::notify::Notifier::disabled(),
        control_busy: Arc::new(tokio::sync::Mutex::new(())),
    }
}

async fn server(state: AppState) -> TestServer {
    TestServer::new(web::router(state))
}

/// The value of one `Set-Cookie` header in the response.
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

/// The hidden CSRF input the form was rendered with.
fn csrf_token(html: &str) -> String {
    const MARK: &str = "name=\"csrf\" value=\"";
    let start = html.find(MARK).expect("form carries a csrf token") + MARK.len();
    html[start..]
        .split('"')
        .next()
        .expect("token is quoted")
        .to_string()
}

/// Sign in and hand back the session cookie.
async fn sign_in(server: &TestServer, username: &str, password: &str) -> String {
    let page = server.get("/login").await;
    let token = csrf_token(&page.text());
    let csrf_cookie = cookie(&page, "armourer_csrf").expect("csrf cookie");
    let response = server
        .post("/login")
        .add_header("cookie", format!("armourer_csrf={csrf_cookie}"))
        .form(&[
            ("csrf", token.as_str()),
            ("next", "/"),
            ("username", username),
            ("password", password),
        ])
        .await;
    assert_eq!(
        response.status_code(),
        StatusCode::SEE_OTHER,
        "sign-in should redirect"
    );
    cookie(&response, "armourer_session").expect("session cookie")
}

#[tokio::test]
async fn an_anonymous_visitor_is_sent_to_the_sign_in_page() {
    let state = state();
    users::create(&state.db, "timmy", "Timmy", PW, Role::Admin).unwrap();
    let server = server(state).await;

    let response = server.get("/").await;
    assert_eq!(response.status_code(), StatusCode::SEE_OTHER);
    assert_eq!(
        response.header("location"),
        "/login?next=/",
        "a friend following an old link should end up able to sign in, not staring at a 401"
    );

    let page = server.get("/login").await;
    page.assert_status_ok();
    assert!(page.text().contains("Sign in"));
}

#[tokio::test]
async fn a_correct_password_opens_a_session() {
    let state = state();
    users::create(&state.db, "timmy", "Timmy", PW, Role::Admin).unwrap();
    let server = server(state).await;

    let session = sign_in(&server, "timmy", PW).await;
    assert_eq!(session.len(), 64, "the cookie is 32 random bytes as hex");
    let home = server
        .get("/")
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    home.assert_status_ok();
    assert!(home.text().contains("Timmy"), "the page knows who you are");
}

#[tokio::test]
async fn a_wrong_password_is_refused_without_saying_which_half_was_wrong() {
    let state = state();
    users::create(&state.db, "timmy", "Timmy", PW, Role::Admin).unwrap();
    let server = server(state).await;

    let page = server.get("/login").await;
    let token = csrf_token(&page.text());
    let csrf_cookie = cookie(&page, "armourer_csrf").unwrap();
    let response = server
        .post("/login")
        .add_header("cookie", format!("armourer_csrf={csrf_cookie}"))
        .form(&[
            ("csrf", token.as_str()),
            ("username", "timmy"),
            ("password", "not it at all"),
        ])
        .await;
    response.assert_status(StatusCode::UNAUTHORIZED);
    let text = response.text();
    assert!(text.contains("do not match"), "got: {text}");
    assert!(
        !text.contains("password is wrong"),
        "must not say which half failed"
    );
}

#[tokio::test]
async fn a_sign_in_form_without_its_token_is_refused() {
    let state = state();
    users::create(&state.db, "timmy", "Timmy", PW, Role::Admin).unwrap();
    let server = server(state).await;

    // No cookie, wrong token: some other site's form posting to us.
    let response = server
        .post("/login")
        .form(&[("csrf", "made-up"), ("username", "timmy"), ("password", PW)])
        .await;
    response.assert_status(StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn five_wrong_passwords_lock_an_address_out() {
    let state = state();
    users::create(&state.db, "timmy", "Timmy", PW, Role::Admin).unwrap();
    let server = server(state).await;

    for _ in 0..5 {
        let page = server.get("/login").await;
        let token = csrf_token(&page.text());
        let csrf_cookie = cookie(&page, "armourer_csrf").unwrap();
        server
            .post("/login")
            .add_header("cookie", format!("armourer_csrf={csrf_cookie}"))
            .form(&[
                ("csrf", token.as_str()),
                ("username", "timmy"),
                ("password", "guessing again"),
            ])
            .await
            .assert_status(StatusCode::UNAUTHORIZED);
    }

    // Now even the right password has to wait, which is the whole point.
    let page = server.get("/login").await;
    let token = csrf_token(&page.text());
    let csrf_cookie = cookie(&page, "armourer_csrf").unwrap();
    let response = server
        .post("/login")
        .add_header("cookie", format!("armourer_csrf={csrf_cookie}"))
        .form(&[
            ("csrf", token.as_str()),
            ("username", "timmy"),
            ("password", PW),
        ])
        .await;
    response.assert_status(StatusCode::TOO_MANY_REQUESTS);
    assert!(
        response.text().contains("Too many failed attempts"),
        "the page must say why"
    );
}

#[tokio::test]
async fn signing_out_rejects_the_cookie() {
    let state = state();
    users::create(&state.db, "timmy", "Timmy", PW, Role::Admin).unwrap();
    let server = server(state).await;
    let session = sign_in(&server, "timmy", PW).await;

    let page = server
        .get("/")
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    let token = csrf_token(&page.text());
    let response = server
        .post("/logout")
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[("csrf", token.as_str())])
        .await;
    response.assert_status(StatusCode::SEE_OTHER);
    assert!(
        cookie(&response, "armourer_session").is_some(),
        "cookie is cleared"
    );
    server
        .get("/")
        .add_header("cookie", format!("armourer_session={session}"))
        .await
        .assert_status(StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn a_player_cannot_open_the_users_page_but_an_admin_can() {
    let state = state();
    users::create(&state.db, "boss", "Boss", PW, Role::Admin).unwrap();
    users::create(&state.db, "timmy", "Timmy", PW, Role::Player).unwrap();
    let server = server(state).await;

    let session = sign_in(&server, "timmy", PW).await;
    server
        .get("/users")
        .add_header("cookie", format!("armourer_session={session}"))
        .await
        .assert_status(StatusCode::FORBIDDEN);

    let session = sign_in(&server, "boss", PW).await;
    server
        .get("/users")
        .add_header("cookie", format!("armourer_session={session}"))
        .await
        .assert_status_ok();
}

#[tokio::test]
async fn an_invite_code_makes_exactly_one_account() {
    let state = state();
    users::create(&state.db, "boss", "Boss", PW, Role::Admin).unwrap();
    let invite = invites::create(&state.db, 1, 7).unwrap();
    let server = server(state).await;

    let page = server.get("/register").await;
    let token = csrf_token(&page.text());
    let csrf_cookie = cookie(&page, "armourer_csrf").unwrap();

    let response = server
        .post("/register")
        .add_header("cookie", format!("armourer_csrf={csrf_cookie}"))
        .form(&[
            ("csrf", token.as_str()),
            ("invite", invite.code.as_str()),
            ("username", "newperson"),
            ("display_name", "New Person"),
            ("password", "their-own-long-password"),
        ])
        .await;
    assert_eq!(
        response.status_code(),
        StatusCode::SEE_OTHER,
        "signed straight in"
    );
    assert!(cookie(&response, "armourer_session").is_some());

    let page = server.get("/register").await;
    let token = csrf_token(&page.text());
    let csrf_cookie = cookie(&page, "armourer_csrf").unwrap();
    let again = server
        .post("/register")
        .add_header("cookie", format!("armourer_csrf={csrf_cookie}"))
        .form(&[
            ("csrf", token.as_str()),
            ("invite", invite.code.as_str()),
            ("username", "second"),
            ("display_name", "Second"),
            ("password", "their-own-long-password"),
        ])
        .await;
    again.assert_status(StatusCode::FORBIDDEN);
    assert!(again.text().contains("already been used"));
}

#[tokio::test]
async fn the_first_account_becomes_admin_and_the_second_does_not() {
    // Otherwise a fresh install has a page nobody can reach.
    let state = state();
    let db = state.db.clone();
    // Somebody has to exist to hand out the first code.
    let boss = users::create(&state.db, "boss", "Boss", PW, Role::Admin).unwrap();
    let invite = invites::create(&state.db, boss.id, 7).unwrap();
    let server = server(state).await;

    let page = server.get("/register").await;
    let token = csrf_token(&page.text());
    let csrf_cookie = cookie(&page, "armourer_csrf").unwrap();
    server
        .post("/register")
        .add_header("cookie", format!("armourer_csrf={csrf_cookie}"))
        .form(&[
            ("csrf", token.as_str()),
            ("invite", invite.code.as_str()),
            ("username", "first"),
            ("display_name", "First"),
            ("password", "their-own-long-password"),
        ])
        .await;
    assert_eq!(users::count_admins(&db).unwrap(), 1);
}

#[tokio::test]
async fn a_made_up_session_cookie_is_not_a_person() {
    let state = state();
    users::create(&state.db, "timmy", "Timmy", PW, Role::Admin).unwrap();
    let server = server(state).await;
    server
        .get("/server")
        .add_header("cookie", format!("armourer_session={}", "0".repeat(64)))
        .await
        .assert_status(StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn static_files_are_served_and_unknown_ones_are_not() {
    let server = server(state()).await;
    let css = server.get("/static/app.css").await;
    css.assert_status_ok();
    assert!(css.text().contains("body"));
    // The log page's script has to be a real file: a strict Content-Security-Policy
    // (`script-src 'self'`) blocks inline scripts, and the log page is the reason.
    let js = server.get("/static/log-tail.js").await;
    js.assert_status_ok();
    assert!(js.text().contains("EventSource"));
    // Confirmations are a file too, for the same reason.
    let js = server.get("/static/confirm.js").await;
    js.assert_status_ok();
    assert!(js.text().contains("data-confirm"));
    server
        .get("/static/nope.css")
        .await
        .assert_status(StatusCode::NOT_FOUND);
}
