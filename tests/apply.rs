//! Applying and rolling back. The tests here are the reason the order exists: if a rollback
//! leaves a half-installed map behind, that is a bug you find out about on a live server.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use armourer::db::Db;
use armourer::mods::{apply, stage, stage::StagedFile};
use sha2::{Digest, Sha256};

fn sha256_of(bytes: &[u8]) -> String {
    Sha256::new()
        .chain_update(bytes)
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::File::create(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

fn staged(state: &Path, relpath: &str, bytes: &[u8]) -> StagedFile {
    let path = state.join("staging").join(relpath);
    write(&path, bytes);
    StagedFile {
        staged_path: path,
        target_relpath: relpath.to_string(),
        sha256: sha256_of(bytes),
        size_bytes: bytes.len() as u64,
    }
}

fn db() -> Arc<Db> {
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    Arc::new(db)
}

#[test]
fn a_backup_copies_what_is_there_and_notes_what_is_not() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("game");
    let state = tmp.path().join("state");
    write(&game.join("maps/old_map.bsp"), b"the old map");

    let files = vec![
        staged(&state, "maps/old_map.bsp", b"the new version"),
        staged(&state, "maps/brand_new.bsp", b"never installed before"),
    ];
    let backup = apply::backup(&db(), &state, &game, None, None, &files).unwrap();

    assert_eq!(
        std::fs::read(backup.path.join("maps/old_map.bsp")).unwrap(),
        b"the old map",
        "the file that was there is saved as it was"
    );
    assert!(
        !backup.path.join("maps/brand_new.bsp").exists(),
        "a file that did not exist has nothing to save"
    );
    let manifest = std::fs::read_to_string(backup.path.join("MANIFEST")).unwrap();
    assert!(manifest.contains("file\tmaps/old_map.bsp"));
    assert!(manifest.contains("absent\tmaps/brand_new.bsp"));
}

#[test]
fn install_copies_staged_files_into_the_game_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("game");
    let state = tmp.path().join("state");
    let files = vec![
        staged(&state, "maps/de_new.bsp", b"map bytes"),
        staged(
            &state,
            "addons/sourcemod/plugins/retakes.smx",
            b"plugin bytes",
        ),
    ];
    apply::install(&game, &files).unwrap();
    assert_eq!(
        std::fs::read(game.join("maps/de_new.bsp")).unwrap(),
        b"map bytes"
    );
    assert!(game.join("addons/sourcemod/plugins/retakes.smx").exists());
}

#[test]
fn install_refuses_when_the_staged_file_has_vanished() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    let mut file = staged(&state, "maps/gone.bsp", b"bytes");
    std::fs::remove_file(&file.staged_path).unwrap();
    file.staged_path = PathBuf::from("/nowhere/gone.bsp");
    let err = apply::install(&tmp.path().join("game"), &[file])
        .unwrap_err()
        .to_string();
    assert!(err.contains("staged file is gone"), "got: {err}");
}

#[test]
fn a_rollback_puts_back_what_was_replaced_and_deletes_what_was_added() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("game");
    let state = tmp.path().join("state");
    let db = db();

    write(&game.join("maps/old_map.bsp"), b"the old map");
    let files = vec![
        staged(&state, "maps/old_map.bsp", b"the new version"),
        staged(&state, "maps/brand_new.bsp", b"never installed before"),
    ];
    let backup = apply::backup(&db, &state, &game, None, None, &files).unwrap();
    apply::install(&game, &files).unwrap();
    assert_eq!(
        std::fs::read(game.join("maps/old_map.bsp")).unwrap(),
        b"the new version"
    );

    apply::restore(&db, &backup, &game).unwrap();

    assert_eq!(
        std::fs::read(game.join("maps/old_map.bsp")).unwrap(),
        b"the old map",
        "the replaced file is exactly as it was"
    );
    assert!(
        !game.join("maps/brand_new.bsp").exists(),
        "the file we added is removed, not left behind"
    );

    let restored: Option<String> = db
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT restored_at FROM backups WHERE id = ?1",
            [backup.id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(restored.is_some(), "the backup says it was used");
}

#[test]
fn a_rollback_without_a_manifest_refuses_to_guess() {
    let tmp = tempfile::tempdir().unwrap();
    let db = db();
    let state = tmp.path().join("state");
    let backup = apply::backup(&db, &state, &tmp.path().join("game"), None, None, &[]).unwrap();
    std::fs::remove_file(backup.path.join("MANIFEST")).unwrap();
    let err = apply::restore(&db, &backup, &tmp.path().join("game"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("manifest"), "got: {err}");
}

#[test]
fn staged_files_and_backups_round_trip_through_the_database() {
    let tmp = tempfile::tempdir().unwrap();
    let db = db();
    let state = tmp.path().join("state");
    let game = tmp.path().join("game");

    // A request to hang the changes off, since the table has a foreign key.
    let request_id: i64 = {
        use armourer::mods::requests::{self, Kind};
        let conn = db.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO users(id,username,display_name,password_hash,role,created_at)
             VALUES(1,'boss','Boss','$2a$12$x$hash','admin','now')",
            [],
        )
        .unwrap();
        drop(conn);
        requests::create(
            &db,
            Kind::Other,
            "de_round_trip",
            "a request so the change rows have something to point at",
            None,
            1,
        )
        .unwrap()
        .id
    };

    let file = staged(&state, "csgo/maps/de_round_trip.bsp", b"map bytes");
    stage::record(&db, request_id, "map", &file).unwrap();

    let read_back = apply::staged_files(&db, request_id).unwrap();
    assert_eq!(read_back.len(), 1);
    assert_eq!(read_back[0].target_relpath, "csgo/maps/de_round_trip.bsp");
    assert_eq!(read_back[0].sha256, file.sha256);

    let backup = apply::backup(&db, &state, &game, Some(request_id), Some(1), &[file]).unwrap();
    assert_eq!(
        apply::for_request(&db, request_id).unwrap()[0].id,
        backup.id
    );

    apply::mark(&db, request_id, "applied", Some(1), None).unwrap();
    assert!(
        apply::staged_files(&db, request_id).unwrap().is_empty(),
        "nothing left staged"
    );
}

#[test]
fn a_file_that_changed_under_us_is_caught() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("de_sneaky.bsp");
    write(&path, b"what we hashed");
    let hash = sha256_of(b"what we hashed");
    assert!(apply::matches_hash(&path, &hash).unwrap());

    write(&path, b"what someone else wrote");
    assert!(
        !apply::matches_hash(&path, &hash).unwrap(),
        "a file that no longer matches must not be installed"
    );
}
