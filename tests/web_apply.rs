//! The apply button. These tests are about the order of operations and about what happens
//! when the server does not come back — the case nobody notices until a player does.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::http::StatusCode;
use axum_test::{TestResponse, TestServer};

use armourer::auth::{Role, users};
use armourer::config::Config;
use armourer::db::Db;
use armourer::game::Status;
use armourer::game::control::Control;
use armourer::game::poller::{Snapshot, StatusCache};
use armourer::game::proc::HostMetrics;
use armourer::mods::{apply, requests, stage};
use armourer::web::{self, AppState, limiter::LoginAttempts};

const PW: &str = "a-long-enough-password";

struct Test {
    server: TestServer,
    state: AppState,
    game: PathBuf,
    session: String,
    csrf: String,
}

fn fake_bin() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("armourer-apply-fake-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["sudo", "systemctl"] {
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fake-bin")
            .join(name);
        std::os::unix::fs::symlink(&src, dir.join(name)).unwrap();
    }
    dir
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::File::create(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

/// A test where the game folder and the state folder are real temporary directories, so a
/// rollback can actually be checked on disk.
async fn setup() -> Test {
    let root = std::env::temp_dir().join(format!("armourer-apply-{}", uuid::Uuid::new_v4()));
    let game = root.join("game");
    let state_dir = root.join("state");
    std::fs::create_dir_all(&game).unwrap();

    let config = Config::parse(&format!(
        r#"
listen = "127.0.0.1:0"
base_url = "http://arm.test"
allow_insecure_http = true
data_dir = "{root}"
state_dir = "{state}"
game_dir = "{game}"
apply_verify_secs = 1
snapshot_keep = 2
container_unit = "csgo"
env_file = "/dev/null"
"#,
        root = root.display(),
        state = state_dir.display(),
        game = game.display(),
    ))
    .unwrap();
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    users::create(&db, "boss", "Boss", PW, Role::Admin).unwrap();
    users::create(&db, "timmy", "Timmy", PW, Role::Player).unwrap();

    let state = AppState {
        config: Arc::new(config),
        db: Arc::new(db),
        cache: StatusCache::new(),
        control: Arc::new(Control::for_test("csgo", &fake_bin()).unwrap()),
        attempts: Arc::new(LoginAttempts::default()),
        notify: armourer::notify::Notifier::disabled(),
        control_busy: Arc::new(tokio::sync::Mutex::new(())),
    };
    let server = TestServer::new(web::router(state.clone()));

    let page = server.get("/login").await;
    let token = csrf_token(&page.text());
    let csrf = cookie(&page, "armourer_csrf").unwrap();
    let signed_in = server
        .post("/login")
        .add_header("cookie", format!("armourer_csrf={csrf}"))
        .form(&[
            ("csrf", token.as_str()),
            ("next", "/requests"),
            ("username", "boss"),
            ("password", PW),
        ])
        .await;
    let session = cookie(&signed_in, "armourer_session").unwrap();
    let page = server
        .get("/requests")
        .add_header("cookie", format!("armourer_session={session}"))
        .await;
    let csrf = csrf_token(&page.text());
    Test {
        server,
        state,
        game,
        session,
        csrf,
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

/// A request that has been approved and staged, with the file really on disk.
fn staged_request(test: &Test, map: &str, existing: Option<&[u8]>) -> i64 {
    let boss = users::by_username(&test.state.db, "boss").unwrap().unwrap();
    let id = requests::create(
        &test.state.db,
        requests::Kind::Other,
        map,
        "a request used by the apply tests, so the change rows point at something",
        None,
        boss.id,
    )
    .unwrap()
    .id;
    requests::transition(
        &test.state.db,
        id,
        requests::Status::Approved,
        Some(boss.id),
        None,
    )
    .unwrap();

    let relpath = format!("csgo/maps/{map}.bsp");
    let staged_path = test
        .state
        .config
        .state_dir
        .join("staging")
        .join(id.to_string());
    std::fs::create_dir_all(&staged_path).unwrap();
    let file_path = staged_path.join(format!("{map}.bsp"));
    write(&file_path, b"the new map");
    if let Some(old) = existing {
        write(&test.game.join(&relpath), old);
    }

    let bytes = std::fs::read(&file_path).unwrap();
    let sha: String = {
        use sha2::Digest;
        sha2::Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    stage::record(
        &test.state.db,
        id,
        "map",
        &stage::StagedFile {
            staged_path: file_path,
            target_relpath: relpath,
            sha256: sha,
            size_bytes: bytes.len() as u64,
        },
    )
    .unwrap();
    requests::transition(
        &test.state.db,
        id,
        requests::Status::Staged,
        Some(boss.id),
        None,
    )
    .unwrap();
    id
}

fn status_up() -> Snapshot {
    Snapshot {
        status: Status {
            up: true,
            hostname: "test".into(),
            map: "de_twin2".into(),
            players: vec![],
            max_players: 10,
            tickrate: Some(128),
            checked_at: "now".into(),
            problem: None,
            degraded: None,
        },
        metrics: HostMetrics::default(),
        unit: "csgo".into(),
        unit_state: "active".into(),
        started_at: Some("a-fresh-start".into()),
    }
}

async fn post(test: &Test, path: &str) -> TestResponse {
    test.server
        .post(path)
        .add_header("cookie", format!("armourer_session={}", test.session))
        .form(&[("csrf", test.csrf.as_str())])
        .await
}

#[tokio::test]
async fn applying_copies_the_files_in_and_remembers_a_backup() {
    let test = setup().await;
    let id = staged_request(&test, "de_fresh", None);

    // The server answers again a moment after the restart, which is what "verify" waits for.
    let cache = test.state.cache.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        cache.store(status_up(), vec![]).await;
    });

    let response = post(&test, &format!("/requests/{id}/apply")).await;
    response.assert_status_ok();
    assert!(response.text().contains("Applied 1 file(s)"));

    assert!(
        test.game.join("csgo/maps/de_fresh.bsp").exists(),
        "the map is on the server"
    );
    let request = requests::by_id(&test.state.db, id).unwrap();
    assert_eq!(request.status, requests::Status::Applied);
    assert_eq!(apply::for_request(&test.state.db, id).unwrap().len(), 1);
}

#[test]
fn a_server_that_does_not_come_back_gets_its_old_files_back() {
    // Single-threaded on purpose: this test drives a whole apply, including the wait.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let test = setup().await;
        // An old map is already installed, and the new one is staged.
        let id = staged_request(&test, "de_broken", Some(b"the map that worked"));

        // Nothing ever comes back up: apply_verify_secs is 1 second.
        let response = post(&test, &format!("/requests/{id}/apply")).await;
        response.assert_status(StatusCode::BAD_REQUEST);
        assert!(response.text().contains("did not come back"), "it says why");

        assert_eq!(
            std::fs::read(test.game.join("csgo/maps/de_broken.bsp")).unwrap(),
            b"the map that worked",
            "the old map is back, not the one that broke the server"
        );
        let request = requests::by_id(&test.state.db, id).unwrap();
        assert_eq!(request.status, requests::Status::Failed);
    });
}

