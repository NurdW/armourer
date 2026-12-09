//! The control runner is the only privileged path in the program, so it is tested against a
//! fake `sudo` and `systemctl` — no root needed, and the assertions are about the exact
//! argument list, which is what the sudoers rule depends on.

use std::fs;
use std::path::{Path, PathBuf};

use armourer::game::control::{Control, UnitState};

/// Copy the fake binaries into their own directory so tests do not share a call log.
fn fake_bin() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("armourer-fake-{}", uuid::Uuid::new_v4()));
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

fn calls(dir: &Path) -> String {
    fs::read_to_string(dir.join("calls.log")).unwrap_or_default()
}

#[test]
fn restart_calls_sudo_with_exactly_the_allowed_args() {
    let dir = fake_bin();
    let control = Control::for_test("csgo", &dir).unwrap();
    control.restart().unwrap();
    // The whole point: sudo, -n (never prompt), the systemctl path, one verb, one unit.
    let expected = format!(
        "sudo -n {}/systemctl restart csgo\nsystemctl restart csgo\n",
        dir.display()
    );
    assert_eq!(calls(&dir), expected);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn start_and_stop_are_the_only_other_verbs_and_they_are_exact() {
    let dir = fake_bin();
    let control = Control::for_test("csgo", &dir).unwrap();
    control.start().unwrap();
    control.stop().unwrap();
    let log = calls(&dir);
    assert!(log.contains("systemctl start csgo\n"), "got: {log}");
    assert!(log.contains("systemctl stop csgo\n"), "got: {log}");
    assert!(
        !log.contains("disable"),
        "armourer must never disable the unit"
    );
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn refuses_any_unit_that_is_not_a_plain_unit_name() {
    // The unit name comes from a config file, not a request — but a typo or a hostile config
    // must not turn into a shell command either.
    for bad in ["csgo; rm -rf /", "csgo $(id)", "", "--help", "csgo --force"] {
        assert!(
            Control::for_test(bad, &fake_bin()).is_err(),
            "unit {bad:?} should be refused"
        );
    }
}

#[test]
fn a_sudo_refusal_says_which_file_to_fix() {
    let dir = fake_bin();
    fs::write(dir.join("refuse"), "").unwrap();
    let control = Control::for_test("csgo", &dir).unwrap();
    let err = control.restart().unwrap_err().to_string();
    assert!(err.contains("sudo refused"), "got: {err}");
    assert!(
        err.contains("sudoers"),
        "the error must name the fix, got: {err}"
    );
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_systemctl_failure_is_reported_not_swallowed() {
    let dir = fake_bin();
    fs::write(dir.join("exit"), "1").unwrap();
    let control = Control::for_test("csgo", &dir).unwrap();
    let err = control.restart().unwrap_err().to_string();
    assert!(err.contains("failed"), "got: {err}");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn is_active_parses_the_states_the_dashboard_shows() {
    for (text, want) in [
        ("active", UnitState::Active),
        ("activating", UnitState::Activating),
        ("deactivating", UnitState::Deactivating),
        ("inactive", UnitState::Inactive),
        ("failed", UnitState::Failed),
    ] {
        let dir = fake_bin();
        fs::write(dir.join("active"), text).unwrap();
        let control = Control::for_test("csgo", &dir).unwrap();
        assert_eq!(control.is_active().unwrap(), want, "for {text:?}");
        fs::remove_dir_all(&dir).ok();
    }
}

#[test]
fn main_pid_reads_the_number_and_treats_zero_as_absent() {
    let dir = fake_bin();
    let control = Control::for_test("csgo", &dir).unwrap();
    assert_eq!(control.main_pid().unwrap(), Some(4242));
    fs::write(dir.join("pid"), "0").unwrap();
    assert_eq!(
        control.main_pid().unwrap(),
        None,
        "systemd uses 0 for 'not running'"
    );
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn started_at_is_reported_when_systemd_knows_it() {
    let dir = fake_bin();
    let control = Control::for_test("csgo", &dir).unwrap();
    let started = control.started_at().unwrap();
    assert!(started.is_some());
    assert!(started.unwrap().contains("2026-12-08"));
    fs::remove_dir_all(&dir).ok();
}
