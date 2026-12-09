//! Secrets must not be able to ride out of the program by accident — not in a `Debug` print,
//! not in the database, not in a log line.

use armourer::auth::{Role, invites, sessions, users};
use armourer::config::Config;
use armourer::db::Db;

const PW: &str = "correct horse battery staple";
const WEBHOOK: &str = "https://discord.com/api/webhooks/123456789/AbCdEf-gothatwouldpostasourbot";
const RCON: &str = "the-rcon-password-nobody-should-see";

fn config() -> Config {
    Config::parse(&format!(
        r#"
listen = "127.0.0.1:0"
base_url = "https://arm.test"
data_dir = "/tmp"
state_dir = "/tmp"
env_file = "/dev/null"
rcon_password = "{RCON}"

[notify]
discord_webhook = "{WEBHOOK}"
"#
    ))
    .unwrap()
}

#[test]
fn debug_printing_the_config_does_not_print_the_secrets() {
    let text = format!("{:?}", config());
    assert!(
        !text.contains(RCON),
        "the rcon password came out of a Debug print"
    );
    assert!(
        !text.contains(WEBHOOK),
        "a Discord webhook URL is a bearer credential: anyone who has it can post as the bot"
    );
    // And the fields are still visible, so the print is useful rather than blank.
    assert!(text.contains("arm.test"), "got: {text}");
}

#[test]
fn the_database_holds_no_plaintext_password_and_no_plaintext_token() {
    let db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    let user = users::create(&db, "boss", "Boss", PW, Role::Admin).unwrap();
    let invite = invites::create(&db, user.id, 7).unwrap();
    let token = sessions::create(&db, user.id, 60, Some("127.0.0.1")).unwrap();

    let dump = {
        let conn = db.conn.lock().unwrap();
        let mut dump = String::new();
        for table in ["users", "sessions", "invites"] {
            let mut stmt = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
            let column_count = stmt.column_count();
            let mut rows = stmt.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                for index in 0..column_count {
                    let value: String = row
                        .get::<_, rusqlite::types::Value>(index)
                        .map(|value| format!("{value:?}"))
                        .unwrap_or_default();
                    dump.push_str(&value);
                    dump.push('\n');
                }
            }
        }
        dump
    };

    assert!(!dump.contains(PW), "a password was stored as text");
    assert!(
        !dump.contains(&invite.code),
        "an invite code was stored as text"
    );
    assert!(!dump.contains(&token), "a session token was stored as text");

    // Positive side of the same rule: what *is* stored is a hash of the right shape.
    let hash: String = db
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT password_hash FROM users WHERE id = ?1",
            [user.id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(hash.starts_with("$argon2"), "got: {hash}");
    let token_hash: String = db
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT token_hash FROM sessions WHERE user_id = ?1",
            [user.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(token_hash.len(), 64, "a sha256 hex digest");
    assert!(token_hash != token, "the column is a hash, not the token");
}

#[test]
fn a_failed_rcon_login_does_not_put_the_password_in_the_error() {
    // The error text is shown on the dashboard and written to the log.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let error = runtime
        .block_on(armourer::game::rcon::run(
            "127.0.0.1:1".parse().unwrap(),
            RCON,
            "status",
        ))
        .unwrap_err()
        .to_string();
    assert!(!error.contains(RCON), "got: {error}");
}

#[tokio::test]
async fn the_notifier_does_not_debug_print_its_webhook() {
    let config = config();
    let notifier = armourer::notify::Notifier::from_config(&config).unwrap();
    let text = format!("{notifier:?}");
    assert!(!text.contains(WEBHOOK), "got: {text}");
}

#[test]
fn a_config_that_leaks_a_webhook_in_a_warning_is_still_safe() {
    // The warnings are printed at startup, before anything else runs.
    let warnings = config().warnings;
    for warning in &warnings {
        assert!(!warning.contains(WEBHOOK), "got: {warning}");
        assert!(!warning.contains(RCON), "got: {warning}");
    }
}
