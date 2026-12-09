//! The request board as a browser uses it: ask, vote, comment, and an admin deciding.

use std::sync::Arc;

use axum::http::StatusCode;
use axum_test::{TestResponse, TestServer};

use armourer::auth::{Role, users};
use armourer::config::Config;
use armourer::db::Db;
use armourer::game::control::Control;
use armourer::game::poller::StatusCache;
use armourer::mods::requests::{self, Kind, Status};
use armourer::web::{self, AppState, limiter::LoginAttempts};

const PW: &str = "a-long-enough-password";

fn state() -> AppState {
    let config = Config::parse(
        r#"
listen = "127.0.0.1:0"
base_url = "http://arm.test"
allow_insecure_http = true
data_dir = "/tmp"
state_dir = "/tmp"
container_unit = "csgo"
env_file = "/dev/null"
"#,
    )
    .unwrap();
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    users::create(&db, "boss", "Boss", PW, Role::Admin).unwrap();
    users::create(&db, "timmy", "Timmy", PW, Role::Player).unwrap();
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

fn csrf_token(html: &str) -> String {
    const MARK: &str = "name=\"csrf\" value=\"";
    let start = html.find(MARK).expect("form carries a csrf token") + MARK.len();
    html[start..].split('"').next().unwrap().to_string()
}

async fn sign_in(server: &TestServer, name: &str) -> String {
    let page = server.get("/login").await;
    let token = csrf_token(&page.text());
    let csrf = cookie(&page, "armourer_csrf").unwrap();
    let response = server
        .post("/login")
        .add_header("cookie", format!("armourer_csrf={csrf}"))
        .form(&[
            ("csrf", token.as_str()),
            ("next", "/requests"),
            ("username", name),
            ("password", PW),
        ])
        .await;
    cookie(&response, "armourer_session").expect("session cookie")
}

/// Sign in and grab a fresh page token, which is what every form on the site carries.
async fn signed_in(server: &TestServer, name: &str, path: &str) -> (String, String) {
    let session = sign_in(server, name).await;
    let page = server
        .get(path)
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    (session, csrf_token(&page.text()))
}

#[tokio::test]
async fn a_player_can_put_something_on_the_board() {
    let state = state();
    let db = state.db.clone();
    let server = TestServer::new(web::router(state));
    let (session, token) = signed_in(&server, "timmy", "/requests/new").await;

    let response = server
        .post("/requests/new")
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[
            ("csrf", token.as_str()),
            ("kind", "map-workshop"),
            ("title", "de_mirage"),
            ("why", "we always end up playing it on another server"),
            (
                "url",
                "https://steamcommunity.com/sharedfiles/filedetails/?id=1729044653",
            ),
        ])
        .await;
    assert_eq!(
        response.status_code(),
        StatusCode::SEE_OTHER,
        "off to the new request"
    );

    let all = requests::list(&db, true).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].title, "de_mirage");
    assert_eq!(all[0].workshop_id.as_deref(), Some("1729044653"));

    let board = server
        .get("/requests")
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    board.assert_status_ok();
    assert!(board.text().contains("de_mirage"));
}

#[test]
fn a_request_without_a_reason_is_refused() {
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    let user = users::create(&db, "timmy", "Timmy", PW, Role::Player).unwrap();
    let err = requests::create(&db, Kind::Plugin, "Retakes", "", None, user.id)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("why"),
        "the message should say what is missing: {err}"
    );
}

#[tokio::test]
async fn a_link_that_is_not_http_is_refused_on_the_page_too() {
    let server = TestServer::new(web::router(state()));
    let (session, token) = signed_in(&server, "timmy", "/requests/new").await;
    let response = server
        .post("/requests/new")
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[
            ("csrf", token.as_str()),
            ("kind", "map-zip"),
            ("title", "de_lake"),
            ("why", "the old version, before it was changed"),
            ("url", "ftp://example.com/de_lake.zip"),
        ])
        .await;
    response.assert_status(StatusCode::BAD_REQUEST);
    assert!(
        response.text().contains("http"),
        "the page explains the link rule"
    );
}

