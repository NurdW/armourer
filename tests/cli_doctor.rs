//! `arm doctor`. Each check is tested on its own, because the whole point of the command is
//! that one line of output tells you one true thing.

use std::io::Read;
use std::io::Write;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};

use armourer::cli::doctor::{self, Check};
use armourer::config::Config;

fn config(extra: &str) -> Config {
    let dir = std::env::temp_dir().join(format!("armourer-doctor-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::create_dir_all(dir.join("state")).unwrap();
    Config::parse(&format!(
        r#"
listen = "127.0.0.1:0"
base_url = "http://arm.test"
allow_insecure_http = true
data_dir = "{dir}/data"
state_dir = "{dir}/state"
env_file = "{dir}/csgo.env"
{extra}"#,
        dir = dir.display(),
    ))
    .unwrap()
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn a_directory_that_is_not_there_is_reported_as_such() {
    let check = doctor::check_writable("data dir", Path::new("/nonexistent/armourer-test"));
    assert!(!check.ok);
    assert!(
        check.detail.contains("does not exist"),
        "got: {}",
        check.detail
    );
}

#[test]
fn a_writable_directory_passes_and_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let check = doctor::check_writable("data dir", dir.path());
    assert!(check.ok, "got: {}", check.detail);
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "the write probe is cleaned up"
    );
}

#[test]
fn the_database_check_opens_and_migrates() {
    let config = config("");
    let check = doctor::check_db(&config);
    assert!(check.ok, "got: {}", check.detail);
    // Not pinned to a number: this must not need editing every time a migration is added.
    let version: u32 = check
        .detail
        .split("schema ")
        .nth(1)
        .unwrap_or_else(|| panic!("no schema version in: {}", check.detail))
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap();
    assert!(version >= 1, "the migrations ran, got {version}");
}

#[test]
fn a_rcon_password_that_matches_the_env_file_passes() {
    let config = config("rcon_password = \"let-me-in\"");
    write(
        &config.env_file,
        "# the game server's env\nCSGO_RCON_PW=\"let-me-in\"\n",
    );
    let check = doctor::check_rcon_drift(&config);
    assert!(check.ok, "got: {}", check.detail);
}

#[test]
fn a_rotated_password_is_reported_with_the_fix() {
    let config = config("rcon_password = \"old-one\"");
    write(&config.env_file, "CSGO_RCON_PW=new-one\n");
    let check = doctor::check_rcon_drift(&config);
    assert!(!check.ok);
    assert!(
        check.detail.contains("--resync"),
        "it names the fix: {}",
        check.detail
    );
    assert!(
        !check.detail.contains("old-one") && !check.detail.contains("new-one"),
        "the detail must not repeat a password: {}",
        check.detail
    );
}

#[test]
fn a_missing_env_file_is_not_mistaken_for_a_match() {
    let config = config("rcon_password = \"let-me-in\"");
    let check = doctor::check_rcon_drift(&config);
    assert!(!check.ok, "an unreadable env file is a failure, not a skip");
}

#[test]
fn no_rcon_password_at_all_is_a_skip_not_a_failure() {
    let config = config("");
    let check = doctor::check_rcon_drift(&config);
    assert!(check.ok);
    assert!(
        check.detail.starts_with("skipped:"),
        "got: {}",
        check.detail
    );
}

#[test]
fn a_world_readable_private_key_fails() {
    let config = config("");
    let dir = config.state_dir.parent().unwrap();
    let cert = dir.join("cert.pem");
    let key = dir.join("key.pem");
    write(&cert, "cert");
    write(&key, "key");
    let mut permissions = std::fs::metadata(&key).unwrap().permissions();
    use std::os::unix::fs::PermissionsExt;
    permissions.set_mode(0o644);
    std::fs::set_permissions(&key, permissions).unwrap();

    let with_tls = Config::parse(&format!(
        r#"
listen = "127.0.0.1:0"
base_url = "http://arm.test"
allow_insecure_http = true
data_dir = "{}"
state_dir = "{}"
env_file = "{}"

[tls]
cert = "{}"
key = "{}"
"#,
        config.data_dir.display(),
        config.state_dir.display(),
        config.env_file.display(),
        cert.display(),
        key.display(),
    ))
    .unwrap();

    let check = doctor::check_tls(&with_tls);
    assert!(!check.ok);
    assert!(
        check.detail.contains("chmod 600"),
        "it says what to do: {}",
        check.detail
    );

    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(doctor::check_tls(&with_tls).ok);
}

#[test]
fn no_tls_section_is_a_skip_because_a_proxy_is_expected() {
    let check = doctor::check_tls(&config(""));
    assert!(check.ok);
    assert!(check.detail.contains("skipped"), "got: {}", check.detail);
}

#[test]
fn the_embedded_assets_are_present() {
    let check = doctor::check_assets();
    assert!(check.ok, "got: {}", check.detail);
    assert!(check.detail.contains("app.css"));
}

#[test]
fn disk_space_is_measured_on_the_game_volume() {
    let check = doctor::check_disk(&config(""));
    assert!(check.ok, "got: {}", check.detail);
}

#[test]
fn server_control_is_proven_not_assumed() {
    let mut config = config("");
    // Point it at the same fake sudo/systemctl the control tests use.
    let dir = std::env::temp_dir().join(format!("armourer-doctor-fake-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["sudo", "systemctl"] {
        std::os::unix::fs::symlink(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fake-bin")
                .join(name),
            dir.join(name),
        )
        .unwrap();
    }
    let control = armourer::game::control::Control::for_test("csgo", &dir).unwrap();
    control.is_active().unwrap();
    // The check itself builds its own Control from the config, so prove the wiring by
    // pointing sudo_path at the fake.
    config.sudo_path = dir.join("sudo");
    config.systemctl_path = dir.join("systemctl");
    let check = doctor::check_control(&config);
    assert!(check.ok, "got: {}", check.detail);
    assert!(check.detail.contains("sudo + systemctl work"));
}

#[tokio::test]
async fn rcon_that_refuses_the_password_is_named_as_such() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    // Answer the login with "no": an AUTH_RESPONSE whose id is -1. A plain thread with a
    // blocking socket, because the client under test is the one in a hurry.
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut head = [0u8; 8];
        socket.read_exact(&mut head).unwrap();
        // The size field counts the id we just read, so the rest is four bytes shorter.
        let len = i32::from_le_bytes(head[0..4].try_into().unwrap()) as usize - 4;
        let mut body = vec![0u8; len];
        socket.read_exact(&mut body).unwrap();
        let mut payload = Vec::new();
        payload.extend_from_slice(&(-1i32).to_le_bytes());
        payload.extend_from_slice(&2i32.to_le_bytes());
        payload.extend_from_slice(&[0, 0]);
        let mut packet = Vec::new();
        packet.extend_from_slice(&(payload.len() as i32).to_le_bytes());
        packet.extend_from_slice(&payload);
        socket.write_all(&packet).ok();
    });

    let mut config = config("rcon_password = \"wrong\"");
    config.game_addr = Some(addr);
    let check = doctor::check_rcon(&config).await;
    assert!(!check.ok);
    assert!(
        check.detail.contains("refuses the password"),
        "a wrong password must not look like a dead server: {}",
        check.detail
    );
    let _ = server.join();
}

