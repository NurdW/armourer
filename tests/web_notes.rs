//! Notes, as a browser uses them. The one that matters is the first: an admin-only note must
//! not reach a player's page, not even hidden behind CSS.

use std::sync::Arc;

use axum::http::StatusCode;
use axum_test::{TestResponse, TestServer};

use armourer::auth::{Role, users};
use armourer::config::Config;
use armourer::db::Db;
use armourer::game::control::Control;
use armourer::game::poller::StatusCache;
use armourer::notes::{self, Audience};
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

async fn signed_in(server: &TestServer, name: &str) -> (String, String) {
    let page = server.get("/login").await;
    let token = csrf_token(&page.text());
    let csrf = cookie(&page, "armourer_csrf").unwrap();
    let login = server
        .post("/login")
        .add_header("cookie", format!("armourer_csrf={csrf}"))
        .form(&[
            ("csrf", token.as_str()),
            ("next", "/notes"),
            ("username", name),
            ("password", PW),
        ])
        .await;
    let session = cookie(&login, "armourer_session").expect("session cookie");
    let notes = server
        .get("/notes")
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    (session, csrf_token(&notes.text()))
}

async fn get(server: &TestServer, session: &str, path: &str) -> TestResponse {
    server
        .get(path)
        .add_header("cookie", format!("armourer_session={session}"))
        .await
}

async fn post(
    server: &TestServer,
    session: &str,
    path: &str,
    fields: &[(&str, &str)],
) -> TestResponse {
    server
        .post(path)
        .add_header("cookie", format!("armourer_session={session}"))
        .form(fields)
        .await
}