#[tokio::test]
async fn voting_counts_once_per_person_and_can_be_changed() {
    let state = state();
    let db = state.db.clone();
    let timmy = users::by_username(&db, "timmy").unwrap().unwrap();
    let made = requests::create(
        &db,
        Kind::Plugin,
        "Retakes",
        "so rounds restart properly",
        None,
        timmy.id,
    )
    .unwrap();
    let server = TestServer::new(web::router(state));

    let (session, token) = signed_in(&server, "timmy", &format!("/requests/{}", made.id)).await;
    server
        .post(&format!("/requests/{}/vote", made.id))
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[("csrf", token.as_str()), ("value", "up")])
        .await
        .assert_status_ok();
    assert_eq!(requests::by_id(&db, made.id).unwrap().score, 1);

    // Same person, other button: their vote moves, it does not add up.
    let page = server
        .get(&format!("/requests/{}", made.id))
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    let token = csrf_token(&page.text());
    server
        .post(&format!("/requests/{}/vote", made.id))
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[("csrf", token.as_str()), ("value", "down")])
        .await;
    assert_eq!(requests::by_id(&db, made.id).unwrap().score, -1);
}

#[tokio::test]
async fn a_comment_appears_and_a_speech_is_refused() {
    let state = state();
    let db = state.db.clone();
    let timmy = users::by_username(&db, "timmy").unwrap().unwrap();
    let made = requests::create(
        &db,
        Kind::Plugin,
        "Retakes",
        "so rounds restart properly",
        None,
        timmy.id,
    )
    .unwrap();
    let server = TestServer::new(web::router(state));
    let (session, token) = signed_in(&server, "timmy", &format!("/requests/{}", made.id)).await;

    server
        .post(&format!("/requests/{}/comment", made.id))
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[
            ("csrf", token.as_str()),
            ("body", "which one? there are three"),
        ])
        .await
        .assert_status_ok();
    assert_eq!(requests::comments(&db, made.id).unwrap().len(), 1);

    let page = server
        .get(&format!("/requests/{}", made.id))
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    let token = csrf_token(&page.text());
    let long = "a".repeat(4001);
    let response = server
        .post(&format!("/requests/{}/comment", made.id))
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[("csrf", token.as_str()), ("body", long.as_str())])
        .await;
    response.assert_status(StatusCode::BAD_REQUEST);
    assert_eq!(requests::comments(&db, made.id).unwrap().len(), 1);
}

#[tokio::test]
async fn only_an_admin_can_decide() {
    let state = state();
    let db = state.db.clone();
    let timmy = users::by_username(&db, "timmy").unwrap().unwrap();
    let made = requests::create(
        &db,
        Kind::Plugin,
        "Retakes",
        "so rounds restart properly",
        None,
        timmy.id,
    )
    .unwrap();
    let server = TestServer::new(web::router(state));

    // A player posting the admin's form gets refused, and the page does not even offer it.
    let (session, token) = signed_in(&server, "timmy", &format!("/requests/{}", made.id)).await;
    assert!(!page_has(&server, &session, made.id, "Approve").await);
    server
        .post(&format!("/requests/{}/decide", made.id))
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[
            ("csrf", token.as_str()),
            ("decision", "approve"),
            ("note", ""),
        ])
        .await
        .assert_status(StatusCode::FORBIDDEN);
    assert_eq!(
        requests::by_id(&db, made.id).unwrap().status,
        Status::Pending
    );

    let (session, token) = signed_in(&server, "boss", &format!("/requests/{}", made.id)).await;
    assert!(page_has(&server, &session, made.id, "Approve").await);
    server
        .post(&format!("/requests/{}/decide", made.id))
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[
            ("csrf", token.as_str()),
            ("decision", "approve"),
            ("note", "yes"),
        ])
        .await
        .assert_status_ok();
    assert_eq!(
        requests::by_id(&db, made.id).unwrap().status,
        Status::Approved
    );
}

