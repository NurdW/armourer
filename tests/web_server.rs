//! The server-control page: the only buttons that change anything outside the database.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::http::StatusCode;
use axum_test::TestServer;

use armourer::auth::{Role, users};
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
    let dir = fake_bin();
    AppState {
        config: Arc::new(config),
        db: Arc::new(db),
        cache: StatusCache::new(),
        control: Arc::new(Control::for_test("csgo", &dir).unwrap()),
        attempts: Arc::new(LoginAttempts::default()),
        notify: armourer::notify::Notifier::disabled(),
        control_busy: Arc::new(tokio::sync::Mutex::new(())),
    }
}

/// The same fake `sudo`/`systemctl` the control tests use, so nothing here needs root.
fn fake_bin() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("armourer-web-fake-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    for name in ["sudo", "systemctl"] {
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fake-bin")
            .join(name);
        std::os::unix::fs::symlink(&src, dir.join(name)).unwrap();
    }
    dir
}

fn cookie(res: &axum_test::TestResponse, name: &str) -> Option<String> {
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
            ("next", "/server"),
            ("username", name),
            ("password", PW),
        ])
        .await;
    cookie(&response, "armourer_session").expect("session cookie")
}

#[tokio::test]
async fn an_admin_can_restart_and_it_is_written_down() {
    let state = state();
    let db = state.db.clone();
    let server = TestServer::new(web::router(state));
    let session = sign_in(&server, "boss").await;
    let page = server
        .get("/server")
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    let token = csrf_token(&page.text());

    let response = server
        .post("/server")
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[("csrf", token.as_str()), ("action", "restart")])
        .await;
    response.assert_status_ok();
    assert!(
        response.text().contains("restarted"),
        "the page says what happened"
    );

    let actions = armourer::web::audit::recent(&db, 5).unwrap();
    let restart = actions
        .iter()
        .find(|(_, action, ..)| action == "server.restart")
        .expect("the restart is in the audit log");
    assert_eq!(restart.0, "boss", "and it names who did it");
}

#[tokio::test]
async fn a_player_cannot_touch_the_server_buttons() {
    let server = TestServer::new(web::router(state()));
    let session = sign_in(&server, "timmy").await;
    server
        .get("/server")
        .add_header("cookie", format!("armourer_session={session}"))
        .await
        .assert_status(StatusCode::FORBIDDEN);
    server
        .post("/server")
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[("csrf", "whatever"), ("action", "stop")])
        .await
        .assert_status(StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn one_operation_at_a_time() {
    // Hold the guard the way a running restart would hold it.
    let state = state();
    let busy = state.control_busy.clone();
    let held = busy.try_lock().ok();
    assert!(held.is_some());
    let server = TestServer::new(web::router(state));
    let session = sign_in(&server, "boss").await;
    let page = server
        .get("/server")
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    let token = csrf_token(&page.text());

    let response = server
        .post("/server")
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[("csrf", token.as_str()), ("action", "restart")])
        .await;
    response.assert_status(StatusCode::CONFLICT);
    assert!(response.text().contains("already doing something"));
}

#[tokio::test]
async fn an_action_we_do_not_know_is_refused_before_anything_runs() {
    let server = TestServer::new(web::router(state()));
    let session = sign_in(&server, "boss").await;
    let page = server
        .get("/server")
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    let token = csrf_token(&page.text());
    server
        .post("/server")
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[("csrf", token.as_str()), ("action", "reboot -now")])
        .await
        .assert_status(StatusCode::BAD_REQUEST);
}

#[test]
fn the_log_stream_tells_proxies_not_to_buffer_it() {
    // Caddy sits in front of armourer. If a proxy buffers the stream the log page looks dead.
    let headers = armourer::web::pages::logs::SSE_HEADERS;
    assert!(headers.contains(&("cache-control", "no-store")));
    assert!(headers.contains(&("x-accel-buffering", "no")));
}
