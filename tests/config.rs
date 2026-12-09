use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use armourer::config::Config;

const EXAMPLE: &str = include_str!("../deploy/armourer.toml.example");

/// The example file plus one extra line, for testing one setting at a time.
/// Only for keys the example leaves commented out; use [`replacing`] for keys it sets.
fn with(extra: &str) -> String {
    format!("{EXAMPLE}\n{extra}\n")
}

/// Change a setting the example file already sets (TOML rejects a duplicate key).
fn replacing(key: &str, value: &str) -> String {
    EXAMPLE.replace(
        &format!("{key} = \"https://arm.example.tld\""),
        &format!("{key} = {value}"),
    )
}

#[test]
fn parses_example_and_defaults() {
    let cfg = Config::parse(EXAMPLE).expect("the shipped example must always parse");
    assert_eq!(cfg.listen, "127.0.0.1:9090".parse().unwrap());
    assert_eq!(cfg.session_hours, 24 * 30);
    assert_eq!(cfg.upload_limit_mb, 100);
    assert!(cfg.tls.is_none());
    assert_eq!(cfg.data_dir, PathBuf::from("/mnt/services/csgo"));
    assert_eq!(cfg.container_unit, "csgo");
    // Loopback only, so a spoofed X-Forwarded-For from outside cannot be believed.
    assert_eq!(cfg.trusted_proxies.len(), 2);
    assert!(cfg.trusted_proxies[0].addr() == IpAddr::from([127, 0, 0, 0]));
}

#[test]
fn refuses_a_listen_address_that_is_public_without_tls() {
    // 0.0.0.0 with no TLS is a footgun: passwords would cross the internet in clear text.
    let bad = EXAMPLE.replace("listen = \"127.0.0.1:9090\"", "listen = \"0.0.0.0:9090\"");
    let err = Config::parse(&bad).unwrap_err().to_string();
    assert!(
        err.contains("clear text"),
        "message should explain why: {err}"
    );
    // ...unless the operator says so on purpose.
    assert!(Config::parse(&format!("{bad}\nallow_insecure_http = true\n")).is_ok());
}

#[test]
fn base_url_must_be_https_and_must_not_be_localhost() {
    // Cookies are always Secure, so an http:// base_url hands out a cookie the browser then
    // refuses to send back. Catch it at startup, not in the browser.
    assert!(Config::parse(&replacing("base_url", "\"http://arm.example.tld\"")).is_err());
    assert!(Config::parse(&replacing("base_url", "\"http://127.0.0.1:9090\"")).is_err());
    assert!(Config::parse(&replacing("base_url", "\"https://arm.example.tld\"")).is_ok());
}

#[test]
fn warns_when_nothing_provides_https() {
    let cfg = Config::parse(EXAMPLE).unwrap();
    assert!(
        cfg.warnings.iter().any(|w| w.contains("no TLS")),
        "expected a no-TLS warning, got {:?}",
        cfg.warnings
    );
    let tls = Config::parse(&with("[tls]\ncert = \"/tmp/c.pem\"\nkey = \"/tmp/k.pem\"")).unwrap();
    assert!(tls.warnings.is_empty());
}

#[test]
fn rejects_typos_and_dangerous_values() {
    assert!(Config::parse(&with("listen = \"nonsense\"")).is_err());
    assert!(Config::parse(&with("workshop_mode = \"yes-please\"")).is_err());
    assert!(Config::parse(&with("container_unit = \"csgo; rm -rf /\"")).is_err());
    assert!(Config::parse(&with("notify.discord_webhook = \"http://evil.example/x\"")).is_err());
    // A key that does not exist should be caught, not silently ignored.
    assert!(Config::parse(&with("containter_unit = \"csgo\"")).is_err());
}

#[test]
fn game_address_prefers_config_then_env_file_then_default() {
    let dir = tempfile::tempdir().unwrap();
    let env = dir.path().join("csgo.env");
    std::fs::write(
        &env,
        "# comment\nCSGO_RCON_PW=\"hunter2\"\nCSGO_PORT=27100\n",
    )
    .unwrap();

    let mut cfg = Config::parse(EXAMPLE).unwrap();
    cfg.env_file = env.clone();
    assert_eq!(
        cfg.resolve_game_addr(),
        SocketAddr::from((IpAddr::from([127, 0, 0, 1]), 27100))
    );

    cfg.game_addr = Some("10.0.0.5:27015".parse().unwrap());
    assert_eq!(cfg.resolve_game_addr().port(), 27015);
    assert_eq!(cfg.resolve_game_addr().ip().to_string(), "10.0.0.5");

    cfg.game_addr = None;
    cfg.env_file = PathBuf::from("/nonexistent/csgo.env");
    assert_eq!(cfg.resolve_game_addr().port(), 27015);
}

#[test]
fn never_prints_the_secrets_it_holds() {
    let cfg = Config::parse(&with("rcon_password = \"super-secret-please\"")).unwrap();
    let debug = format!("{cfg:?}");
    assert!(
        !debug.contains("super-secret-please"),
        "Config's Debug output leaked the rcon password"
    );
    assert!(debug.contains("***"));
}
