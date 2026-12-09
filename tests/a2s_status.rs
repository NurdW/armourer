use armourer::game::Status;
use armourer::game::a2s::{self, tickrate_from_value};

#[test]
fn tickrate_from_a_whole_number_rule() {
    assert_eq!(tickrate_from_value("128"), Some(128));
    assert_eq!(tickrate_from_value(" 64 "), Some(64));
    assert_eq!(tickrate_from_value("0"), None, "zero is not a tickrate");
    assert_eq!(tickrate_from_value("-3"), None);
}

#[test]
fn tickrate_from_a_tick_interval() {
    // The cvar a server actually has: 128 tick is 0.0078125 seconds per tick.
    assert_eq!(tickrate_from_value("0.0078125"), Some(128));
    assert_eq!(tickrate_from_value("0.015625"), Some(64));
    assert_eq!(tickrate_from_value("0.009999"), Some(100));
    assert_eq!(tickrate_from_value("0"), None);
    assert_eq!(tickrate_from_value("not a number"), None);
    assert_eq!(
        tickrate_from_value("0.0000001"),
        None,
        "absurd values are rejected"
    );
}

#[test]
fn a_dead_port_is_reported_as_down_not_a_panic() {
    // Port 1 on loopback is closed, so the kernel answers immediately with "unreachable".
    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = rt.block_on(a2s::query_async("127.0.0.1:1".parse().unwrap()));
    assert!(result.is_err(), "a closed port must not look like a server");

    let status = Status::down("no answer from 127.0.0.1:1");
    assert!(!status.up);
    assert!(status.headline().contains("down"));
    assert_eq!(status.player_count(), 0);
}
