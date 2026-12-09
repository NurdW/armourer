//! The audit log: who did what to this server, and when.
//!
//! Written on the way *in*, not on the way out — if a restart fails, the fact that someone
//! asked for it is still worth knowing.

use crate::db::Db;
use crate::db::ids;
use crate::error::Result;

pub fn record(db: &Db, actor: Option<&str>, action: &str, detail: &str) -> Result<()> {
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute(
        "INSERT INTO audit_log(actor,action,detail,created_at) VALUES(?1,?2,?3,?4)",
        rusqlite::params![actor, action, detail, ids::now()],
    )?;
    Ok(())
}

/// Most recent first, for the dashboard.
pub fn recent(db: &Db, limit: i64) -> Result<Vec<(String, String, String, String)>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let mut stmt = conn.prepare(
        "SELECT COALESCE(actor,'system'), action, detail, created_at
         FROM audit_log ORDER BY id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?)
}
