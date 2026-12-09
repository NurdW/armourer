//! The in-game admin list: parsing SourceMod's block format, and the two-step write.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::http::StatusCode;
use axum_test::{TestResponse, TestServer};

use armourer::auth::{Role, users};
use armourer::config::Config;
use armourer::db::Db;
use armourer::game::control::Control;
use armourer::game::poller::StatusCache;
use armourer::mods::sourcemod_admins::{self, Admins};
use armourer::web::{self, AppState, limiter::LoginAttempts};

const PW: &str = "a-long-enough-password";

const SAMPLE: &str = r#""Admins"
{
	// Timmy, he runs the wednesdays
	"STEAM_0:1:1234567"
	{
		"flags"    "z"
		"name"     "Timmy"
	}
	"STEAM_0:0:7654321"
	{
		"flags"    "ab"
		"name"     "Dana"
	}
}
// a note left by the installer
"#;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn the_block_format_round_trips_with_its_comments_and_order() {
    let parsed = sourcemod_admins::parse(SAMPLE);
    assert_eq!(parsed.entries.len(), 2);
    assert_eq!(parsed.entries[0].steam_id, "STEAM_0:1:1234567");
    assert_eq!(parsed.entries[0].name, "Timmy");
    assert_eq!(parsed.entries[0].flags, "z");
    assert_eq!(
        parsed.entries[0].comment.as_deref(),
        Some("Timmy, he runs the wednesdays"),
        "the comment above a block is the reason that entry exists; keeping it is the point"
    );
    assert_eq!(parsed.entries[1].steam_id, "STEAM_0:0:7654321");
    assert_eq!(parsed.entries[1].flags, "ab");
    assert!(
        parsed
            .extras
            .iter()
            .any(|line| line.contains("a note left by the installer")),
        "stray lines are kept, not dropped: {:?}",
        parsed.extras
    );

    let again = sourcemod_admins::parse(&sourcemod_admins::render(&parsed));
    assert_eq!(
        again.entries, parsed.entries,
        "writing then reading gives the same list back"
    );
}

#[test]
fn a_steamid_is_checked_by_shape_because_a_typo_is_a_silent_not_an_admin() {
    assert!(sourcemod_admins::is_valid_steam_id("STEAM_0:1:1234567"));
    assert!(sourcemod_admins::is_valid_steam_id("STEAM_5:0:1"));
    assert!(!sourcemod_admins::is_valid_steam_id("STEAM_0:1:"));
    assert!(!sourcemod_admins::is_valid_steam_id("STEAM_0:2:123"));
    assert!(!sourcemod_admins::is_valid_steam_id("STEAM_9:1:123"));
    assert!(!sourcemod_admins::is_valid_steam_id("76561197960000000"));
    assert!(!sourcemod_admins::is_valid_steam_id(""));
    assert!(!sourcemod_admins::is_valid_steam_id("STEAM_0:1:12a4567"));
}

#[test]
fn the_last_admin_cannot_be_removed_by_accident() {
    let mut admins = sourcemod_admins::parse(SAMPLE);
    sourcemod_admins::remove(&mut admins, "STEAM_0:0:7654321").unwrap();
    let err = sourcemod_admins::remove(&mut admins, "STEAM_0:1:1234567").unwrap_err();
    assert!(err.to_string().contains("only admin"), "it says why: {err}");
    assert_eq!(admins.entries.len(), 1);
}

#[test]
fn adding_checks_the_id_and_refuses_a_duplicate() {
    let mut admins = Admins::default();
    sourcemod_admins::add(&mut admins, "STEAM_0:1:5", "Timmy", "z").unwrap();
    assert_eq!(admins.entries.len(), 1);
    assert!(sourcemod_admins::add(&mut admins, "not-a-steamid", "X", "z").is_err());
    let err = sourcemod_admins::add(&mut admins, "STEAM_0:1:5", "Again", "z").unwrap_err();
    assert!(err.to_string().contains("already on the list"));
    // Flags that are not letters would break the file.
    assert!(sourcemod_admins::add(&mut admins, "STEAM_0:1:6", "Y", "z\"; quit").is_err());
}

struct Test {
    server: TestServer,
    session: String,
    csrf: String,
    file: PathBuf,
    _keep: tempfile::TempDir,
}

