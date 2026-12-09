//! Uploading a map archive from the browser.

use std::io::Write;
use std::sync::Arc;

use axum::http::StatusCode;
use axum_test::multipart::{MultipartForm, Part};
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
state_dir = "/tmp/arm-upload-test"
container_unit = "csgo"
env_file = "/dev/null"
upload_limit_mb = 1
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

async fn sign_in(server: &TestServer, name: &str, path: &str) -> (String, String) {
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
    let session = cookie(&response, "armourer_session").expect("session cookie");
    let page = server
        .get(path)
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    (session, csrf_token(&page.text()))
}

/// A zip with one .bsp in it, made here rather than committed to the repo.
fn map_zip() -> Vec<u8> {
    let mut buffer = Vec::new();
    {
        let cursor = std::io::Cursor::new(&mut buffer);
        let mut writer = zip::ZipWriter::new(cursor);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.start_file("maps/de_staged.bsp", options).unwrap();
        writer.write_all(b"bsp bytes").unwrap();
        writer.finish().unwrap();
    }
    buffer
}

async fn approved_request(state: &AppState) -> i64 {
    let boss = users::by_username(&state.db, "boss").unwrap().unwrap();
    let made = requests::create(
        &state.db,
        Kind::MapZip,
        "de_staged",
        "a map we want to try on Tuesday nights",
        Some("https://example.com/de_staged.zip"),
        boss.id,
    )
    .unwrap();
    requests::transition(&state.db, made.id, Status::Approved, Some(boss.id), None).unwrap();
    made.id
}

#[tokio::test]
async fn an_admin_uploads_a_map_and_it_is_staged() {
    let state = state();
    let db = state.db.clone();
    let id = approved_request(&state).await;
    let server = TestServer::new(web::router(state));
    let (session, token) = sign_in(&server, "boss", &format!("/requests/{id}")).await;

    let form = MultipartForm::new()
        .add_text("csrf", token)
        .add_part("file", Part::bytes(map_zip()).file_name("de_staged.zip"));
    let response = server
        .post(&format!("/requests/{id}/upload"))
        .add_header("cookie", format!("armourer_session={session}"))
        .multipart(form)
        .await;
    response.assert_status_ok();
    assert!(
        response.text().contains("Staged de_staged"),
        "got a page without the message"
    );

    let rows: Vec<(String, String)> = {
        let conn = db.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT target_relpath, sha256 FROM changes WHERE request_id = ?1")
            .unwrap();
        let rows = stmt
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        rows.collect::<Result<Vec<_>, _>>().unwrap()
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, "csgo/maps/de_staged.bsp");
    assert_eq!(
        rows[0].1.len(),
        64,
        "the hash is recorded for the apply step"
    );
}

#[tokio::test]
async fn a_player_cannot_upload() {
    let state = state();
    let id = approved_request(&state).await;
    let server = TestServer::new(web::router(state));
    let (session, token) = sign_in(&server, "timmy", &format!("/requests/{id}")).await;
    let form = MultipartForm::new()
        .add_text("csrf", token)
        .add_part("file", Part::bytes(map_zip()).file_name("de_staged.zip"));
    server
        .post(&format!("/requests/{id}/upload"))
        .add_header("cookie", format!("armourer_session={session}"))
        .multipart(form)
        .await
        .assert_status(StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn anything_that_is_not_a_zip_is_refused() {
    let state = state();
    let id = approved_request(&state).await;
    let server = TestServer::new(web::router(state));
    let (session, token) = sign_in(&server, "boss", &format!("/requests/{id}")).await;
    let form = MultipartForm::new().add_text("csrf", token).add_part(
        "file",
        Part::bytes(b"<?php evil(); ?>".to_vec()).file_name("shell.php"),
    );
    let response = server
        .post(&format!("/requests/{id}/upload"))
        .add_header("cookie", format!("armourer_session={session}"))
        .multipart(form)
        .await;
    response.assert_status(StatusCode::BAD_REQUEST);
    assert!(response.text().contains(".zip"), "it says what it wanted");
}

#[tokio::test]
async fn too_big_is_refused_before_the_whole_thing_is_read() {
    let state = state();
    let id = approved_request(&state).await;
    let server = TestServer::new(web::router(state));
    let (session, token) = sign_in(&server, "boss", &format!("/requests/{id}")).await;
    // The config for these tests allows 1 MB.
    let big = vec![b'x'; 2 * 1024 * 1024];
    let form = MultipartForm::new()
        .add_text("csrf", token)
        .add_part("file", Part::bytes(big).file_name("huge.zip"));
    server
        .post(&format!("/requests/{id}/upload"))
        .add_header("cookie", format!("armourer_session={session}"))
        .multipart(form)
        .await
        .assert_status(StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn only_an_approved_request_can_be_staged() {
    let state = state();
    let boss = users::by_username(&state.db, "boss").unwrap().unwrap();
    let pending = requests::create(
        &state.db,
        Kind::MapZip,
        "de_pending",
        "not approved yet, so nothing should be fetched",
        Some("https://example.com/x.zip"),
        boss.id,
    )
    .unwrap();
    let server = TestServer::new(web::router(state));
    let (session, token) = sign_in(&server, "boss", &format!("/requests/{}", pending.id)).await;
    let form = MultipartForm::new()
        .add_text("csrf", token)
        .add_part("file", Part::bytes(map_zip()).file_name("de_pending.zip"));
    let response = server
        .post(&format!("/requests/{}/upload", pending.id))
        .add_header("cookie", format!("armourer_session={session}"))
        .multipart(form)
        .await;
    response.assert_status(StatusCode::BAD_REQUEST);
    assert!(
        response.text().contains("approve"),
        "it says what to do first"
    );
}