#[tokio::test]
async fn a_rollback_removes_a_map_that_was_not_there_before() {
    let test = setup().await;
    let id = staged_request(&test, "de_temp", None);
    let cache = test.state.cache.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        cache.store(status_up(), vec![]).await;
    });
    post(&test, &format!("/requests/{id}/apply")).await;
    assert!(test.game.join("csgo/maps/de_temp.bsp").exists());

    let response = post(&test, &format!("/requests/{id}/rollback")).await;
    response.assert_status_ok();
    assert!(
        !test.game.join("csgo/maps/de_temp.bsp").exists(),
        "undoing an install deletes the file it added"
    );
    assert_eq!(
        requests::by_id(&test.state.db, id).unwrap().status,
        requests::Status::RolledBack
    );
}

#[tokio::test]
async fn a_player_cannot_apply_anything() {
    let test = setup().await;
    let id = staged_request(&test, "de_nope", None);
    let page = test.server.get("/login").await;
    let token = csrf_token(&page.text());
    let csrf = cookie(&page, "armourer_csrf").unwrap();
    let signed_in = test
        .server
        .post("/login")
        .add_header("cookie", format!("armourer_csrf={csrf}"))
        .form(&[
            ("csrf", token.as_str()),
            ("next", "/requests"),
            ("username", "timmy"),
            ("password", PW),
        ])
        .await;
    let session = cookie(&signed_in, "armourer_session").unwrap();
    test.server
        .post(&format!("/requests/{id}/apply"))
        .add_header("cookie", format!("armourer_session={session}"))
        .form(&[("csrf", csrf.as_str())])
        .await
        .assert_status(StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_file_that_changed_after_staging_is_not_installed() {
    let test = setup().await;
    let id = staged_request(&test, "de_swapped", None);
    // Someone edits the staged file after it was checked.
    let staged = apply::staged_files(&test.state.db, id).unwrap();
    write(
        &staged[0].staged_path,
        b"a different map than the one that was approved",
    );

    let response = post(&test, &format!("/requests/{id}/apply")).await;
    response.assert_status(StatusCode::BAD_REQUEST);
    assert!(
        response.text().contains("hash changed"),
        "it says what is wrong"
    );
    assert!(
        !test.game.join("csgo/maps/de_swapped.bsp").exists(),
        "nothing was copied"
    );
}

#[tokio::test]
async fn the_backups_page_lists_what_was_taken_and_can_put_it_back() {
    let test = setup().await;
    let id = staged_request(&test, "de_listed", None);
    let cache = test.state.cache.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        cache.store(status_up(), vec![]).await;
    });
    post(&test, &format!("/requests/{id}/apply")).await;

    let page = test
        .server
        .get("/backups")
        .add_header("cookie", format!("armourer_session={}", test.session))
        .await;
    page.assert_status_ok();
    assert!(
        page.text().contains("de_listed"),
        "the backup says what it was for"
    );

    let backup_id = apply::for_request(&test.state.db, id).unwrap()[0].id;
    let response = test
        .server
        .post(&format!("/backups/{backup_id}/restore"))
        .add_header("cookie", format!("armourer_session={}", test.session))
        .form(&[("csrf", test.csrf.as_str())])
        .await;
    response.assert_status_ok();
    assert!(
        response.text().contains("restored"),
        "it says what happened"
    );
    assert!(
        !test.game.join("csgo/maps/de_listed.bsp").exists(),
        "putting the backup back removed the map"
    );

    // The same backup twice is a mistake, not a second undo.
    let again = test
        .server
        .post(&format!("/backups/{backup_id}/restore"))
        .add_header("cookie", format!("armourer_session={}", test.session))
        .form(&[("csrf", test.csrf.as_str())])
        .await;
    assert_eq!(
        again.status_code(),
        StatusCode::BAD_REQUEST,
        "a used backup is refused"
    );
}

