use armourer::auth::users::{self, Role};
use armourer::db::Db;

const PW: &str = "a-long-enough-password";

fn db() -> Db {
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    db
}

#[test]
fn creating_a_user_and_logging_in_works() {
    let db = db();
    let user = users::create(&db, "timmy", "Timmy", PW, Role::Admin).unwrap();
    assert_eq!(user.role, Role::Admin);

    let found = users::authenticate(&db, "timmy", PW).unwrap();
    assert!(found.is_some(), "correct credentials must work");
    assert_eq!(found.unwrap().display_name, "Timmy");

    assert!(
        users::authenticate(&db, "timmy", "wrong password")
            .unwrap()
            .is_none()
    );
    assert!(users::authenticate(&db, "nobody", PW).unwrap().is_none());
    // Typing the name with a capital from memory must not lock you out.
    assert!(users::authenticate(&db, "Timmy", PW).unwrap().is_some());
}

#[test]
fn usernames_are_boring_and_unique() {
    let db = db();
    for bad in [
        "ab",
        "has space",
        "UPPER",
        "emoji😀",
        "a".repeat(40).as_str(),
    ] {
        assert!(
            users::create(&db, bad, "x", PW, Role::Player).is_err(),
            "accepted {bad:?}"
        );
    }
    users::create(&db, "bob", "Bob", PW, Role::Player).unwrap();
    let again = users::create(&db, "bob", "Bobby", PW, Role::Player)
        .unwrap_err()
        .to_string();
    assert!(again.contains("already exists"), "got: {again}");
}

#[test]
fn steamids_are_checked_before_anything_can_use_them() {
    assert!(users::is_valid_steamid("STEAM_0:1:12345678"));
    assert!(users::is_valid_steamid("STEAM_1:0:7"));
    for bad in [
        "STEAM_9:1:12",
        "STEAM_0:2:12",
        "STEAM_0:1:",
        "steam_0:1:12",
        "76561197",
    ] {
        assert!(!users::is_valid_steamid(bad), "{bad} should be refused");
    }
    let db = db();
    let user = users::create(&db, "timmy", "Timmy", PW, Role::Admin).unwrap();
    assert!(users::set_steamid(&db, user.id, Some("STEAM_0:1:12345678")).is_ok());
    assert!(users::set_steamid(&db, user.id, Some("nonsense")).is_err());
    assert_eq!(
        users::by_id(&db, user.id)
            .unwrap()
            .unwrap()
            .steamid
            .as_deref(),
        Some("STEAM_0:1:12345678")
    );
}

#[test]
fn changing_a_password_logs_every_session_out() {
    let db = db();
    let user = users::create(&db, "timmy", "Timmy", PW, Role::Admin).unwrap();
    let token = armourer::auth::sessions::create(&db, user.id, 24, None).unwrap();
    assert!(
        armourer::auth::sessions::lookup(&db, &token)
            .unwrap()
            .is_some()
    );

    users::set_password(&db, user.id, "a-brand-new-password").unwrap();
    assert!(
        armourer::auth::sessions::lookup(&db, &token)
            .unwrap()
            .is_none(),
        "an old cookie must stop working when the password changes"
    );
    assert!(users::authenticate(&db, "timmy", PW).unwrap().is_none());
    assert!(
        users::authenticate(&db, "timmy", "a-brand-new-password")
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_disabled_account_cannot_log_in_and_loses_its_sessions() {
    let db = db();
    users::create(&db, "second", "Second", PW, Role::Admin).unwrap();
    let user = users::create(&db, "timmy", "Timmy", PW, Role::Admin).unwrap();
    let token = armourer::auth::sessions::create(&db, user.id, 24, None).unwrap();

    users::set_disabled(&db, user.id, true).unwrap();
    assert!(
        armourer::auth::sessions::lookup(&db, &token)
            .unwrap()
            .is_none()
    );
    assert!(users::authenticate(&db, "timmy", PW).unwrap().is_none());
}

#[test]
fn the_last_admin_can_neither_be_demoted_nor_disabled() {
    // Otherwise the first typo on the Users page locks everybody out of their own server.
    let db = db();
    let admin = users::create(&db, "timmy", "Timmy", PW, Role::Admin).unwrap();
    assert!(users::set_role(&db, admin.id, Role::Player).is_err());
    assert!(users::set_disabled(&db, admin.id, true).is_err());

    users::create(&db, "friend", "Friend", PW, Role::Admin).unwrap();
    assert!(users::set_role(&db, admin.id, Role::Player).is_ok());
    assert!(users::set_disabled(&db, admin.id, true).is_ok());
}

#[test]
fn listing_users_puts_admins_first() {
    let db = db();
    users::create(&db, "apl", "A Player", PW, Role::Player).unwrap();
    users::create(&db, "badmin", "B Admin", PW, Role::Admin).unwrap();
    let names: Vec<String> = users::list(&db)
        .unwrap()
        .into_iter()
        .map(|u| u.username)
        .collect();
    assert_eq!(names, vec!["badmin", "apl"]);
    assert_eq!(users::count_admins(&db).unwrap(), 1);
}
