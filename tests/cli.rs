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

#[test]
fn an_unimplemented_command_says_so_and_exits_nonzero() {
    let out = Command::new(env!("CARGO_BIN_EXE_arm"))
        .args(["-c", "deploy/armourer.toml.example", "invite"])
        .output()
        .expect("arm should run");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("not implemented yet"),
        "expected a clear not-implemented message, got: {stderr}"
    );
}
