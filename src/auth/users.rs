//! Users: the account rows themselves.

use rusqlite::OptionalExtension;

use crate::auth::passwords;
use crate::db::Db;
use crate::db::ids;
use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Admin,
    Player,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Player => "player",
        }
    }
    pub fn parse(text: &str) -> Result<Role> {
        match text {
            "admin" => Ok(Role::Admin),
            "player" => Ok(Role::Player),
            other => Err(Error::invalid(format!(
                "role must be admin or player, got {other:?}"
            ))),
        }
    }
}

#[derive(Debug, Clone)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub steamid: Option<String>,
    pub role: Role,
    pub disabled: bool,
}

/// Usernames end up in URLs, log lines and Discord messages, so they stay boring.
pub fn validate_username(name: &str) -> Result<()> {
    let ok = name.len() >= 3
        && name.len() <= 32
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'));
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(
            "a username is 3-32 characters: lowercase letters, numbers, dot, dash or underscore",
        ))
    }
}

/// The SteamID form SourceMod uses, e.g. `STEAM_0:1:12345678`. Checked before anything is
/// ever handed to rcon.
pub fn is_valid_steamid(steamid: &str) -> bool {
    let Some(rest) = steamid.strip_prefix("STEAM_") else {
        return false;
    };
    let parts: Vec<&str> = rest.split(':').collect();
    parts.len() == 3
        && parts[0].len() == 1
        && parts[0].chars().all(|c| matches!(c, '0'..='5'))
        && matches!(parts[1], "0" | "1")
        && !parts[2].is_empty()
        && parts[2].chars().all(|c| c.is_ascii_digit())
}

pub fn create(
    db: &Db,
    username: &str,
    display_name: &str,
    password: &str,
    role: Role,
) -> Result<User> {
    validate_username(username)?;
    if display_name.trim().is_empty() {
        return Err(Error::invalid(
            "a display name is required — that is what players see",
        ));
    }
    passwords::check_strength(password)?;
    let hash = passwords::hash(password)?;

    let id = {
        let conn = db.conn.lock().expect("db lock poisoned");
        conn.execute(
            "INSERT INTO users(username,display_name,role,password_hash,created_at)
             VALUES(?1,?2,?3,?4,?5)",
            rusqlite::params![
                username,
                display_name.trim(),
                role.as_str(),
                hash,
                ids::now()
            ],
        )
        .map_err(|e| match e {
            rusqlite::Error::SqliteFailure(_, Some(msg)) if msg.contains("UNIQUE") => {
                Error::invalid(format!("someone called {username} already exists"))
            }
            other => Error::Db(other),
        })?;
        conn.last_insert_rowid()
    };
    Ok(User {
        id,
        username: username.to_string(),
        display_name: display_name.trim().to_string(),
        steamid: None,
        role,
        disabled: false,
    })
}

/// The login path. Returns `None` for an unknown name, a wrong password, or a disabled
/// account — all the same answer, so the page cannot be used to discover who has an account.
pub fn authenticate(db: &Db, username: &str, password: &str) -> Result<Option<User>> {
    let Some((id, stored, disabled)) = stored_hash(db, username)? else {
        // Still do the work of hashing so a wrong username takes as long as a wrong
        // password; otherwise the timing tells an attacker which names exist.
        let _ = passwords::verify(password, dummy_hash());
        return Ok(None);
    };
    if disabled == 1 || !passwords::verify(password, &stored) {
        return Ok(None);
    }
    let user = by_id(db, id)?;
    Ok(user.filter(|user| !user.disabled))
}

/// A real argon2 hash of a throwaway string, made once, used only to equalise timing above.
fn dummy_hash() -> &'static str {
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DUMMY.get_or_init(|| {
        passwords::hash("timing equaliser, not a real password").unwrap_or_else(|_| String::new())
    })
}

fn stored_hash(db: &Db, username: &str) -> Result<Option<(i64, String, i64)>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let row = conn
        .query_row(
            // Collation NOCASE: usernames are stored lowercase and validated as such, but a
            // person typing "Bob" from memory should still get in.
            "SELECT id, password_hash, disabled FROM users WHERE username = ?1 COLLATE NOCASE",
            [username],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(row)
}

