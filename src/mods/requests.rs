//! A request, and the only legal ways its status may change.
//!
//! The rule this module exists to enforce: nothing becomes `applied` without having been
//! approved and staged first, and every change carries the name of whoever made it. That is
//! the whole reason the status column is not just a text box.

use rusqlite::OptionalExtension;

use crate::db::Db;
use crate::db::ids;
use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    MapWorkshop,
    MapZip,
    MapUpload,
    Plugin,
    Extension,
    Other,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::MapWorkshop => "map-workshop",
            Kind::MapZip => "map-zip",
            Kind::MapUpload => "map-upload",
            Kind::Plugin => "plugin",
            Kind::Extension => "extension",
            Kind::Other => "other",
        }
    }

    pub fn parse(text: &str) -> Result<Kind> {
        match text {
            "map-workshop" => Ok(Kind::MapWorkshop),
            "map-zip" => Ok(Kind::MapZip),
            "map-upload" => Ok(Kind::MapUpload),
            "plugin" => Ok(Kind::Plugin),
            "extension" => Ok(Kind::Extension),
            "other" => Ok(Kind::Other),
            other => Err(Error::invalid(format!(
                "I have not heard of a request of kind {other:?}"
            ))),
        }
    }

    /// What the board calls it, in words a player wrote rather than a database column.
    pub fn label(self) -> &'static str {
        match self {
            Kind::MapWorkshop => "Workshop map",
            Kind::MapZip => "Map from a link",
            Kind::MapUpload => "Map upload",
            Kind::Plugin => "Plugin",
            Kind::Extension => "Extension",
            Kind::Other => "Something else",
        }
    }

    /// Kinds that name a place to fetch the thing from.
    pub fn needs_url(self) -> bool {
        matches!(self, Kind::MapWorkshop | Kind::MapZip)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pending,
    Approved,
    Staged,
    Applied,
    Rejected,
    Failed,
    RolledBack,
    Withdrawn,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Approved => "approved",
            Status::Staged => "staged",
            Status::Applied => "applied",
            Status::Rejected => "rejected",
            Status::Failed => "failed",
            Status::RolledBack => "rolled_back",
            Status::Withdrawn => "withdrawn",
        }
    }

    pub fn parse(text: &str) -> Result<Status> {
        match text {
            "pending" => Ok(Status::Pending),
            "approved" => Ok(Status::Approved),
            "staged" => Ok(Status::Staged),
            "applied" => Ok(Status::Applied),
            "rejected" => Ok(Status::Rejected),
            "failed" => Ok(Status::Failed),
            "rolled_back" => Ok(Status::RolledBack),
            "withdrawn" => Ok(Status::Withdrawn),
            other => Err(Error::invalid(format!("unknown request status {other:?}"))),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Status::Pending => "waiting for an admin",
            Status::Approved => "approved",
            Status::Staged => "downloaded and waiting",
            Status::Applied => "on the server",
            Status::Rejected => "declined",
            Status::Failed => "failed",
            Status::RolledBack => "put back the way it was",
            Status::Withdrawn => "withdrawn",
        }
    }
}

/// The whole state machine in one place. Anything not listed here is refused.
///
/// The shape of it: a request goes forward one step at a time, it can always be sent back a
/// step by an admin, and a decline or a rollback is the end of the line — make a new request
/// rather than resurrecting an old one, so the history stays honest.
pub fn can_transition(from: Status, to: Status) -> bool {
    use Status::*;
    matches!(
        (from, to),
        (Pending, Approved)
            | (Pending, Rejected)
            | (Pending, Withdrawn)
            | (Approved, Staged)
            | (Approved, Pending)
            | (Staged, Applied)
            | (Staged, Failed)
            | (Staged, Approved)
            | (Applied, RolledBack)
            | (Failed, Staged)
            | (Failed, Approved)
            | (Rejected, Pending)
    )
}

/// Why a transition was refused, in the words the page will show.
pub fn explain_refusal(from: Status, to: Status) -> String {
    format!(
        "a request that is {} cannot be marked {} — that is not a step in this process",
        from.label(),
        to.label()
    )
}

/// Pull the Workshop id out of a shared-file link.
///
/// Only `steamcommunity.com` counts, and only the `filedetails?id=<digits>` shape, because
/// this value later becomes part of a download command.
pub fn workshop_id_from_url(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url.trim()).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host != "steamcommunity.com" && !host.ends_with(".steamcommunity.com") {
        return None;
    }
    // A trailing slash is normal in a pasted link, so it is not part of the answer.
    if !parsed
        .path()
        .trim_end_matches('/')
        .ends_with("/filedetails")
    {
        return None;
    }
    let id = parsed
        .query_pairs()
        .find(|(key, _)| key == "id")?
        .1
        .into_owned();
    if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
        Some(id)
    } else {
        None
    }
}

