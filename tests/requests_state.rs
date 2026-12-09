//! The request state machine. The dangerous mistakes are all here: something applied
//! without being approved, or a declined request quietly coming back to life.

use armourer::auth::{Role, users};
use armourer::db::Db;
use armourer::mods::requests::{
    self, Kind, MAX_TITLE, Status, can_transition, workshop_id_from_url,
};

const PW: &str = "a-long-enough-password";

fn db() -> Db {
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    users::create(&db, "timmy", "Timmy", PW, Role::Player).unwrap();
    users::create(&db, "boss", "Boss", PW, Role::Admin).unwrap();
    db
}

fn timmy(db: &Db) -> i64 {
    users::by_username(db, "timmy").unwrap().unwrap().id
}

fn boss(db: &Db) -> i64 {
    users::by_username(db, "boss").unwrap().unwrap().id
}

#[test]
fn only_legal_transitions_are_allowed() {
    use Status::*;
    assert!(can_transition(Pending, Approved));
    assert!(can_transition(Pending, Rejected));
    assert!(can_transition(Approved, Staged));
    assert!(can_transition(Staged, Applied));
    assert!(can_transition(Staged, Failed));
    assert!(can_transition(Applied, RolledBack));
    assert!(
        !can_transition(Rejected, Staged),
        "never resurrect a rejection"
    );
    assert!(!can_transition(Applied, Pending));
    assert!(!can_transition(Pending, Applied), "must be staged first");
    assert!(!can_transition(Pending, Staged), "must be approved first");
    assert!(!can_transition(RolledBack, Applied));
    assert!(!can_transition(Withdrawn, Approved));
}

#[test]
fn a_transition_the_table_refuses_is_refused_by_the_database_too() {
    let db = db();
    let made = requests::create(
        &db,
        Kind::MapWorkshop,
        "de_mirage",
        "we always play it and it is not in the rotation",
        Some("https://steamcommunity.com/sharedfiles/filedetails/?id=1729044653"),
        timmy(&db),
    )
    .unwrap();
    // Straight to applied: no.
    let err = requests::transition(&db, made.id, Status::Applied, Some(boss(&db)), None)
        .unwrap_err()
        .to_string();
    assert!(err.contains("cannot be marked"), "got: {err}");
    assert!(requests::by_id(&db, made.id).unwrap().status == Status::Pending);
}

#[test]
fn a_decision_is_written_down_with_a_name_and_a_note() {
    let db = db();
    let made = requests::create(
        &db,
        Kind::Plugin,
        "Retakes",
        "so rounds start properly after a team wipe",
        None,
        timmy(&db),
    )
    .unwrap();
    let after = requests::transition(
        &db,
        made.id,
        Status::Rejected,
        Some(boss(&db)),
        Some("we already have this one under another name"),
    )
    .unwrap();
    assert_eq!(after.status, Status::Rejected);
    assert_eq!(after.decided_by_name.as_deref(), Some("boss"));
    assert!(after.decided_at.is_some());
    assert_eq!(
        after.decision_note.as_deref(),
        Some("we already have this one under another name")
    );
    let actions = armourer::web::audit::recent(&db, 5).unwrap();
    assert!(
        actions
            .iter()
            .any(|(_, action, ..)| action == "request.rejected")
    );
}

#[test]
fn only_the_requester_can_withdraw_and_only_while_pending() {
    let db = db();
    let made = requests::create(
        &db,
        Kind::MapZip,
        "de_lake",
        "the old one, before it was taken out",
        Some("https://example.com/de_lake.zip"),
        timmy(&db),
    )
    .unwrap();
    let request = requests::by_id(&db, made.id).unwrap();
    assert!(requests::can_withdraw(&request, timmy(&db)));
    assert!(!requests::can_withdraw(&request, boss(&db)));

    requests::transition(&db, made.id, Status::Approved, Some(boss(&db)), None).unwrap();
    let approved = requests::by_id(&db, made.id).unwrap();
    assert!(
        !requests::can_withdraw(&approved, timmy(&db)),
        "too late to withdraw"
    );
}