async fn setup(sample: Option<&str>) -> Test {
    let dir = tempfile::tempdir().unwrap();
    let game = dir.path().join("serverfiles");
    std::fs::create_dir_all(game.join("csgo")).unwrap();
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
    if let Some(sample) = sample {
        write(&sourcemod_admins::path(&game), sample);
    }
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
    let server = TestServer::new(web::router(state.clone()));
    let page = server.get("/login").await;
    let token = csrf_token(&page.text());
    let csrf = cookie(&page, "armourer_csrf").unwrap();
    let login = server
        .post("/login")
        .add_header("cookie", format!("armourer_csrf={csrf}"))
        .form(&[
            ("csrf", token.as_str()),
            ("next", "/admins"),
            ("username", "boss"),
            ("password", PW),
        ])
        .await;
    let session = cookie(&login, "armourer_session").unwrap();
    let page = server
        .get("/admins")
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    Test {
        server,
        csrf: csrf_token(&page.text()),
        session,
        file: sourcemod_admins::path(&game),
        _keep: dir,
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

async fn post(test: &Test, path: &str, fields: &[(&str, &str)]) -> TestResponse {
    let mut all = vec![("csrf", test.csrf.as_str())];
    all.extend(fields.iter().map(|(k, v)| (*k, *v)));
    test.server
        .post(path)
        .add_header("cookie", format!("armourer_session={}", test.session))
        .form(&all)
        .await
}

#[tokio::test]
async fn the_page_lists_who_is_an_admin_in_the_game() {
    let test = setup(Some(SAMPLE)).await;
    let page = test
        .server
        .get("/admins")
        .add_header("cookie", format!("armourer_session={}", test.session))
        .await;
    page.assert_status_ok();
    assert!(page.text().contains("STEAM_0:1:1234567"));
    assert!(page.text().contains("Timmy"));
    assert!(page.text().contains("Dana"));
}

#[tokio::test]
async fn a_player_cannot_touch_the_in_game_admin_list() {
    let test = setup(Some(SAMPLE)).await;
    let page = test.server.get("/login").await;
    let token = csrf_token(&page.text());
    let csrf = cookie(&page, "armourer_csrf").unwrap();
    let login = test
        .server
        .post("/login")
        .add_header("cookie", format!("armourer_csrf={csrf}"))
        .form(&[
            ("csrf", token.as_str()),
            ("next", "/admins"),
            ("username", "timmy"),
            ("password", PW),
        ])
        .await;
    let session = cookie(&login, "armourer_session").unwrap();
    let page = test
        .server
        .get("/admins")
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    assert_eq!(page.status_code(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn adding_shows_the_file_first_and_writes_nothing_until_confirmed() {
    let test = setup(Some(SAMPLE)).await;
    let preview = post(
        &test,
        "/admins/add",
        &[
            ("steam_id", "STEAM_0:1:99"),
            ("name", "New Person"),
            ("flags", "z"),
        ],
    )
    .await;
    preview.assert_status_ok();
    assert!(
        preview.text().contains("STEAM_0:1:99"),
        "the preview shows the new entry"
    );
    assert!(preview.text().contains("Confirm"));
    let on_disk = std::fs::read_to_string(&test.file).unwrap();
    assert!(
        !on_disk.contains("STEAM_0:1:99"),
        "nothing is written until the second click"
    );

    let written = post(
        &test,
        "/admins/add",
        &[
            ("steam_id", "STEAM_0:1:99"),
            ("name", "New Person"),
            ("flags", "z"),
            ("confirm", "1"),
        ],
    )
    .await;
    written.assert_status_ok();
    let on_disk = std::fs::read_to_string(&test.file).unwrap();
    assert!(on_disk.contains("STEAM_0:1:99"), "{on_disk}");
    assert!(on_disk.contains("Timmy"), "the old entries survive");
    assert!(
        written.text().contains("next time the server restarts"),
        "no rcon here, so it says the change waits for a restart: {}",
        written.text()
    );
}

#[tokio::test]
async fn a_bad_steamid_is_refused_before_any_preview() {
    let test = setup(Some(SAMPLE)).await;
    let response = post(
        &test,
        "/admins/add",
        &[
            ("steam_id", "STEAM_0:9:not-a-number"),
            ("name", "X"),
            ("flags", "z"),
        ],
    )
    .await;
    response.assert_status_bad_request();
    assert!(response.text().contains("STEAM_0:1:1234567"));
}

#[tokio::test]
async fn removing_the_only_admin_is_refused() {
    let only = r#""Admins"
{
	"STEAM_0:1:1"
	{
		"flags"    "z"
		"name"     "Only"
	}
}
"#;
    let test = setup(Some(only)).await;
    let response = post(&test, "/admins/remove", &[("steam_id", "STEAM_0:1:1")]).await;
    response.assert_status_bad_request();
    assert!(response.text().contains("only admin"));
    assert!(
        std::fs::read_to_string(&test.file)
            .unwrap()
            .contains("STEAM_0:1:1")
    );
}