#[tokio::test]
async fn a_player_cannot_see_the_backups_page() {
    let test = setup().await;
    let page = test.server.get("/login").await;
    let token = csrf_token(&page.text());
    let csrf = cookie(&page, "armourer_csrf").unwrap();
    let signed_in = test
        .server
        .post("/login")
        .add_header("cookie", format!("armourer_csrf={csrf}"))
        .form(&[
            ("csrf", token.as_str()),
            ("next", "/backups"),
            ("username", "timmy"),
            ("password", PW),
        ])
        .await;
    let session = cookie(&signed_in, "armourer_session").unwrap();
    test.server
        .get("/backups")
        .add_header("cookie", format!("armourer_session={session}"))
        .await
        .assert_status(StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn only_a_staged_request_can_be_applied() {
    let test = setup().await;
    let boss = users::by_username(&test.state.db, "boss").unwrap().unwrap();
    let pending = requests::create(
        &test.state.db,
        requests::Kind::Other,
        "de_pending",
        "nothing staged, so applying should be refused out of hand",
        None,
        boss.id,
    )
    .unwrap();
    let response = post(&test, &format!("/requests/{}/apply", pending.id)).await;
    response.assert_status(StatusCode::BAD_REQUEST);
    assert!(
        response.text().contains("nothing staged"),
        "it says what to do first"
    );
}

#[tokio::test]
async fn the_newest_backup_needs_a_second_thought_before_it_is_deleted() {
    let test = setup().await;
    let id = staged_request(&test, "de_too_new", None);
    let cache = test.state.cache.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        cache.store(status_up(), vec![]).await;
    });
    post(&test, &format!("/requests/{id}/apply")).await;
    let backup = apply::for_request(&test.state.db, id).unwrap()[0].clone();

    let refused = test
        .server
        .post(&format!("/backups/{}/delete", backup.id))
        .add_header("cookie", format!("armourer_session={}", test.session))
        .form(&[("csrf", test.csrf.as_str())])
        .await;
    refused.assert_status_bad_request();
    assert!(
        refused.text().contains("no way back"),
        "it explains why it said no: {}",
        refused.text()
    );
    assert!(backup.path.exists(), "refusing deletes nothing");

    let deleted = test
        .server
        .post(&format!("/backups/{}/delete", backup.id))
        .add_header("cookie", format!("armourer_session={}", test.session))
        .form(&[("csrf", test.csrf.as_str()), ("confirm", "1")])
        .await;
    deleted.assert_status_ok();
    assert!(
        !backup.path.exists(),
        "the saved files go as well as the row"
    );
    assert!(apply::by_id(&test.state.db, backup.id).unwrap().is_none());
}

