use armourer::auth::{Role, sessions, users};
use armourer::db::Db;

const PW: &str = "a-long-enough-password";

fn db() -> Db {
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    users::create(&db, "timmy", "Timmy", PW, Role::Admin).unwrap();
    db
}

#[test]
fn a_session_round_trips_to_the_same_user() {
    let db = db();
    let user = users::by_username(&db, "timmy").unwrap().unwrap();
    let token = sessions::create(&db, user.id, 24, Some("127.0.0.1")).unwrap();
    assert_eq!(token.len(), 64);

    let session = sessions::lookup(&db, &token)
        .unwrap()
        .expect("session should be found");
    assert_eq!(session.user.username, "timmy");
    assert_eq!(session.user.role, Role::Admin);
    assert!(!session.csrf.is_empty());
}

#[test]
fn a_made_up_token_is_not_a_session() {
    let db = db();
    assert!(sessions::lookup(&db, &"0".repeat(64)).unwrap().is_none());
}

#[test]
fn an_expired_session_is_gone_and_cleaned_up() {
    let db = db();
    let user = users::by_username(&db, "timmy").unwrap().unwrap();
    let token = sessions::create(&db, user.id, 24, None).unwrap();
    {
        let conn = db.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions SET expires_at = '2020-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
    }
    assert!(sessions::lookup(&db, &token).unwrap().is_none());
    let rows: i64 = {
        let conn = db.conn.lock().unwrap();
        conn.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(rows, 0, "looking up must sweep expired rows");
}

#[test]
fn an_active_browser_has_its_expiry_pushed_forward() {
    let db = db();
    let user = users::by_username(&db, "timmy").unwrap().unwrap();
    let token = sessions::create(&db, user.id, 24, None).unwrap();
    {
        let conn = db.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions SET expires_at = '2026-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
    }
    sessions::touch(&db, &token, 24).unwrap();
    assert!(
        sessions::lookup(&db, &token).unwrap().is_some(),
        "touch must extend expiry"
    );
}

#[test]
fn revoking_works_one_session_or_all_of_them() {
    let db = db();
    let user = users::by_username(&db, "timmy").unwrap().unwrap();
    let a = sessions::create(&db, user.id, 24, None).unwrap();
    let b = sessions::create(&db, user.id, 24, None).unwrap();
    assert_eq!(sessions::count_for(&db, user.id).unwrap(), 2);

    sessions::revoke(&db, &a).unwrap();
    assert!(sessions::lookup(&db, &a).unwrap().is_none());
    assert!(sessions::lookup(&db, &b).unwrap().is_some());

    sessions::revoke_all(&db, user.id).unwrap();
    assert_eq!(sessions::count_for(&db, user.id).unwrap(), 0);
}

#[test]
fn a_disabled_users_cookie_stops_working_immediately() {
    let db = db();
    let friend = users::create(&db, "friend", "Friend", PW, Role::Player).unwrap();
    let token = sessions::create(&db, friend.id, 24, None).unwrap();
    assert!(sessions::lookup(&db, &token).unwrap().is_some());
    users::set_disabled(&db, friend.id, true).unwrap();
    assert!(sessions::lookup(&db, &token).unwrap().is_none());
}