#[tokio::test]
async fn a_visitor_is_sent_to_sign_in_first() {
    let server = TestServer::new(web::router(state()));
    let response = server.get("/notes").await;
    assert_eq!(response.status_code(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn a_note_for_admins_never_reaches_a_players_page() {
    let state = state();
    let db = state.db.clone();
    let boss = users::by_username(&db, "boss").unwrap().unwrap();
    let note = notes::create(
        &db,
        "the backup drive is failing",
        "do not tell the players yet, we are ordering another one",
        Audience::Admins,
        boss.id,
    )
    .unwrap();

    let server = TestServer::new(web::router(state));
    let (session, _) = signed_in(&server, "boss").await;
    assert!(
        get(&server, &session, "/notes")
            .await
            .text()
            .contains("the backup drive is failing"),
        "the admin who wrote it can see it"
    );

    let (player, _) = signed_in(&server, "timmy").await;
    let text = get(&server, &player, "/notes").await.text();
    assert!(
        !text.contains("the backup drive is failing"),
        "a player must not see an admin-only note, not even the title"
    );
    assert_eq!(
        notes::visible(&db, false).unwrap().len(),
        0,
        "and the query itself leaves it out (note #{})",
        note.id
    );
}

#[tokio::test]
async fn a_player_can_post_a_note_and_it_shows_up_for_everyone() {
    let state = state();
    let db = state.db.clone();
    let server = TestServer::new(web::router(state));
    let (session, token) = signed_in(&server, "timmy").await;

    let response = post(
        &server,
        &session,
        "/notes/new",
        &[
            ("csrf", token.as_str()),
            ("title", "restart every night at 3am"),
            ("body", "back up your configs before then"),
        ],
    )
    .await;
    assert_eq!(response.status_code(), StatusCode::OK);
    assert!(response.text().contains("restart every night at 3am"));
    assert!(
        !notes::visible(&db, false)
            .unwrap()
            .iter()
            .any(|note| note.admins_only),
        "a player cannot aim a note at admins"
    );
}

#[tokio::test]
async fn a_player_ticking_the_admins_box_does_not_get_an_admins_note() {
    let state = state();
    let db = state.db.clone();
    let server = TestServer::new(web::router(state));
    let (session, token) = signed_in(&server, "timmy").await;
    post(
        &server,
        &session,
        "/notes/new",
        &[
            ("csrf", token.as_str()),
            ("title", "sneaky"),
            ("body", "pretend this is for admins"),
            ("admins_only", "1"),
        ],
    )
    .await;
    let visible = notes::visible(&db, false).unwrap();
    assert_eq!(visible.len(), 1, "it went out to everyone instead");
    assert!(!visible[0].admins_only);
}

#[tokio::test]
async fn only_an_admin_can_pin_a_note() {
    let state = state();
    let db = state.db.clone();
    let boss = users::by_username(&db, "boss").unwrap().unwrap();
    let note = notes::create(
        &db,
        "tournament friday",
        "the server is ours from 7pm",
        Audience::Everyone,
        boss.id,
    )
    .unwrap();

    let server = TestServer::new(web::router(state));
    let (player, token) = signed_in(&server, "timmy").await;
    let refused = post(
        &server,
        &player,
        &format!("/notes/{}/pin", note.id),
        &[("csrf", token.as_str()), ("pinned", "1")],
    )
    .await;
    assert_eq!(refused.status_code(), StatusCode::FORBIDDEN);
    assert!(!notes::by_id(&db, note.id).unwrap().pinned);

    let (admin, token) = signed_in(&server, "boss").await;
    let ok = post(
        &server,
        &admin,
        &format!("/notes/{}/pin", note.id),
        &[("csrf", token.as_str()), ("pinned", "1")],
    )
    .await;
    assert_eq!(ok.status_code(), StatusCode::OK);
    assert!(notes::by_id(&db, note.id).unwrap().pinned);
    assert!(ok.text().contains("pinned"));
}

#[tokio::test]
async fn a_note_that_is_too_long_is_refused_and_says_the_limit() {
    let state = state();
    let db = state.db.clone();
    let server = TestServer::new(web::router(state));
    let (session, token) = signed_in(&server, "timmy").await;
    let huge = "a".repeat(notes::MAX_BODY + 1);
    let response = post(
        &server,
        &session,
        "/notes/new",
        &[
            ("csrf", token.as_str()),
            ("title", "a novel"),
            ("body", huge.as_str()),
        ],
    )
    .await;
    assert_eq!(response.status_code(), StatusCode::BAD_REQUEST);
    assert!(
        response.text().contains(&notes::MAX_BODY.to_string()),
        "the page tells them how long is too long"
    );
    assert!(notes::visible(&db, false).unwrap().is_empty());
}

#[tokio::test]
async fn editing_keeps_the_day_it_was_posted_and_says_it_was_edited() {
    let state = state();
    let db = state.db.clone();
    let boss = users::by_username(&db, "boss").unwrap().unwrap();
    let note = notes::create(
        &db,
        "patch tuesday",
        "we restart at 3am",
        Audience::Everyone,
        boss.id,
    )
    .unwrap();

    let server = TestServer::new(web::router(state));
    let (session, token) = signed_in(&server, "boss").await;
    let response = post(
        &server,
        &session,
        &format!("/notes/{}/edit", note.id),
        &[
            ("csrf", token.as_str()),
            ("title", "patch tuesday"),
            ("body", "we restart at 4am now, not 3am"),
        ],
    )
    .await;
    assert_eq!(response.status_code(), StatusCode::OK);
    let after = notes::by_id(&db, note.id).unwrap();
    assert_eq!(after.created_at, note.created_at, "the posting date stands");
    assert_ne!(after.updated_at, note.created_at, "the edit is recorded");
    assert!(response.text().contains("edited"));
}

#[tokio::test]
async fn a_player_cannot_change_someone_elses_note() {
    let state = state();
    let db = state.db.clone();
    let boss = users::by_username(&db, "boss").unwrap().unwrap();
    let note = notes::create(&db, "server rules", "be nice", Audience::Everyone, boss.id).unwrap();

    let server = TestServer::new(web::router(state));
    let (player, token) = signed_in(&server, "timmy").await;
    let response = post(
        &server,
        &player,
        &format!("/notes/{}/edit", note.id),
        &[
            ("csrf", token.as_str()),
            ("title", "server rules"),
            ("body", "be very nice indeed"),
        ],
    )
    .await;
    assert_eq!(response.status_code(), StatusCode::OK);
    assert!(response.text().contains("only the person who wrote it"));
    assert_eq!(notes::by_id(&db, note.id).unwrap().body, "be nice");

    let deleted = post(
        &server,
        &player,
        &format!("/notes/{}/delete", note.id),
        &[("csrf", token.as_str())],
    )
    .await;
    assert!(deleted.text().contains("only the person who wrote it"));
    assert!(notes::by_id(&db, note.id).is_ok(), "still there");
}