/// A link we are willing to fetch later: http or https, with a host, and nothing else.
pub fn is_fetchable_url(url: &str) -> bool {
    match url::Url::parse(url.trim()) {
        Ok(parsed) => {
            matches!(parsed.scheme(), "http" | "https")
                && parsed.host_str().is_some_and(|host| !host.is_empty())
        }
        Err(_) => false,
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub id: i64,
    pub kind: Kind,
    pub title: String,
    pub why: String,
    pub source_url: Option<String>,
    pub workshop_id: Option<String>,
    pub requested_by: i64,
    pub requested_by_name: String,
    pub status: Status,
    pub created_at: String,
    pub decided_by_name: Option<String>,
    pub decided_at: Option<String>,
    pub decision_note: Option<String>,
    /// Votes added up: one person, one point, up or down.
    pub score: i64,
    pub comment_count: i64,
}

pub const MAX_TITLE: usize = 120;
pub const MAX_WHY: usize = 2000;

/// Make a request. Validation lives here rather than in the form so the command line and the
/// page cannot drift apart.
pub fn create(
    db: &Db,
    kind: Kind,
    title: &str,
    why: &str,
    source_url: Option<&str>,
    requested_by: i64,
) -> Result<Request> {
    let title = title.trim();
    let why = why.trim();
    if title.is_empty() {
        return Err(Error::invalid("it needs a name — what would you call it?"));
    }
    if title.chars().count() > MAX_TITLE {
        return Err(Error::invalid(format!(
            "that name is over {MAX_TITLE} characters; a short one is easier to read on the board"
        )));
    }
    // The reason is the part an admin actually reads, and the part people leave blank.
    if why.chars().count() < 10 {
        return Err(Error::invalid(
            "say why you want it, in a sentence — that is what an admin decides on",
        ));
    }
    if why.chars().count() > MAX_WHY {
        return Err(Error::invalid(format!(
            "that is over {MAX_WHY} characters; the important part first"
        )));
    }

    let url = source_url.map(str::trim).filter(|text| !text.is_empty());
    let workshop_id = match kind {
        Kind::MapWorkshop => {
            let url = url.ok_or_else(|| {
                Error::invalid("a Workshop map needs the link to the Workshop page")
            })?;
            Some(workshop_id_from_url(url).ok_or_else(|| {
                Error::invalid(
                    "that is not a Workshop link — it should look like \
                     https://steamcommunity.com/sharedfiles/filedetails/?id=123456789",
                )
            })?)
        }
        Kind::MapZip => {
            let url = url.ok_or_else(|| {
                Error::invalid("a map from a link needs the link — http or https")
            })?;
            if !is_fetchable_url(url) {
                return Err(Error::invalid(
                    "that link is not something I can download; it needs to start with http:// \
                     or https://",
                ));
            }
            None
        }
        _ => {
            if let Some(bad) = url.filter(|text| !is_fetchable_url(text)) {
                return Err(Error::invalid(format!(
                    "{bad:?} is not an http or https link"
                )));
            }
            None
        }
    };

    let id = {
        let conn = db.conn.lock().expect("db lock poisoned");
        conn.execute(
            "INSERT INTO requests(kind,title,why,source_url,workshop_id,requested_by,status,created_at)
             VALUES(?1,?2,?3,?4,?5,?6,'pending',?7)",
            rusqlite::params![
                kind.as_str(),
                title,
                why,
                url,
                workshop_id,
                requested_by,
                ids::now()
            ],
        )?;
        conn.last_insert_rowid()
    };
    crate::web::audit::record(db, Some(requested_by), "request.create", title).ok();
    by_id(db, id)
}

const SELECT: &str = "SELECT r.id, r.kind, r.title, r.why, r.source_url, r.workshop_id,
         r.requested_by, COALESCE(u.username, '(gone)'), r.status, r.created_at,
         d.username, r.decided_at, r.decision_note,
         COALESCE((SELECT SUM(v.value) FROM votes v WHERE v.request_id = r.id), 0),
         (SELECT COUNT(*) FROM comments c WHERE c.request_id = r.id)
         FROM requests r
         LEFT JOIN users u ON u.id = r.requested_by
         LEFT JOIN users d ON d.id = r.decided_by";

fn row_to_request(row: &rusqlite::Row<'_>) -> rusqlite::Result<Request> {
    Ok(Request {
        id: row.get(0)?,
        kind: Kind::parse(&row.get::<_, String>(1)?).unwrap_or(Kind::Other),
        title: row.get(2)?,
        why: row.get(3)?,
        source_url: row.get(4)?,
        workshop_id: row.get(5)?,
        requested_by: row.get(6)?,
        requested_by_name: row.get(7)?,
        status: Status::parse(&row.get::<_, String>(8)?).unwrap_or(Status::Pending),
        created_at: row.get(9)?,
        decided_by_name: row.get(10)?,
        decided_at: row.get(11)?,
        decision_note: row.get(12)?,
        score: row.get(13)?,
        comment_count: row.get(14)?,
    })
}

pub fn by_id(db: &Db, id: i64) -> Result<Request> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let sql = format!("{SELECT} WHERE r.id = ?1");
    let mut stmt = conn.prepare(&sql)?;
    stmt.query_row([id], row_to_request)
        .optional()?
        .ok_or_else(|| Error::invalid(format!("there is no request number {id}")))
}