#[tokio::test]
async fn the_backups_page_shows_snapshots_and_which_ones_retention_will_take() {
    let test = setup().await;
    for _ in 0..4 {
        armourer::mods::snapshot::take(
            &test.state.db,
            &test.state.config.state_dir,
            &test.state.config.game_dir,
            None,
            None,
            1024 * 1024 * 1024,
        )
        .unwrap();
    }
    let page = test
        .server
        .get("/backups")
        .add_header("cookie", format!("armourer_session={}", test.session))
        .await;
    page.assert_status_ok();
    assert!(
        page.text().contains("gone at the next snapshot"),
        "the two that retention will delete are marked, so nothing vanishes by surprise"
    );
    assert!(page.text().contains("Snapshots"));
}

/// The same snapshot with someone on the server.
fn status_busy() -> Snapshot {
    let mut snapshot = status_up();
    snapshot.status.players = vec![armourer::game::Player {
        name: "Timmy".into(),
        steamid: Some("STEAM_0:1:1".into()),
        score: 0,
        seconds_on_server: 12,
    }];
    snapshot
}

fn waits(test: &Test) -> Vec<i64> {
    armourer::mods::queue::waits(&test.state.db)
        .unwrap()
        .into_iter()
        .map(|wait| wait.request_id)
        .collect()
}

#[tokio::test]
async fn a_staged_request_can_be_queued_for_when_the_server_empties() {
    let test = setup().await;
    let id = staged_request(&test, "de_queued", None);
    let response = post(&test, &format!("/requests/{id}/wait-empty")).await;
    response.assert_status_ok();
    assert_eq!(waits(&test), vec![id], "it is on the list");
    assert_eq!(
        requests::by_id(&test.state.db, id).unwrap().status,
        requests::Status::Staged,
        "queueing applies nothing yet"
    );
    assert!(
        !test.game.join("csgo/maps/de_queued.bsp").exists(),
        "and no files moved"
    );

    let page = test
        .server
        .get(&format!("/requests/{id}"))
        .add_header("cookie", format!("armourer_session={}", test.session))
        .await;
    assert!(
        page.text().contains("waiting for the server to empty"),
        "the page says what it is doing"
    );
}

