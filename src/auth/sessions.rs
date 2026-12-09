//! Sessions: the cookie that means "you are logged in".
//!
//! The browser gets 32 random bytes. The database stores only the SHA-256 of those bytes, so
//! a database dump cannot be used to sign in, and a leaked cookie can be revoked by id.

use rusqlite::OptionalExtension;

use crate::auth::users::User;
use crate::db::Db;
use crate::db::ids;
use crate::error::Result;

pub struct Session {
    pub user: User,
    pub csrf: String,
}

/// Create a session and return the raw token for the cookie. This is the only moment the
/// plaintext token exists.
pub fn create(db: &Db, user_id: i64, hours: u32, ip: Option<&str>) -> Result<String> {
    let token = ids::random_token();
    let csrf = ids::random_csrf();
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute(
        "INSERT INTO sessions(token_hash,user_id,csrf,created_at,expires_at,ip)
         VALUES(?1,?2,?3,?4,?5,?6)",
        rusqlite::params![
            ids::sha256_hex(token.as_bytes()),
            user_id,
            csrf,
            ids::now(),
            ids::now_plus_hours(i64::from(hours)),
            ip
        ],
    )?;
    Ok(token)
}

/// Look up a cookie. Expired rows are deleted on the way past, so the table cannot fill up
/// with the ghosts of old browsers.
pub fn lookup(db: &Db, token: &str) -> Result<Option<Session>> {
    let hash = ids::sha256_hex(token.as_bytes());
    let found = {
        let conn = db.conn.lock().expect("db lock poisoned");
        conn.execute("DELETE FROM sessions WHERE expires_at <= ?1", [ids::now()])?;
        conn.query_row(
            "SELECT s.user_id, s.csrf, u.username, u.display_name, u.steamid, u.role, u.disabled
                 FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.token_hash = ?1 AND s.expires_at > ?2",
            rusqlite::params![hash, ids::now()],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            },
        )
        .optional()?
    };

    let Some((user_id, csrf, username, display_name, steamid, role, disabled)) = found else {
        return Ok(None);
    };
    let role = crate::auth::users::Role::parse(&role).unwrap_or(crate::auth::users::Role::Player);
    if disabled == 1 {
        revoke(db, token)?;
        return Ok(None);
    }
    Ok(Some(Session {
        user: User {
            id: user_id,
            username,
            display_name,
            steamid,
            role,
            disabled: false,
        },
        csrf,
    }))
}

/// Slide the expiry forward, so an active browser is not logged out mid-match.
pub fn touch(db: &Db, token: &str, hours: u32) -> Result<()> {
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute(
        "UPDATE sessions SET expires_at = ?2 WHERE token_hash = ?1",
        rusqlite::params![
            ids::sha256_hex(token.as_bytes()),
            ids::now_plus_hours(i64::from(hours))
        ],
    )?;
    Ok(())
}

pub fn revoke(db: &Db, token: &str) -> Result<()> {
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute(
        "DELETE FROM sessions WHERE token_hash = ?1",
        [ids::sha256_hex(token.as_bytes())],
    )?;
    Ok(())
}

/// Log everyone out — used after a password change or when an account is disabled.
pub fn revoke_all(db: &Db, user_id: i64) -> Result<()> {
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute("DELETE FROM sessions WHERE user_id = ?1", [user_id])?;
    Ok(())
}

/// How many live sessions a user has, for the Users page.
pub fn count_for(db: &Db, user_id: i64) -> Result<i64> {
    let conn = db.conn.lock().expect("db lock poisoned");
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM sessions WHERE user_id = ?1 AND expires_at > ?2",
        rusqlite::params![user_id, ids::now()],
        |r| r.get(0),
    )?)
}
