//! Shared notes — the small notices that keep a server running.
//!
//! Deliberately dull: a title, a body, who wrote it, and whether everyone sees it or only
//! admins. The interesting failure modes are the ones with an audience, so the two that matter
//! are enforced here rather than in the page: a note marked for admins must never reach a
//! player's browser, and a note cannot be pinned by whoever happens to be logged in.

use rusqlite::OptionalExtension;

use crate::db::Db;
use crate::db::ids;
use crate::error::{Error, Result};

/// Long enough for "here is the whole rules list", short enough that nobody writes a novel.
pub const MAX_BODY: usize = 4000;
pub const MAX_TITLE: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub id: i64,
    pub title: String,
    pub body: String,
    pub author_name: String,
    pub created_at: String,
    pub updated_at: String,
    pub pinned: bool,
    pub admins_only: bool,
    /// Who wrote it, so only they (or an admin) can change it later.
    pub author: Option<i64>,
}

/// Who is allowed to see a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    Everyone,
    Admins,
}

impl Audience {
    pub fn parse(text: &str) -> Result<Audience> {
        match text {
            "all" => Ok(Audience::Everyone),
            "admins" => Ok(Audience::Admins),
            other => Err(Error::invalid(format!(
                "a note is visible to everyone or to admins, not to {other:?}"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Audience::Everyone => "all",
            Audience::Admins => "admins",
        }
    }
}

/// Can this person change this note? Admins can change any note; an author can change their
/// own until someone else pins it, because a pinned note is a statement about the server.
pub fn can_edit(note: &Note, user_id: i64, is_admin: bool) -> bool {
    is_admin || (!note.pinned && note.author == Some(user_id))
}

pub fn create(db: &Db, title: &str, body: &str, audience: Audience, author: i64) -> Result<Note> {
    let title = clean(title, MAX_TITLE, "a note needs a title")?;
    let body = clean(body, MAX_BODY, "a note needs some text")?;
    let now = ids::now();
    let id = ids::next_id();
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute(
        "INSERT INTO notes(id,title,body,author,created_at,updated_at,pinned,visible_to)
         VALUES(?1,?2,?3,?4,?5,?5,0,?6)",
        rusqlite::params![id, title, body, author, now, audience.as_str()],
    )?;
    drop(conn);
    crate::web::audit::record(db, Some(author), "note.create", &title).ok();
    by_id(db, id)
}

/// Change the words. `created_at` stays where it was so "posted last tuesday" stays true.
pub fn edit(db: &Db, id: i64, title: &str, body: &str, audience: Audience) -> Result<Note> {
    let title = clean(title, MAX_TITLE, "a note needs a title")?;
    let body = clean(body, MAX_BODY, "a note needs some text")?;
    let now = ids::now();
    let changed = {
        let conn = db.conn.lock().expect("db lock poisoned");
        conn.execute(
            "UPDATE notes SET title = ?2, body = ?3, updated_at = ?4, visible_to = ?5 WHERE id = ?1",
            rusqlite::params![id, title, body, now, audience.as_str()],
        )?
    };
    if changed == 0 {
        return Err(Error::invalid(format!("there is no note number {id}")));
    }
    by_id(db, id)
}

/// Pinning is an admin act, so this is only ever called from an admin path.
pub fn set_pinned(db: &Db, id: i64, pinned: bool) -> Result<Note> {
    let changed = {
        let conn = db.conn.lock().expect("db lock poisoned");
        conn.execute(
            "UPDATE notes SET pinned = ?2 WHERE id = ?1",
            rusqlite::params![id, pinned as i64],
        )?
    };
    if changed == 0 {
        return Err(Error::invalid(format!("there is no note number {id}")));
    }
    by_id(db, id)
}

pub fn remove(db: &Db, id: i64) -> Result<()> {
    let changed = {
        let conn = db.conn.lock().expect("db lock poisoned");
        conn.execute("DELETE FROM notes WHERE id = ?1", [id])?
    };
    if changed == 0 {
        return Err(Error::invalid(format!("there is no note number {id}")));
    }
    Ok(())
}

/// The notes this person is allowed to see, pinned first then newest.
///
/// The filter is in the query, not in the page, so forgetting to filter means showing nothing
/// rather than showing the admin-only ones.
pub fn visible(db: &Db, include_admin_notes: bool) -> Result<Vec<Note>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let sql = format!(
        "SELECT n.id, n.title, n.body, COALESCE(u.username, '(gone)'), n.created_at, n.updated_at,
                n.pinned, n.visible_to, n.author
         FROM notes n LEFT JOIN users u ON u.id = n.author
         {} ORDER BY n.pinned DESC, n.updated_at DESC LIMIT 100",
        if include_admin_notes {
            ""
        } else {
            "WHERE n.visible_to = 'all'"
        }
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        Ok(Note {
            id: row.get(0)?,
            title: row.get(1)?,
            body: row.get(2)?,
            author_name: row.get(3)?,
            created_at: row.get(4)?,
            updated_at: row.get(5)?,
            pinned: row.get::<_, i64>(6)? != 0,
            admins_only: row.get::<_, String>(7)? == "admins",
            author: row.get(8)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?)
}

pub fn by_id(db: &Db, id: i64) -> Result<Note> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let mut stmt = conn.prepare(
        "SELECT n.id, n.title, n.body, COALESCE(u.username, '(gone)'), n.created_at, n.updated_at,
                n.pinned, n.visible_to, n.author
         FROM notes n LEFT JOIN users u ON u.id = n.author WHERE n.id = ?1",
    )?;
    stmt.query_row([id], |row| {
        Ok(Note {
            id: row.get(0)?,
            title: row.get(1)?,
            body: row.get(2)?,
            author_name: row.get(3)?,
            created_at: row.get(4)?,
            updated_at: row.get(5)?,
            pinned: row.get::<_, i64>(6)? != 0,
            admins_only: row.get::<_, String>(7)? == "admins",
            author: row.get(8)?,
        })
    })
    .optional()?
    .ok_or_else(|| Error::invalid(format!("there is no note number {id}")))
}

fn clean(text: &str, max: usize, empty: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(Error::invalid(empty));
    }
    if text.chars().count() > max {
        return Err(Error::invalid(format!(
            "that is {} characters, and the limit is {max}",
            text.chars().count()
        )));
    }
    Ok(text.to_string())
}