#[test]
fn workshop_links_are_understood_and_nothing_else_passes() {
    assert_eq!(
        workshop_id_from_url("https://steamcommunity.com/sharedfiles/filedetails/?id=2929848604")
            .as_deref(),
        Some("2929848604")
    );
    assert_eq!(
        workshop_id_from_url("https://steamcommunity.com/id/x/filedetails/?id=1").as_deref(),
        Some("1")
    );
    assert_eq!(workshop_id_from_url("http://evil.example/?id=1"), None);
    assert_eq!(
        workshop_id_from_url(
            "https://steamcommunity.com.example.com/sharedfiles/filedetails/?id=1"
        ),
        None,
        "a host that only ends in the right letters is not the right host"
    );
    assert_eq!(
        workshop_id_from_url("https://steamcommunity.com/sharedfiles/filedetails/?id=rm%20-rf"),
        None
    );
    assert_eq!(workshop_id_from_url("not a url"), None);
}

#[test]
fn a_request_needs_a_name_a_reason_and_the_link_its_kind_promises() {
    let db = db();
    let who = timmy(&db);
    let ok = "because it plays well with the retakes plugin";

    assert!(requests::create(&db, Kind::Plugin, "", ok, None, who).is_err());
    assert!(requests::create(&db, Kind::Plugin, "x", "too short", None, who).is_err());
    assert!(
        requests::create(&db, Kind::Plugin, &"t".repeat(MAX_TITLE + 1), ok, None, who).is_err()
    );
    assert!(
        requests::create(&db, Kind::MapWorkshop, "a map", ok, None, who).is_err(),
        "a Workshop map without a link cannot be downloaded"
    );
    assert!(
        requests::create(
            &db,
            Kind::MapWorkshop,
            "a map",
            ok,
            Some("https://example.com/not-workshop"),
            who
        )
        .is_err()
    );
    assert!(
        requests::create(
            &db,
            Kind::MapZip,
            "a map",
            ok,
            Some("ftp://example.com/a.zip"),
            who
        )
        .is_err(),
        "only http and https can be fetched"
    );
    assert!(
        requests::create(
            &db,
            Kind::MapZip,
            "a map",
            ok,
            Some("https://example.com/a.zip"),
            who
        )
        .is_ok()
    );
}

#[test]
fn the_board_lists_the_open_ones_first() {
    let db = db();
    let who = timmy(&db);
    let open = requests::create(
        &db,
        Kind::Plugin,
        "Retakes",
        "proper round starts",
        None,
        who,
    )
    .unwrap();
    requests::create(
        &db,
        Kind::Extension,
        "Anti-cheat",
        "people cheat on purpose",
        None,
        who,
    )
    .unwrap();
    requests::transition(&db, open.id, Status::Rejected, Some(boss(&db)), Some("no")).unwrap();

    let all = requests::list(&db, false).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(
        all[0].title, "Anti-cheat",
        "the still-waiting one comes first"
    );
    let open_only = requests::list(&db, true).unwrap();
    assert!(open_only.iter().all(|r| r.status != Status::Rejected));
}

#[test]
fn votes_add_up_one_point_per_person() {
    let db = db();
    let made = requests::create(
        &db,
        Kind::Plugin,
        "Retakes",
        "proper round starts after a wipe",
        None,
        timmy(&db),
    )
    .unwrap();
    assert_eq!(requests::by_id(&db, made.id).unwrap().score, 0);
    requests::vote(&db, made.id, timmy(&db), 1).unwrap();
    requests::vote(&db, made.id, boss(&db), 1).unwrap();
    assert_eq!(requests::by_id(&db, made.id).unwrap().score, 2);

    // Voting again flips rather than doubling.
    requests::vote(&db, made.id, boss(&db), -1).unwrap();
    assert_eq!(requests::by_id(&db, made.id).unwrap().score, 0);
}

#[test]
fn comments_are_counted_and_a_long_one_is_refused() {
    let db = db();
    let made = requests::create(
        &db,
        Kind::Plugin,
        "Retakes",
        "proper round starts after a wipe",
        None,
        timmy(&db),
    )
    .unwrap();
    requests::comment(&db, made.id, boss(&db), "which one, exactly?").unwrap();
    assert_eq!(requests::by_id(&db, made.id).unwrap().comment_count, 1);
    assert!(requests::comment(&db, made.id, boss(&db), &"a".repeat(4001)).is_err());
}