async fn page_has(server: &TestServer, session: &str, id: i64, needle: &str) -> bool {
    server
        .get(&format!("/requests/{id}"))
        .add_header("cookie", format!("armourer_session={session}"))
        .await
        .text()
        .contains(needle)
}

#[tokio::test]
async fn turning_one_down_needs_a_reason_the_person_can_read() {
    let state = state();
    let db = state.db.clone();
    let timmy = users::by_username(&db, "timmy").unwrap().unwrap();
    let made = requests::create(
        &db,
        Kind::Plugin,
        "Retakes",
        "so rounds restart properly",
        None,
        timmy.id,
    )
    .unwrap();
    let server = TestServer::new(web::router(state));
    let (session, token) = signed_in(&server, "boss", &format!("/requests/{}", made.id)).await;

    let response = server
        .post(&format!("/requests/{}/decide", made.id))
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[
            ("csrf", token.as_str()),
            ("decision", "reject"),
            ("note", "   "),
        ])
        .await;
    response.assert_status(StatusCode::BAD_REQUEST);
    assert!(
        response.text().contains("why"),
        "it says why the form was refused"
    );
    assert_eq!(
        requests::by_id(&db, made.id).unwrap().status,
        Status::Pending
    );

    let page = server
        .get(&format!("/requests/{}", made.id))
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    let token = csrf_token(&page.text());
    server
        .post(&format!("/requests/{}/decide", made.id))
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[
            ("csrf", token.as_str()),
            ("decision", "reject"),
            ("note", "we already run that one under another name"),
        ])
        .await;
    let after = requests::by_id(&db, made.id).unwrap();
    assert_eq!(after.status, Status::Rejected);
    assert_eq!(
        after.decision_note.as_deref(),
        Some("we already run that one under another name")
    );
}

#[tokio::test]
async fn the_person_who_asked_can_withdraw_while_it_is_still_waiting() {
    let state = state();
    let db = state.db.clone();
    let timmy = users::by_username(&db, "timmy").unwrap().unwrap();
    let boss = users::by_username(&db, "boss").unwrap().unwrap();
    let made = requests::create(
        &db,
        Kind::Plugin,
        "Retakes",
        "so rounds restart properly",
        None,
        timmy.id,
    )
    .unwrap();
    let server = TestServer::new(web::router(state));

    // Somebody else, even an admin, does not get to withdraw it.
    let (session, token) = signed_in(&server, "boss", &format!("/requests/{}", made.id)).await;
    server
        .post(&format!("/requests/{}/withdraw", made.id))
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[("csrf", token.as_str()), ("value", "")])
        .await
        .assert_status(StatusCode::BAD_REQUEST);
    assert_eq!(
        requests::by_id(&db, made.id).unwrap().status,
        Status::Pending
    );
    assert!(!page_has(&server, &session, made.id, "Withdraw this").await);

    let (session, token) = signed_in(&server, "timmy", &format!("/requests/{}", made.id)).await;
    server
        .post(&format!("/requests/{}/withdraw", made.id))
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[("csrf", token.as_str()), ("value", "")])
        .await;
    assert_eq!(
        requests::by_id(&db, made.id).unwrap().status,
        Status::Withdrawn
    );
    assert_eq!(boss.role, Role::Admin);
}

#[tokio::test]
async fn a_request_that_nobody_asked_for_sends_you_back_to_the_board() {
    let server = TestServer::new(web::router(state()));
    let (session, _token) = signed_in(&server, "timmy", "/requests").await;
    server
        .get("/requests/4321")
        .add_header("cookie", format!("armourer_session={session}"))
        .await
        .assert_status(StatusCode::SEE_OTHER);
}