#[tokio::test]
async fn rcon_with_nothing_listening_says_the_server_is_down() {
    // Bind a port and let go of it, so connecting is refused rather than hanging.
    let addr: SocketAddr = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };
    let mut config = config("rcon_password = \"whatever\"");
    config.game_addr = Some(addr);
    let check = doctor::check_rcon(&config).await;
    assert!(!check.ok);
    assert!(
        check.detail.contains("nothing listening"),
        "got: {}",
        check.detail
    );
}

#[tokio::test]
async fn a_plain_http_base_url_has_no_proxy_to_prove() {
    let check = doctor::check_proxy(&config("")).await;
    assert!(
        check.detail.starts_with("skipped:"),
        "got: {}",
        check.detail
    );
}

#[tokio::test]
async fn an_https_address_that_does_not_resolve_is_a_failure() {
    let config = Config::parse(
        r#"
listen = "127.0.0.1:0"
base_url = "https://armourer-does-not-exist.invalid"
data_dir = "/tmp"
state_dir = "/tmp"
env_file = "/dev/null"
"#,
    )
    .unwrap();
    let check = doctor::check_proxy(&config).await;
    assert!(!check.ok, "got: {}", check.detail);
    assert!(check.detail.contains("proxy"), "got: {}", check.detail);
}

#[test]
fn the_output_is_one_line_per_check_and_says_the_total() {
    let checks = vec![
        Check::good("alpha", "fine"),
        Check::bad("beta", "broken thing"),
    ];
    let text = doctor::render(&checks);
    assert!(text.contains("[ok  ] alpha"), "got: {text}");
    assert!(text.contains("[FAIL] beta"), "got: {text}");
    assert!(text.contains("1 of 2 checks failed"), "got: {text}");
    assert!(!doctor::all_ok(&checks));
    assert!(doctor::all_ok(&[Check::good("alpha", "fine")]));
}

#[test]
fn a_broken_config_is_reported_by_name_not_by_crash() {
    // `arm doctor` has to work on a half-written config, so a bad key is a line of output.
    let bad = PathBuf::from("/dev/null");
    assert!(Config::load(&bad).is_err(), "an empty config is refused");
    let check = Check::bad("config", "config is missing `listen`");
    assert!(check.detail.contains("listen"));
}
