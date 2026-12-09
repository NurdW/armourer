//! `arm backup` — one archive you can put back when something is wrong and you are not sure
//! what is wrong with it.

use std::path::{Path, PathBuf};

use armourer::auth::Role;
use armourer::auth::users;
use armourer::config::Config;
use armourer::db::Db;
use armourer::mods::snapshot;

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// A layout that matches the container: `<mount>/config` next to `<mount>/serverfiles/csgo`.
fn setup() -> (tempfile::TempDir, Config) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let game = root.join("serverfiles");
    write(
        &game.join("csgo/addons/sourcemod/plugins/retakes.smx"),
        b"SMC\0plugin",
    );
    write(
        &game.join("csgo/addons/sourcemod/extensions/sbchecker.so"),
        b"\x7fELF",
    );
    write(&game.join("csgo/maps/de_overpass_2024.bsp"), b"map bytes");
    write(&game.join("csgo/maps/de_overpass_2024.nav"), b"nav bytes");
    // Stock maps are not loose files, and the engine's own folders are not ours to back up.
    write(&game.join("csgo/maps/cfg/some_engine_file.cfg"), b"engine");
    write(&root.join("config/server.custom.cfg"), b"mp_maxrounds 30");
    write(&root.join("config/maprotation.cfg"), b"map de_mirage\n");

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
        root = root.display(),
        game = game.display(),
    ))
    .unwrap();
    std::fs::create_dir_all(&config.state_dir).unwrap();
    (dir, config)
}

#[test]
fn a_snapshot_holds_the_plugins_the_maps_the_host_config_and_a_working_database() {
    let (_keep, config) = setup();
    let db = Db::open(&config.state_dir.join("armourer.db")).unwrap();
    db.migrate().unwrap();
    let boss = users::create(&db, "boss", "Boss", "hunter2hunter2", Role::Admin).unwrap();
    armourer::mods::requests::create(
        &db,
        armourer::mods::requests::Kind::MapZip,
        "de_overpass_2024",
        "so the snapshot has something to prove it kept",
        Some("https://example.org/de_overpass_2024.zip"),
        boss.id,
    )
    .unwrap();

    let taken = snapshot::take(
        &db,
        &config.state_dir,
        &config.game_dir,
        Some("before the tuesday change"),
        Some(boss.id),
        1024 * 1024 * 1024,
    )
    .unwrap();
    assert!(taken.path.is_file(), "the archive is on disk");
    assert!(taken.path.display().to_string().ends_with(".tar.gz"));

    let out = tempfile::tempdir().unwrap();
    let names = snapshot::unpack(&taken.path, &out.path().join("unpacked")).unwrap();
    for expected in [
        "game/csgo/addons/sourcemod/plugins/retakes.smx",
        "game/csgo/addons/sourcemod/extensions/sbchecker.so",
        "game/csgo/maps/de_overpass_2024.bsp",
        "game/csgo/maps/de_overpass_2024.nav",
        "host-config/server.custom.cfg",
        "host-config/maprotation.cfg",
        "armourer.db",
    ] {
        assert!(
            names.iter().any(|name| name == expected),
            "{expected} should be in the archive, found {names:?}"
        );
    }

    // The point of backing a database up is that the copy opens.
    let copy = Db::open(&out.path().join("unpacked/armourer.db")).unwrap();
    let count: i64 = copy
        .conn
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM requests", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1, "the request survived the round trip");

    // And it is on the list the admin can see.
    let listed = snapshot::list(&db).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].label, "before the tuesday change");
}

#[test]
fn a_snapshot_of_a_server_with_nothing_installed_is_still_worth_taking() {
    let dir = tempfile::tempdir().unwrap();
    let game = dir.path().join("serverfiles");
    std::fs::create_dir_all(game.join("csgo")).unwrap();
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    let taken = snapshot::take(
        &db,
        &dir.path().join("state"),
        &game,
        None,
        None,
        1024 * 1024 * 1024,
    )
    .unwrap();
    let out = tempfile::tempdir().unwrap();
    let names = snapshot::unpack(&taken.path, &out.path().join("out")).unwrap();
    assert_eq!(names, vec!["armourer.db".to_string()]);
}

#[test]
fn a_snapshot_that_would_fill_the_disk_is_refused_before_it_is_written() {
    let (_keep, config) = setup();
    // A map you would actually download: a few kilobytes, which is already more than the limit
    // this test sets.
    write(
        &config.game_dir.join("csgo/maps/de_big.bsp"),
        &vec![7u8; 8192],
    );
    let db = Db::open(&config.state_dir.join("armourer.db")).unwrap();
    db.migrate().unwrap();
    let err = snapshot::take(
        &db,
        &config.state_dir,
        &config.game_dir,
        None,
        None,
        100, // a hundred bytes: no map fits in that
    )
    .unwrap_err();
    let text = err.to_string();
    assert!(
        text.contains("snapshot_max_mb"),
        "the message names the knob to turn: {text}"
    );
    assert!(
        !config.state_dir.join("snapshots").exists()
            || std::fs::read_dir(config.state_dir.join("snapshots"))
                .unwrap()
                .next()
                .is_none(),
        "a refused snapshot leaves nothing behind"
    );
}

#[test]
fn retention_keeps_the_newest_and_never_touches_one_someone_named() {
    let (_keep, config) = setup();
    let db = Db::open(&config.state_dir.join("armourer.db")).unwrap();
    db.migrate().unwrap();
    let boss = users::create(&db, "boss", "Boss", "hunter2hunter2", Role::Admin).unwrap();

    let mut named: Option<PathBuf> = None;
    for i in 0..7 {
        let taken = snapshot::take(
            &db,
            &config.state_dir,
            &config.game_dir,
            if i == 0 { Some("the good one") } else { None },
            if i == 0 { Some(boss.id) } else { None },
            1024 * 1024 * 1024,
        )
        .unwrap();
        if i == 0 {
            named = Some(taken.path);
        }
        // Keep them apart in the ordering even though they are taken in the same instant.
        std::thread::sleep(std::time::Duration::from_millis(2));
    }

    let removed = snapshot::prune(&db, 3).unwrap();
    // Seven snapshots, but the oldest was named by a person, so only six are automatic and
    // keeping three of those means deleting three.
    assert_eq!(removed.len(), 3, "six automatic snapshots, keep three");
    for path in &removed {
        assert!(!path.exists(), "the file goes as well as the row");
    }
    let left = snapshot::list(&db).unwrap();
    assert_eq!(left.len(), 4, "three automatic plus the one that is named");
    assert!(
        left.iter().any(|snapshot| snapshot.label == "the good one"),
        "the one someone asked for by name is still there"
    );
    assert!(named.unwrap().exists());
}