#[tokio::test]
async fn a_request_that_is_not_staged_cannot_be_queued() {
    let test = setup().await;
    let id = requests::create(
        &test.state.db,
        requests::Kind::Other,
        "de_not_staged",
        "a request that was never staged",
        None,
        users::by_username(&test.state.db, "boss")
            .unwrap()
            .unwrap()
            .id,
    )
    .unwrap()
    .id;
    let response = post(&test, &format!("/requests/{id}/wait-empty")).await;
    response.assert_status_bad_request();
    assert!(waits(&test).is_empty());
}

#[tokio::test]
async fn the_waiter_waits_while_anyone_is_on_and_applies_the_moment_they_leave() {
    let test = setup().await;
    let id = staged_request(&test, "de_late", None);
    post(&test, &format!("/requests/{id}/wait-empty")).await;

    // Someone is still playing: nothing happens.
    test.state.cache.store(status_busy(), vec![]).await;
    armourer::web::waiter::tick(&test.state).await;
    assert_eq!(waits(&test), vec![id], "still waiting");
    assert!(!test.game.join("csgo/maps/de_late.bsp").exists());

    // The last player logs off, and a moment later the apply's restart lands and the server
    // answers again with a newer start time — which is what "came back" means.
    test.state.cache.store(status_up(), vec![]).await;
    let cache = test.state.cache.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let mut back = status_up();
        back.started_at = Some("a-fresher-start".into());
        cache.store(back, vec![]).await;
    });
    armourer::web::waiter::tick(&test.state).await;
    assert!(waits(&test).is_empty(), "the wait is finished");
    assert!(
        test.game.join("csgo/maps/de_late.bsp").exists(),
        "the change went on when the server emptied"
    );
    assert_eq!(
        requests::by_id(&test.state.db, id).unwrap().status,
        requests::Status::Applied
    );
}

#[tokio::test]
async fn a_wait_that_runs_out_leaves_the_change_staged_and_says_so() {
    let test = setup().await;
    let id = staged_request(&test, "de_never", None);
    post(&test, &format!("/requests/{id}/wait-empty")).await;
    // Force the deadline into the past rather than waiting an hour in a test.
    test.state
        .db
        .conn
        .lock()
        .unwrap()
        .execute(
            "UPDATE apply_waits SET expires_at = ?1 WHERE request_id = ?2",
            rusqlite::params![armourer::db::ids::now_plus_minutes(-1), id],
        )
        .unwrap();

    armourer::web::waiter::tick(&test.state).await;
    assert!(waits(&test).is_empty(), "the expired wait is off the list");
    assert_eq!(
        requests::by_id(&test.state.db, id).unwrap().status,
        requests::Status::Staged,
        "expiry cancels; it does not force the change through"
    );
    assert!(!test.game.join("csgo/maps/de_never.bsp").exists());
    let actions: Vec<String> = test
        .state
        .db
        .conn
        .lock()
        .unwrap()
        .prepare("SELECT action FROM actions WHERE action = 'request.wait.expired'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(
        actions.len(),
        1,
        "the admin who asked is told, and it is written down"
    );
}

#[tokio::test]
async fn stopping_the_wait_is_a_plain_cancel() {
    let test = setup().await;
    let id = staged_request(&test, "de_cancelled", None);
    post(&test, &format!("/requests/{id}/wait-empty")).await;
    let response = post(&test, &format!("/requests/{id}/cancel-wait")).await;
    response.assert_status_ok();
    assert!(waits(&test).is_empty());
    assert_eq!(
        requests::by_id(&test.state.db, id).unwrap().status,
        requests::Status::Staged
    );

    // Cancelling something that was not waiting is a mistake worth reporting.
    let twice = post(&test, &format!("/requests/{id}/cancel-wait")).await;
    twice.assert_status_bad_request();
}
