//! The installed page: what the game folder really holds, and whether the rotation plays it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::http::StatusCode;
use axum_test::{TestResponse, TestServer};

use armourer::auth::{Role, users};
use armourer::config::Config;
use armourer::db::Db;
use armourer::game::control::Control;
use armourer::game::poller::StatusCache;
use armourer::mods::{apply, inventory, requests, stage};
use armourer::web::{self, AppState, limiter::LoginAttempts};

const PW: &str = "a-long-enough-password";

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// A game folder that looks like the inside of a container: `serverfiles/csgo/...`.
fn state() -> (AppState, PathBuf, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let game = dir.path().join("serverfiles");
    write(
        &game.join("csgo/addons/sourcemod/plugins/retakes.smx"),
        b"SMC\0",
    );
    write(
        &game.join("csgo/addons/sourcemod/extensions/sbchecker.so"),
        b"\x7fELF",
    );
    write(
        &game.join("csgo/maps/de_mirage_custom.bsp"),
        &vec![0u8; 4096],
    );
    write(
        &game.join("csgo/maps/de_never_rotated.bsp"),
        &vec![0u8; 2048],
    );
    write(
        &game.join("csgo/cfg/maplist.cfg"),
        b"// written by the container on start\nmap de_mirage_custom\nmap de_dust2\n",
    );

    let config = Config::parse(&format!(
        r#"
listen = "127.0.0.1:0"
base_url = "http://arm.test"
allow_insecure_http = true
data_dir = "{root}/serverfiles"
state_dir = "{root}/state"
game_dir = "{game}"
env_file = "/dev/null"
"#,
        root = dir.path().display(),
        game = game.display(),
    ))
    .unwrap();
    std::fs::create_dir_all(&config.state_dir).unwrap();
    let db = Db::open(&config.state_dir.join("armourer.db")).unwrap();
    db.migrate().unwrap();
    users::create(&db, "boss", "Boss", PW, Role::Admin).unwrap();
    users::create(&db, "timmy", "Timmy", PW, Role::Player).unwrap();
    let state = AppState {
        config: Arc::new(config),
        db: Arc::new(db),
        cache: StatusCache::new(),
        control: Arc::new(
            Control::new("csgo", "/usr/bin/true".as_ref(), "/usr/bin/true".as_ref()).unwrap(),
        ),
        attempts: Arc::new(LoginAttempts::default()),
        notify: armourer::notify::Notifier::disabled(),
        control_busy: Arc::new(tokio::sync::Mutex::new(())),
    };
    (state, game, dir)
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
    let start = html.find(MARK).map(|i| i + MARK.len());
    match start {
        Some(i) => html[i..].split('"').next().unwrap().to_string(),
        None => String::new(),
    }
}

async fn signed_in(server: &TestServer, name: &str) -> String {
    let page = server.get("/login").await;
    let token = csrf_token(&page.text());
    let csrf = cookie(&page, "armourer_csrf").unwrap();
    let login = server
        .post("/login")
        .add_header("cookie", format!("armourer_csrf={csrf}"))
        .form(&[
            ("csrf", token.as_str()),
            ("next", "/mods"),
            ("username", name),
            ("password", PW),
        ])
        .await;
    cookie(&login, "armourer_session").expect("session cookie")
}

#[test]
fn the_rotation_is_read_out_of_the_file_the_server_actually_uses() {
    let (_state, game, _dir) = state();
    assert_eq!(
        inventory::rotation(&game),
        vec!["de_mirage_custom".to_string(), "de_dust2".to_string()],
        "comments are dropped and the order is kept"
    );
}

#[test]
fn a_word_that_starts_with_map_is_not_treated_as_a_map() {
    assert_eq!(
        inventory::rotation_from_text("mapchooser 0\nmap de_nuke\n// map fake\n"),
        vec!["de_nuke".to_string()]
    );
}

#[tokio::test]
async fn a_visitor_is_sent_to_sign_in_first() {
    let (state, _game, _dir) = state();
    let server = TestServer::new(web::router(state));
    assert_eq!(
        server.get("/mods").await.status_code(),
        StatusCode::SEE_OTHER
    );
}

#[tokio::test]
async fn the_page_lists_what_is_installed_and_who_asked_for_it() {
    let (state, _game, _dir) = state();
    let db = state.db.clone();
    let boss = users::by_username(&db, "boss").unwrap().unwrap();

    // de_mirage_custom came through armourer; de_never_rotated was dropped in by hand.
    let id = requests::create(
        &db,
        requests::Kind::MapZip,
        "a custom mirage",
        "the spawn is fixed",
        Some("https://example.org/mirage.zip"),
        boss.id,
    )
    .unwrap()
    .id;
    let folder = state.config.state_dir.join("staging").join(id.to_string());
    write(&folder.join("de_mirage_custom.bsp"), b"map");
    stage::record(
        &db,
        id,
        "map",
        &stage::StagedFile {
            staged_path: folder.join("de_mirage_custom.bsp"),
            target_relpath: "csgo/maps/de_mirage_custom.bsp".to_string(),
            sha256: "x".repeat(64),
            size_bytes: 3,
        },
    )
    .unwrap();
    apply::mark(&db, id, "applied", Some(boss.id), None).unwrap();

    let server = TestServer::new(web::router(state));
    let session = signed_in(&server, "timmy").await;
    let text = server
        .get("/mods")
        .add_header("cookie", format!("armourer_session={session}"))
        .await
        .text();

    assert!(text.contains("de_mirage_custom"));
    assert!(text.contains("in the rotation"));
    assert!(
        text.contains("installed, not rotated"),
        "a map nobody will ever play says so"
    );
    assert!(text.contains("a custom mirage"), "and names the request");
    assert!(text.contains("retakes"));
    assert!(text.contains("sbchecker"));
    assert!(text.contains("plugin") && text.contains("extension"));
}

