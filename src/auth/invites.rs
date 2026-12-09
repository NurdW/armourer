//! Invite codes: the only way a new account appears.
//!
//! An admin runs `arm invite` (or clicks on the Users page), reads the code out over
//! Discord, and the code is destroyed on first use. Codes are stored hashed, so a stolen
//! database cannot be used to register accounts.

use rusqlite::OptionalExtension;

use crate::db::Db;
use crate::db::ids;
use crate::error::{Error, Result};

pub struct NewInvite {
    pub code: String,
    pub expires_at: String,
}

/// Create an invite. The plaintext code is returned once and never stored, so if it is lost
/// you make another one — that is deliberate.
pub fn create(db: &Db, created_by: i64, days: u32) -> Result<NewInvite> {
    let code = ids::random_invite();
    let expires_at = ids::now_plus_hours(i64::from(days) * 24);
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute(
        "INSERT INTO invites(code_hash,created_by,created_at,expires_at) VALUES(?1,?2,?3,?4)",
        rusqlite::params![ids::hash_invite(&code), created_by, ids::now(), expires_at],
    )?;
    Ok(NewInvite { code, expires_at })
}

/// Check a code without consuming it, so the register form can say "that code has been used"
/// before asking for a password.
pub fn is_usable(db: &Db, code: &str) -> bool {
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.query_row(
        "SELECT 1 FROM invites WHERE code_hash = ?1 AND used_by IS NULL AND expires_at > ?2",
        rusqlite::params![ids::hash_invite(code), ids::now()],
        |_| Ok(()),
    )
    .optional()
    .unwrap_or(None)
    .is_some()
}

/// Why a code was refused, in words an ordinary person can act on.
pub fn explain_refusal(db: &Db, code: &str) -> Option<String> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let row: Option<(Option<i64>, String)> = conn
        .query_row(
            "SELECT used_by, expires_at FROM invites WHERE code_hash = ?1",
            rusqlite::params![ids::hash_invite(code)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()?;
    match row {
        None => Some("that invite code does not exist — check you copied all of it".into()),
        Some((Some(_), _)) => Some("that invite code has already been used".into()),
        Some((None, expires)) if expires <= ids::now() => {
            Some("that invite code has expired — ask an admin for a new one".into())
        }
        Some((None, _)) => None,
    }
}

/// Mark a code as spent by `user_id`. Called only after the account was created, so a failed
/// registration leaves the code usable.
pub fn mark_used(db: &Db, code: &str, user_id: i64) -> Result<()> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let changed = conn.execute(
        "UPDATE invites SET used_by = ?2, used_at = ?3
         WHERE code_hash = ?1 AND used_by IS NULL",
        rusqlite::params![ids::hash_invite(code), user_id, ids::now()],
    )?;
    if changed == 0 {
        return Err(Error::invalid("that invite code was already used"));
    }
    Ok(())
}

/// Codes that are still waiting for someone, for the Users page.
pub fn list_unused(db: &Db) -> Result<Vec<(i64, String, String)>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let mut stmt = conn.prepare(
        "SELECT created_by, created_at, expires_at FROM invites
         WHERE used_by IS NULL AND expires_at > ?1 ORDER BY created_at DESC",
    )?;
    let rows = stmt.query_map([ids::now()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?)
}
