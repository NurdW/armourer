//! The apply flow on its own, with no web page in the way.
//!
//! These are the promises `arm apply` and the Apply button both make, so they are tested
//! against the code they share rather than twice through two front doors.

use std::path::{Path, PathBuf};

use armourer::auth::Role;
use armourer::auth::users;
use armourer::config::Config;
use armourer::db::Db;
use armourer::game::control::Control;
use armourer::game::poller::StatusCache;
use armourer::mods::{queue, requests, stage};
use armourer::notify::Notifier;

struct Test {
    db: Db,
    config: Config,
    control: Control,
    cache: StatusCache,
    notify: Notifier,
    boss_id: i64,
    game: PathBuf,
    _keep: tempfile::TempDir,
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

async fn setup() -> Test {
    let dir = tempfile::tempdir().unwrap();
    let game = dir.path().join("serverfiles");
    std::fs::create_dir_all(game.join("csgo/maps")).unwrap();
    let config = Config::parse(&format!(
        r#"
listen = "127.0.0.1:0"
base_url = "http://arm.test"
allow_insecure_http = true
data_dir = "{root}/serverfiles"
state_dir = "{root}/state"
game_dir = "{game}"
env_file = "/dev/null"
sudo_path = "/bin/true"
systemctl_path = "/bin/true"
"#,
        root = dir.path().display(),
        game = game.display(),
    ))
    .unwrap();
    std::fs::create_dir_all(&config.state_dir).unwrap();
    let db = Db::open(&config.state_dir.join("armourer.db")).unwrap();
    db.migrate().unwrap();
    let boss = users::create(&db, "boss", "Boss", "hunter2hunter2", Role::Admin).unwrap();
    Test {
        db,
        control: Control::from_config(&config).unwrap(),
        cache: StatusCache::new(),
        notify: Notifier::from_config(&config).unwrap(),
        boss_id: boss.id,
        game,
        config,
        _keep: dir,
    }
}

fn flow(test: &Test) -> queue::Flow<'_> {
    queue::Flow {
        db: &test.db,
        config: &test.config,
        control: &test.control,
        cache: &test.cache,
        notify: &test.notify,
        actor: None,
    }
}

/// Approve a request and put a file in its staging folder, the way the stage step does.
fn staged(test: &Test, map: &str) -> i64 {
    let id = requests::create(
        &test.db,
        requests::Kind::Other,
        map,
        "a request used by the queue tests",
        None,
        test.boss_id,
    )
    .unwrap()
    .id;
    requests::transition(
        &test.db,
        id,
        requests::Status::Approved,
        Some(test.boss_id),
        None,
    )
    .unwrap();

    let folder = test.config.state_dir.join("staging").join(id.to_string());
    write(&folder.join(format!("{map}.bsp")), b"the new map");
    let file = folder.join(format!("{map}.bsp"));
    let bytes = std::fs::read(&file).unwrap();
    let sha: String = {
        use sha2::Digest;
        sha2::Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    };
    stage::record(
        &test.db,
        id,
        "map",
        &stage::StagedFile {
            staged_path: file,
            target_relpath: format!("csgo/maps/{map}.bsp"),
            sha256: sha,
            size_bytes: bytes.len() as u64,
        },
    )
    .unwrap();
    requests::transition(
        &test.db,
        id,
        requests::Status::Staged,
        Some(test.boss_id),
        None,
    )
    .unwrap();
    id
}

#[test]
fn an_empty_queue_says_so_without_touching_anything() {
    // `block_on` because the flow is async; the runtime here is the same one the CLI builds.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let test = setup().await;
        assert!(
            queue::waiting(&test.db).unwrap().is_empty(),
            "nothing is staged to begin with"
        );
    });
}

#[test]
fn a_request_that_is_not_staged_cannot_be_applied_from_the_command_line() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let test = setup().await;
        let id = requests::create(
            &test.db,
            requests::Kind::Other,
            "de_thrown_in_at_the_last_minute",
            "approved but never staged",
            None,
            test.boss_id,
        )
        .unwrap()
        .id;
        requests::transition(
            &test.db,
            id,
            requests::Status::Approved,
            Some(test.boss_id),
            None,
        )
        .unwrap();

        let outcome = queue::apply_one(&flow(&test), id, false).await;
        assert!(
            matches!(outcome, queue::Outcome::Refused { .. }),
            "an approved-but-not-staged request is refused, got {outcome:?}"
        );
        assert!(
            outcome.sentence().contains("not staged"),
            "and says so plainly: {}",
            outcome.sentence()
        );
        assert_eq!(
            requests::by_id(&test.db, id).unwrap().status,
            requests::Status::Approved,
            "refusing changes nothing about the request"
        );
    });
}

#[test]
fn a_dry_run_names_the_files_and_leaves_the_server_alone() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let test = setup().await;
        let id = staged(&test, "de_dryrun");
        let outcome = queue::apply_one(&flow(&test), id, true).await;
        match &outcome {
            queue::Outcome::Planned { title, files } => {
                assert_eq!(title, "de_dryrun");
                assert_eq!(files.len(), 1);
                assert!(
                    files[0].contains("csgo/maps/de_dryrun.bsp"),
                    "the dry run names where the file would go: {files:?}"
                );
            }
            other => panic!("expected a plan, got {other:?}"),
        }
        assert!(
            !test.game.join("csgo/maps/de_dryrun.bsp").exists(),
            "a dry run must not install anything"
        );
        assert_eq!(
            requests::by_id(&test.db, id).unwrap().status,
            requests::Status::Staged,
            "a dry run leaves the request waiting for the real thing"
        );
        assert!(
            backup_rows(&test).is_empty(),
            "a dry run takes no backup either"
        );
    });
}

fn backup_rows(test: &Test) -> Vec<String> {
    let conn = test.db.conn.lock().unwrap();
    let mut stmt = conn.prepare("SELECT path FROM backups").unwrap();
    stmt.query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .flatten()
        .collect()
}