#[tokio::test]
async fn an_empty_game_folder_says_so_instead_of_showing_a_blank_page() {
    let dir = tempfile::tempdir().unwrap();
    let game = dir.path().join("serverfiles");
    std::fs::create_dir_all(game.join("csgo")).unwrap();
    let config = Config::parse(&format!(
        r#"
listen = "127.0.0.1:0"
base_url = "http://arm.test"
allow_insecure_http = true
data_dir = "{root}"
state_dir = "{root}/state"
game_dir = "{game}"
env_file = "/dev/null"
"#,
        root = dir.path().display(),
        game = game.display(),
    ))
    .unwrap();
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    users::create(&db, "boss", "Boss", PW, Role::Admin).unwrap();
    let state = AppState {
        config: Arc::new(config),
        db: Arc::new(db),
        cache: StatusCache::new(),
        control: Arc::new(
            Control::new("csgo", "/usr/bin/true".as_ref(), "/usr/bin/true".as_ref()).unwrap(),
        ),
        attempts: Arc::new(LoginAttempts::default()),
        notify: armourer::notify::Notifier::disabled(),
        control_busy: Arc::new(tokio::sync::Mutex::new(())),
    };
    let server = TestServer::new(web::router(state));
    let session = signed_in(&server, "boss").await;
    let text = server
        .get("/mods")
        .add_header("cookie", format!("armourer_session={session}"))
        .await
        .text();
    assert!(text.contains("No map files"));
    assert!(text.contains("No rotation file"));
}

/// Post a form as a signed-in user, with the CSRF pair the page itself handed out.
async fn post_form(
    server: &TestServer,
    session: &str,
    path: &str,
    fields: &[(&str, &str)],
) -> TestResponse {
    let page = server.get(path).await;
    let token = csrf_token(&page.text());
    let csrf = cookie(&page, "armourer_csrf").unwrap_or_default();
    let mut pairs: Vec<(&str, &str)> = vec![("csrf", token.as_str())];
    pairs.extend_from_slice(fields);
    server
        .post(path)
        .add_header(
            "cookie",
            format!("armourer_session={session}; armourer_csrf={csrf}"),
        )
        .form(&pairs)
        .await
}

#[tokio::test]
async fn an_admin_can_write_the_rotation_the_container_will_actually_use() {
    let (state, game, _dir) = state();
    let server = TestServer::new(web::router(state.clone()));
    let session = signed_in(&server, "boss").await;

    let res = post_form(
        &server,
        &session,
        "/mods/rotation",
        &[("rotation", "map de_mirage_custom\nde_nuke\n")],
    )
    .await;
    assert_eq!(res.status_code(), StatusCode::OK);
    let file = game.parent().unwrap().join("config/maprotation.cfg");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.contains("map de_mirage_custom") && text.contains("map de_nuke"),
        "the host file is what gets written: {text}"
    );
    // The live file is left alone: the container owns it.
    assert!(game.join("csgo/cfg/maplist.cfg").is_file());
    // And the page says what happens next rather than implying it is live.
    assert!(
        res.text().contains("next restart"),
        "the page says when it takes effect"
    );
    let actions: Vec<(String, String)> = {
        let conn = state.db.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT action, detail FROM actions ORDER BY id")
            .unwrap();
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap();
        rows.map(|row| row.unwrap()).collect()
    };
    assert!(
        actions.iter().any(|(action, _)| action == "rotation.save"),
        "the write is audited: {actions:?}"
    );
}

#[tokio::test]
async fn a_rotation_that_would_leave_the_server_with_no_maps_is_refused() {
    let (state, game, _dir) = state();
    let server = TestServer::new(web::router(state));
    let session = signed_in(&server, "boss").await;
    let res = post_form(
        &server,
        &session,
        "/mods/rotation",
        &[("rotation", "// gone\n")],
    )
    .await;
    assert_eq!(
        res.status_code(),
        StatusCode::OK,
        "refused with a message, not a crash"
    );
    assert!(
        res.text().contains("not saved"),
        "the page says it was refused"
    );
    assert!(
        !game
            .parent()
            .unwrap()
            .join("config/maprotation.cfg")
            .exists(),
        "nothing was written"
    );
}

#[tokio::test]
async fn a_player_sees_the_rotation_but_cannot_change_it() {
    let (state, game, _dir) = state();
    let server = TestServer::new(web::router(state));
    let session = signed_in(&server, "timmy").await;

    let page = server
        .get("/mods")
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    assert!(
        !page.text().contains("name=\"rotation\""),
        "no editor for a player"
    );

    let res = post_form(
        &server,
        &session,
        "/mods/rotation",
        &[("rotation", "de_nuke\n")],
    )
    .await;
    assert!(
        res.status_code() == StatusCode::FORBIDDEN || res.status_code() == StatusCode::SEE_OTHER,
        "a player cannot post it: {:?}",
        res.status_code()
    );
    assert!(
        !game
            .parent()
            .unwrap()
            .join("config/maprotation.cfg")
            .exists(),
        "and nothing was written"
    );
}
