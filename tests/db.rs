use armourer::db::Db;

#[test]
fn migrations_are_idempotent_and_recorded() {
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    db.migrate().unwrap(); // second run must not fail
    // One row per migration file applied, in order. Appending a migration bumps this; nothing
    // else should.
    let expected = armourer::db::migration_count().to_string();
    assert_eq!(
        db.meta("schema_version").unwrap().as_deref(),
        Some(expected.as_str()),
        "every migration file is counted, in order"
    );
}

#[test]
fn the_backups_table_knows_which_request_it_belongs_to() {
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    let conn = db.conn.lock().unwrap();
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('backups')")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(columns.contains(&"request_id".to_string()));
    assert!(columns.contains(&"restored_at".to_string()));
}

#[test]
fn notes_can_carry_a_title_and_old_ones_survive_the_change() {
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    let conn = db.conn.lock().unwrap();
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('notes')")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(columns.contains(&"title".to_string()));

    // A note written before titles existed still reads back, with an empty one rather than a
    // made-up one.
    conn.execute(
        "INSERT INTO users(id,username,display_name,password_hash,role,created_at)
         VALUES(1,'someone','Someone','x','player','then')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO notes(id,author,body,created_at,updated_at) VALUES(99,1,'an old note','then','then')",
        [],
    )
    .unwrap();
    let title: String = conn
        .query_row("SELECT title FROM notes WHERE id = 99", [], |r| r.get(0))
        .unwrap();
    assert_eq!(title, "");
}

#[test]
fn schema_has_the_expected_tables() {
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    let conn = db.conn.lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .unwrap();
    let tables: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    for want in [
        "users",
        "invites",
        "sessions",
        "requests",
        "votes",
        "comments",
        "changes",
        "actions",
        "backups",
        "notes",
        "seen_players",
        "meta",
    ] {
        assert!(tables.contains(&want.to_string()), "missing table {want}");
    }
}

#[test]
fn the_schema_refuses_nonsense_not_the_app() {
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    let conn = db.conn.lock().unwrap();

    let insert_user = |role: &str| {
        conn.execute(
            "INSERT INTO users(username,display_name,role,password_hash,created_at)
             VALUES('bob','Bob',?1,'hash','2026-01-01T00:00:00Z')",
            [role],
        )
    };
    assert!(insert_user("admin").is_ok());
    assert!(
        insert_user("superuser").is_err(),
        "role must be constrained to admin|player"
    );

    // Foreign keys are on, so a vote for a request that does not exist cannot be written.
    assert!(
        conn.execute(
            "INSERT INTO votes(request_id,user_id,value,created_at) VALUES(1,1,1,'x')",
            []
        )
        .is_err()
    );
}

#[test]
fn meta_round_trips() {
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    assert_eq!(db.meta("nothing_here").unwrap(), None);
    db.set_meta("last_apply", "2026-12-08T00:00:00Z").unwrap();
    db.set_meta("last_apply", "2026-12-09T00:00:00Z").unwrap();
    assert_eq!(
        db.meta("last_apply").unwrap().as_deref(),
        Some("2026-12-09T00:00:00Z")
    );
}

#[test]
fn snapshot_produces_a_database_that_can_be_opened() {
    let dir = tempfile::tempdir().unwrap();
    let live = dir.path().join("armourer.db");
    let db = Db::open(&live).unwrap();
    db.migrate().unwrap();
    db.set_meta("marker", "kept").unwrap();

    let snap = dir.path().join("backup.db");
    db.snapshot_to(&snap).unwrap();
    assert!(snap.exists(), "snapshot file was not written");

    let copy = Db::open(&snap).unwrap();
    assert_eq!(copy.meta("marker").unwrap().as_deref(), Some("kept"));
}