fn row_to_user(row: &rusqlite::Row<'_>) -> rusqlite::Result<User> {
    Ok(User {
        id: row.get(0)?,
        username: row.get(1)?,
        display_name: row.get(2)?,
        steamid: row.get(3)?,
        role: Role::parse(&row.get::<_, String>(4)?).unwrap_or(Role::Player),
        disabled: row.get::<_, i64>(5)? == 1,
    })
}

const USER_COLUMNS: &str = "id,username,display_name,steamid,role,disabled";

pub fn by_id(db: &Db, id: i64) -> Result<Option<User>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let sql = format!("SELECT {USER_COLUMNS} FROM users WHERE id = ?1");
    let mut stmt = conn.prepare(&sql)?;
    Ok(stmt.query_row([id], row_to_user).optional()?)
}

pub fn by_username(db: &Db, username: &str) -> Result<Option<User>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let sql = format!("SELECT {USER_COLUMNS} FROM users WHERE username = ?1 COLLATE NOCASE");
    let mut stmt = conn.prepare(&sql)?;
    Ok(stmt.query_row([username], row_to_user).optional()?)
}

pub fn list(db: &Db) -> Result<Vec<User>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    // admin sorts first: a plain ORDER BY role DESC would put "player" ahead of
    // "admin" because that is what alphabetical descending does.
    let sql = format!(
        "SELECT {USER_COLUMNS} FROM users ORDER BY CASE role WHEN 'admin' THEN 0 ELSE 1 END, username"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], row_to_user)?;
    Ok(rows.collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?)
}

pub fn count_admins(db: &Db) -> Result<i64> {
    let conn = db.conn.lock().expect("db lock poisoned");
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM users WHERE role='admin' AND disabled=0",
        [],
        |r| r.get(0),
    )?)
}

/// Set a password and throw away every session for that person, so a stolen cookie stops
/// working the moment you change the password.
pub fn set_password(db: &Db, user_id: i64, password: &str) -> Result<()> {
    passwords::check_strength(password)?;
    let hash = passwords::hash(password)?;
    {
        let conn = db.conn.lock().expect("db lock poisoned");
        let changed = conn.execute(
            "UPDATE users SET password_hash = ?2 WHERE id = ?1",
            rusqlite::params![user_id, hash],
        )?;
        if changed == 0 {
            return Err(Error::invalid("no such user"));
        }
    }
    crate::auth::sessions::revoke_all(db, user_id)?;
    Ok(())
}

/// True when this person is the only working admin left. Every path that could remove an
/// admin checks this first, because a box with no admin cannot be managed at all.
fn is_last_admin(db: &Db, user_id: i64) -> Result<bool> {
    let still_admin = by_id(db, user_id)?.is_some_and(|user| user.role == Role::Admin);
    Ok(still_admin && count_admins(db)? <= 1)
}

pub fn set_role(db: &Db, user_id: i64, role: Role) -> Result<()> {
    if role == Role::Player && is_last_admin(db, user_id)? {
        return Err(Error::invalid(
            "that is the only admin — promote someone else first",
        ));
    }
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute(
        "UPDATE users SET role = ?2 WHERE id = ?1",
        rusqlite::params![user_id, role.as_str()],
    )?;
    Ok(())
}

pub fn set_disabled(db: &Db, user_id: i64, disabled: bool) -> Result<()> {
    if disabled && is_last_admin(db, user_id)? {
        return Err(Error::invalid(
            "you cannot disable the only admin — the box would be unmanageable",
        ));
    }
    {
        let conn = db.conn.lock().expect("db lock poisoned");
        conn.execute(
            "UPDATE users SET disabled = ?2 WHERE id = ?1",
            rusqlite::params![user_id, disabled as i64],
        )?;
    }
    if disabled {
        crate::auth::sessions::revoke_all(db, user_id)?;
    }
    Ok(())
}

pub fn set_steamid(db: &Db, user_id: i64, steamid: Option<&str>) -> Result<()> {
    if let Some(bad) = steamid.filter(|id| !is_valid_steamid(id)) {
        return Err(Error::invalid(format!(
            "{bad:?} is not a SteamID — it looks like STEAM_0:1:12345678 (find yours at \
             steamid.io)"
        )));
    }
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute(
        "UPDATE users SET steamid = ?2 WHERE id = ?1",
        rusqlite::params![user_id, steamid],
    )?;
    Ok(())
}
