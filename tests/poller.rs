use std::fs;
use std::path::{Path, PathBuf};

use armourer::config::Config;
use armourer::game::Status;
use armourer::game::control::Control;
use armourer::game::poller::{self, DOWN_AFTER, Tracker};

const EXAMPLE: &str = include_str!("../deploy/armourer.toml.example");

fn fake_bin() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("armourer-poller-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    // Symlinks, not copies: exec'ing a file that was just written can race with the writer
    // (ETXTBSY), and the doubles resolve their own directory, so the log still lands in `dir`.
    for name in ["sudo", "systemctl"] {
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fake-bin")
            .join(name);
        std::os::unix::fs::symlink(&src, dir.join(name)).unwrap();
    }
    dir
}

#[test]
fn one_dropped_packet_is_not_an_outage() {
    let mut tracker = Tracker::default();
    // The first failure must not announce anything: UDP loses packets on a good day.
    for _ in 0..(DOWN_AFTER - 1) {
        assert!(!tracker.observe(false).went_down);
    }
    assert!(
        tracker.observe(false).went_down,
        "the {DOWN_AFTER}th failure should fire"
    );
    assert!(
        !tracker.observe(false).went_down,
        "and it must not repeat while still down"
    );
}

#[test]
fn recovery_is_announced_once_and_only_after_a_real_down() {
    let mut tracker = Tracker::default();
    assert!(
        !tracker.observe(true).recovered,
        "a server that was never announced down did not 'recover'"
    );
    for _ in 0..DOWN_AFTER {
        tracker.observe(false);
    }
    assert!(tracker.observe(true).recovered);
    assert!(!tracker.observe(true).recovered);
}

#[test]
fn a_flapping_server_announces_down_once_per_outage() {
    let mut tracker = Tracker::default();
    for _ in 0..DOWN_AFTER {
        tracker.observe(false);
    }
    assert!(tracker.observe(true).recovered);
    for _ in 0..(DOWN_AFTER - 1) {
        assert!(!tracker.observe(false).went_down);
    }
    assert!(tracker.observe(false).went_down);
}

fn status(up: bool, map: &str, players: usize) -> Status {
    Status {
        up,
        hostname: "test".into(),
        map: map.into(),
        players: (0..players)
            .map(|i| armourer::game::Player {
                name: format!("p{i}"),
                score: 0,
                seconds_on_server: 0,
                steamid: None,
            })
            .collect(),
        max_players: 10,
        tickrate: Some(128),
        checked_at: armourer::db::ids::now(),
        problem: None,
        degraded: None,
    }
}

#[test]
fn the_page_only_redraws_when_something_people_care_about_changed() {
    assert!(
        !poller::materially_changed(&status(true, "de_mirage", 5), &status(true, "de_mirage", 5)),
        "identical polls must not cause a redraw"
    );
    assert!(poller::materially_changed(
        &status(true, "de_mirage", 5),
        &status(true, "de_nuke", 5)
    ));
    assert!(poller::materially_changed(
        &status(true, "de_mirage", 5),
        &status(true, "de_mirage", 6)
    ));
    assert!(poller::materially_changed(
        &status(true, "de_mirage", 5),
        &status(false, "de_mirage", 0)
    ));
}

#[tokio::test]
async fn a_poll_of_a_dead_server_reports_down_but_keeps_the_unit_state() {
    let mut config = Config::parse(EXAMPLE).unwrap();
    // A closed port on loopback: the kernel answers immediately, so this test is fast.
    config.game_addr = Some("127.0.0.1:1".parse().unwrap());
    let dir = fake_bin();
    let control = Control::for_test("csgo", &dir).unwrap();

    let snapshot = poller::poll_once(&config, &control).await;
    assert!(!snapshot.status.up, "a closed port must read as down");
    assert!(snapshot.status.problem.is_some());
    assert_eq!(snapshot.unit, "csgo");
    assert_eq!(
        snapshot.unit_state, "running",
        "the fake systemctl says active"
    );
    assert_eq!(
        snapshot.started_at.as_deref(),
        Some("Mon 2026-12-08 10:00:00 UTC")
    );
    fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn the_cache_holds_the_latest_answer_and_shouts_on_events() {
    let cache = poller::StatusCache::new();
    let mut rx = cache.subscribe();
    assert!(
        !cache.get().await.status.up,
        "starts out unknown, not optimistically up"
    );

    let snapshot = poller::Snapshot {
        status: status(true, "de_mirage", 3),
        metrics: Default::default(),
        unit: "csgo".into(),
        unit_state: "running".into(),
        started_at: None,
    };
    cache
        .store(snapshot, vec![poller::Event::StatusChanged])
        .await;
    assert!(cache.get().await.status.up);
    assert_eq!(cache.get().await.status.player_count(), 3);
    assert_eq!(rx.recv().await.unwrap(), poller::Event::StatusChanged);
}
