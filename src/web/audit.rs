//! The audit log: who did what to this server, and when.
//!
//! Written on the way *in*, not on the way out — if a restart fails, the fact that someone
//! asked for it is still worth knowing. The actor is a user id, not a typed-in name, so a
//! renamed account still shows up as the same person.

use crate::db::Db;
use crate::db::ids;
use crate::error::Result;

pub fn record(db: &Db, actor: Option<i64>, action: &str, detail: &str) -> Result<()> {
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute(
        "INSERT INTO actions(actor,action,detail,created_at) VALUES(?1,?2,?3,?4)",
        rusqlite::params![actor, action, detail, ids::now()],
    )?;
    Ok(())
}

/// Most recent first, for the dashboard: (who, what, detail, when).
///
/// `who` is the username, or `system` for anything the program did on its own.
pub fn recent(db: &Db, limit: i64) -> Result<Vec<(String, String, String, String)>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let mut stmt = conn.prepare(
        "SELECT COALESCE(u.username, 'system'), a.action, a.detail, a.created_at
         FROM actions a LEFT JOIN users u ON u.id = a.actor
         ORDER BY a.id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?)
}