/// The board, newest first. `open_only` hides the ones that are finished.
/// Every request in one state, oldest first. `arm apply` uses this to find the queue.
pub fn with_status(db: &Db, status: Status) -> Result<Vec<Request>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let sql = format!("{SELECT} WHERE r.status = ?1 ORDER BY r.id");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([status.as_str()], row_to_request)?;
    Ok(rows.collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?)
}

pub fn list(db: &Db, open_only: bool) -> Result<Vec<Request>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let sql = format!(
        "{SELECT} {}ORDER BY (r.status = 'pending') DESC, r.created_at DESC LIMIT 200",
        if open_only {
            "WHERE r.status IN ('pending','approved','staged') "
        } else {
            ""
        }
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], row_to_request)?;
    Ok(rows.collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?)
}

/// Move a request to a new status, or refuse and say why.
///
/// Every status change in the program goes through here, so there is exactly one place to
/// look when asking "how did this get applied?".
pub fn transition(
    db: &Db,
    id: i64,
    to: Status,
    actor: Option<i64>,
    note: Option<&str>,
) -> Result<Request> {
    let current = by_id(db, id)?;
    if !can_transition(current.status, to) {
        return Err(Error::invalid(explain_refusal(current.status, to)));
    }
    {
        let conn = db.conn.lock().expect("db lock poisoned");
        conn.execute(
            "UPDATE requests SET status = ?2, decided_by = ?3, decided_at = ?4, decision_note = ?5
             WHERE id = ?1",
            rusqlite::params![id, to.as_str(), actor, ids::now(), note],
        )?;
    }
    crate::web::audit::record(
        db,
        actor,
        &format!("request.{}", to.as_str()),
        &format!("#{} {}", id, current.title),
    )
    .ok();
    by_id(db, id)
}

/// Only the person who asked may withdraw it, and only while it is still waiting.
pub fn can_withdraw(request: &Request, user_id: i64) -> bool {
    request.requested_by == user_id && request.status == Status::Pending
}

/// One vote per person per request. Voting again changes your mind instead of adding a
/// second vote, which is what people expect from the button.
pub fn vote(db: &Db, request_id: i64, user_id: i64, value: i8) -> Result<i64> {
    if ![-1, 1].contains(&value) {
        return Err(Error::invalid("a vote is up or down"));
    }
    {
        let conn = db.conn.lock().expect("db lock poisoned");
        conn.execute(
            "INSERT INTO votes(request_id,user_id,value,created_at) VALUES(?1,?2,?3,?4)
             ON CONFLICT(request_id,user_id) DO UPDATE SET value = excluded.value",
            rusqlite::params![request_id, user_id, value as i64, ids::now()],
        )?;
    }
    Ok(by_id(db, request_id)?.score)
}

pub const MAX_COMMENT: usize = 4000;

pub fn comment(db: &Db, request_id: i64, user_id: i64, body: &str) -> Result<()> {
    let body = body.trim();
    if body.is_empty() {
        return Err(Error::invalid("write something first"));
    }
    if body.chars().count() > MAX_COMMENT {
        return Err(Error::invalid(format!(
            "that comment is over {MAX_COMMENT} characters"
        )));
    }
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute(
        "INSERT INTO comments(request_id,user_id,body,created_at) VALUES(?1,?2,?3,?4)",
        rusqlite::params![request_id, user_id, body, ids::now()],
    )?;
    Ok(())
}

/// Who may delete a comment: the person who wrote it, or an admin.
pub fn can_delete_comment(comment_user_id: i64, actor_id: i64, actor_is_admin: bool) -> bool {
    comment_user_id == actor_id || actor_is_admin
}

/// A comment with the name of whoever wrote it.
#[derive(Debug, Clone)]
pub struct Comment {
    pub id: i64,
    pub author: String,
    pub body: String,
    pub created_at: String,
}

pub fn comments(db: &Db, request_id: i64) -> Result<Vec<Comment>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    let mut stmt = conn.prepare(
        "SELECT c.id, COALESCE(u.username,'(gone)'), c.body, c.created_at
         FROM comments c LEFT JOIN users u ON u.id = c.user_id
         WHERE c.request_id = ?1 ORDER BY c.id",
    )?;
    let rows = stmt.query_map([request_id], |r| {
        Ok(Comment {
            id: r.get(0)?,
            author: r.get(1)?,
            body: r.get(2)?,
            created_at: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?)
}

/// What this person voted, so the page can show it as already pressed.
pub fn my_vote(db: &Db, request_id: i64, user_id: i64) -> Result<Option<i64>> {
    let conn = db.conn.lock().expect("db lock poisoned");
    Ok(conn
        .query_row(
            "SELECT value FROM votes WHERE request_id = ?1 AND user_id = ?2",
            rusqlite::params![request_id, user_id],
            |r| r.get(0),
        )
        .optional()?)
}
