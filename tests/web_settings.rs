//! The settings page: five values, one file the container reads, and no secrets on screen.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::http::StatusCode;
use axum_test::{TestResponse, TestServer};

use armourer::auth::{Role, users};
use armourer::config::Config;
use armourer::db::Db;
use armourer::game::control::Control;
use armourer::game::poller::StatusCache;
use armourer::mods::settings;
use armourer::web::{self, AppState, limiter::LoginAttempts};

const PW: &str = "a-long-enough-password";
const RCON: &str = "super-secret-rcon";
const WEBHOOK: &str = "https://discord.com/api/webhooks/123/a-very-secret-token";

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

struct Test {
    server: TestServer,
    state: AppState,
    session: String,
    csrf: String,
    file: PathBuf,
    _keep: tempfile::TempDir,
}

async fn setup(extra: &str) -> Test {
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
rcon_password = "{RCON}"

[notify]
discord_webhook = "{WEBHOOK}"
{extra}"#,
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
    let server = TestServer::new(web::router(state.clone()));
    let page = server.get("/login").await;
    let token = csrf_token(&page.text());
    let csrf = cookie(&page, "armourer_csrf").unwrap();
    let login = server
        .post("/login")
        .add_header("cookie", format!("armourer_csrf={csrf}"))
        .form(&[
            ("csrf", token.as_str()),
            ("next", "/settings"),
            ("username", "boss"),
            ("password", PW),
        ])
        .await;
    let session = cookie(&login, "armourer_session").unwrap();
    let page = server
        .get("/settings")
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    let csrf = csrf_token(&page.text());
    let file = settings::path(&state.config.game_dir);
    Test {
        server,
        state,
        session,
        csrf,
        file,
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

async fn save(test: &Test, fields: &[(&str, &str)]) -> axum_test::TestResponse {
    let mut all = vec![("csrf", test.csrf.as_str())];
    all.extend(fields.iter().map(|(k, v)| (*k, *v)));
    test.server
        .post("/settings")
        .add_header("cookie", format!("armourer_session={}", test.session))
        .form(&all)
        .await
}

#[tokio::test]
async fn a_player_cannot_open_the_settings_page() {
    let test = setup("").await;
    let page = server_get(&test, "timmy").await;
    assert_eq!(page.status_code(), StatusCode::FORBIDDEN);
}

async fn server_get(test: &Test, name: &str) -> TestResponse {
    let page = test.server.get("/login").await;
    let token = csrf_token(&page.text());
    let csrf = cookie(&page, "armourer_csrf").unwrap();
    let login = test
        .server
        .post("/login")
        .add_header("cookie", format!("armourer_csrf={csrf}"))
        .form(&[
            ("csrf", token.as_str()),
            ("next", "/settings"),
            ("username", name),
            ("password", PW),
        ])
        .await;
    let session = cookie(&login, "armourer_session").unwrap();
    test.server
        .get("/settings")
        .add_header("cookie", format!("armourer_session={session}"))
        .await
}

#[tokio::test]
async fn the_page_shows_that_a_secret_is_set_without_showing_it() {
    let test = setup("").await;
    let text = test
        .server
        .get("/settings")
        .add_header("cookie", format!("armourer_session={}", test.session))
        .await
        .text();
    assert!(text.contains("rcon password"));
    assert!(text.contains("Discord webhook"));
    assert!(
        !text.contains(RCON),
        "the rcon password must not appear on the page"
    );
    assert!(
        !text.contains(WEBHOOK),
        "the webhook address must not appear on the page"
    );
    assert!(
        !text.contains("name=\"rcon_password\""),
        "and there is no field to change it from a browser"
    );
    assert!(!text.contains("name=\"listen\""));
}

#[tokio::test]
async fn saving_writes_the_file_the_container_actually_reads() {
    let test = setup("").await;
    let response = save(
        &test,
        &[
            ("hostname", "the back room"),
            ("max_players", "16"),
            ("game_type", "0"),
        ],
    )
    .await;
    response.assert_status_ok();
    let text = std::fs::read_to_string(&test.file).unwrap();
    assert!(text.contains("hostname \"the back room\""), "{text}");
    assert!(text.contains("maxplayers 16"), "{text}");
    assert!(
        test.file
            .display()
            .to_string()
            .ends_with("config/server.custom.cfg"),
        "the file is the one the entrypoint execs: {}",
        test.file.display()
    );

    let (values, _) = settings::read(&test.state.config.game_dir).unwrap();
    assert_eq!(
        values.get("hostname").map(String::as_str),
        Some("the back room")
    );
    assert_eq!(values.get("max_players").map(String::as_str), Some("16"));
}

#[tokio::test]
async fn a_value_that_could_end_the_line_is_refused_and_nothing_is_written() {
    let test = setup("").await;
    let response = save(&test, &[("hostname", "x\"; quit; //")]).await;
    response.assert_status_bad_request();
    assert!(
        response.text().contains("quote"),
        "it says which rule was broken: {}",
        response.text()
    );
    assert!(!test.file.exists(), "a refused save writes nothing");
}

#[tokio::test]
async fn a_number_out_of_range_is_refused() {
    let test = setup("").await;
    let response = save(&test, &[("max_players", "99")]).await;
    response.assert_status_bad_request();
    assert!(response.text().contains("between 1 and 32"));

    let response = save(&test, &[("max_players", "twelve")]).await;
    response.assert_status_bad_request();
    assert!(response.text().contains("whole number"));
}

#[tokio::test]
async fn a_line_someone_wrote_by_hand_survives_a_save() {
    let test = setup("").await;
    write(
        &test.file,
        "// my own note\nmp_maxrounds 30\nhostname \"old name\"\n",
    );
    let response = save(&test, &[("hostname", "new name")]).await;
    response.assert_status_ok();
    let text = std::fs::read_to_string(&test.file).unwrap();
    assert!(
        text.contains("mp_maxrounds 30"),
        "armourer must not throw away cvars it does not own: {text}"
    );
    assert!(text.contains("hostname \"new name\""), "{text}");
    assert!(
        !text.contains("old name"),
        "the one it does own is replaced, not duplicated: {text}"
    );
}
