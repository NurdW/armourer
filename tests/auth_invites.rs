use armourer::auth::{Role, invites, users};
use armourer::db::Db;

fn db_with_admin() -> Db {
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    users::create(&db, "admin", "Admin", "an-admin-password", Role::Admin).unwrap();
    // id 2: the person who will redeem the code. The schema has a real foreign key here, so
    // a made-up user id must fail — that is a feature, not an inconvenience.
    users::create(&db, "player", "Player", "a-player-password", Role::Player).unwrap();
    db
}

#[test]
fn an_invite_works_once_and_only_once() {
    let db = db_with_admin();
    let invite = invites::create(&db, 1, 7).unwrap();
    assert!(invites::is_usable(&db, &invite.code));
    assert_eq!(invites::explain_refusal(&db, &invite.code), None);

    invites::mark_used(&db, &invite.code, 2).unwrap();
    assert!(!invites::is_usable(&db, &invite.code));
    let why = invites::explain_refusal(&db, &invite.code).unwrap();
    assert!(why.contains("already been used"), "got: {why}");
    assert!(invites::mark_used(&db, &invite.code, 3).is_err());
}

#[test]
fn codes_survive_being_pasted_from_discord() {
    let db = db_with_admin();
    let invite = invites::create(&db, 1, 7).unwrap();
    assert!(invites::is_usable(&db, &invite.code.to_lowercase()));
    assert!(invites::is_usable(&db, &format!("  {} \n", invite.code)));
}

#[test]
fn an_expired_code_is_refused_with_an_explanation() {
    let db = db_with_admin();
    let invite = invites::create(&db, 1, 7).unwrap();
    // Force the expiry rather than waiting a week for the test.
    {
        let conn = db.conn.lock().unwrap();
        conn.execute("UPDATE invites SET expires_at = '2020-01-01T00:00:00Z'", [])
            .unwrap();
    }
    assert!(!invites::is_usable(&db, &invite.code));
    let why = invites::explain_refusal(&db, &invite.code).unwrap();
    assert!(why.contains("expired"), "got: {why}");
}

#[test]
fn a_made_up_code_is_refused() {
    let db = db_with_admin();
    assert!(!invites::is_usable(&db, "arm-AAAA-BBBB"));
    let why = invites::explain_refusal(&db, "arm-AAAA-BBBB").unwrap();
    assert!(why.contains("does not exist"), "got: {why}");
}

#[test]
fn the_database_only_holds_hashes() {
    let db = db_with_admin();
    let invite = invites::create(&db, 1, 7).unwrap();
    let conn = db.conn.lock().unwrap();
    let stored: String = conn
        .query_row("SELECT code_hash FROM invites", [], |r| r.get(0))
        .unwrap();
    assert_ne!(stored, invite.code);
    assert!(!stored.contains(&invite.code));
    assert_eq!(stored.len(), 64, "expected a sha256 hex digest");
}

#[test]
fn unused_invites_can_be_listed() {
    let db = db_with_admin();
    invites::create(&db, 1, 7).unwrap();
    let second = invites::create(&db, 1, 7).unwrap();
    assert_eq!(invites::list_unused(&db).unwrap().len(), 2);
    invites::mark_used(&db, &second.code, 2).unwrap();
    assert_eq!(invites::list_unused(&db).unwrap().len(), 1);
}
