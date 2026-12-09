use std::process::Command;

/// The CLI surface is the friend's whole interface for setup, so the subcommand list is part
/// of the contract.
#[test]
fn help_lists_the_subcommands() {
    let out = Command::new(env!("CARGO_BIN_EXE_arm"))
        .arg("--help")
        .output()
        .expect("arm should run");
    let stdout = String::from_utf8_lossy(&out.stdout);
    for cmd in [
        "serve", "status", "invite", "user", "apply", "backup", "doctor", "migrate",
    ] {
        assert!(stdout.contains(cmd), "missing subcommand {cmd} in --help");
    }
}

/// A config that points at a closed port, so `arm status` is testing the down path without
/// needing a game server.
fn temp_config() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("armourer.toml");
    std::fs::write(
        &path,
        format!(
            "base_url = \"https://arm.example.tld\"\nlisten = \"127.0.0.1:9099\"\n\
             game_addr = \"127.0.0.1:1\"\ndata_dir = \"{}\"\nstate_dir = \"{}\"\n",
            dir.path().display(),
            dir.path().display()
        ),
    )
    .unwrap();
    (dir, path)
}

#[test]
fn status_json_is_valid_json_on_stdout_only() {
    let (_dir, config) = temp_config();
    let out = Command::new(env!("CARGO_BIN_EXE_arm"))
        .args(["-c", config.to_str().unwrap(), "status", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "status should succeed even when the server is down"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let value: serde_json::Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout was not valid JSON: {e}\n{stdout}"));
    assert_eq!(
        value["up"], false,
        "a closed port must report down: {value}"
    );
    assert!(value["problem"].is_string());
    assert!(value["metrics"]["mem_total_mib"].as_u64().unwrap() > 0);
    assert!(value["unit"].is_string());
}

#[test]
fn status_human_output_says_down_not_crash() {
    let (_dir, config) = temp_config();
    let out = Command::new(env!("CARGO_BIN_EXE_arm"))
        .args(["-c", config.to_str().unwrap(), "status"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("DOWN"),
        "expected a DOWN line, got: {stdout}"
    );
    assert!(
        stdout.contains("host:"),
        "expected host metrics, got: {stdout}"
    );
}

#[test]
fn a_bad_config_file_is_refused_before_anything_runs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("armourer.toml");
    std::fs::write(&path, "base_url = \"http://not-https.example\"\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_arm"))
        .args(["-c", path.to_str().unwrap(), "status"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("https"));
}

#[test]
fn an_unimplemented_command_says_so_and_exits_nonzero() {
    let out = Command::new(env!("CARGO_BIN_EXE_arm"))
        .args(["-c", "deploy/armourer.toml.example", "backup"])
        .output()
        .expect("arm should run");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("not implemented yet"),
        "expected a clear not-implemented message, got: {stderr}"
    );
}
