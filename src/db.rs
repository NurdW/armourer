//! SQLite: opening it, and getting the schema up to date.

pub mod ids;

use std::path::Path;
use std::sync::Mutex;

use rusqlite::Connection;

use crate::error::{Error, Result};

/// Migrations, in order. The version stored in `meta` is the count of applied entries, so a
/// new file must be appended here and never inserted before an existing one.
const MIGRATIONS: &[(&str, &str)] = &[
    ("0001_init", include_str!("../migrations/0001_init.sql")),
    (
        "0002_backup_links",
        include_str!("../migrations/0002_backup_links.sql"),
    ),
    (
        "0003_note_titles",
        include_str!("../migrations/0003_note_titles.sql"),
    ),
    (
        "0004_apply_waits",
        include_str!("../migrations/0004_apply_waits.sql"),
    ),
];

/// How many migrations this build knows about. The recorded `schema_version` should equal
/// this after a migrate, and the test suite asserts against it rather than a hard-coded
/// number, so adding a migration file never breaks a test.
pub fn migration_count() -> usize {
    MIGRATIONS.len()
}

pub struct Db {
    /// One connection behind a mutex. SQLite is fast enough that a pool would only add
    /// locking questions; the web handlers do tiny queries, not long scans.
    pub conn: Mutex<Connection>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Db> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)
            .map_err(|e| Error::config(format!("cannot open database {}: {e}", path.display())))?;
        Self::configure(&conn)?;
        Ok(Db {
            conn: Mutex::new(conn),
        })
    }

    /// For tests: a database that lives only in memory.
    pub fn open_in_memory() -> Result<Db> {
        let conn = Connection::open_in_memory()?;
        Self::configure(&conn)?;
        Ok(Db {
            conn: Mutex::new(conn),
        })
    }

    fn configure(conn: &Connection) -> Result<()> {
        // WAL so a status poll reading the db never blocks a write, foreign keys because
        // silent orphans are worse than an error, and a busy timeout so two commands run at
        // once (say `arm apply` while the server runs) wait instead of failing.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(())
    }

    /// Apply any migration that has not been applied yet. Safe to call on every start.
    pub fn migrate(&self) -> Result<()> {
        let conn = self.conn.lock().expect("db lock poisoned");
        conn.execute(
            "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
            [],
        )?;
        let stored = self
            .meta_on(&conn, "schema_version")?
            .unwrap_or_else(|| "0".into());
        let current: i64 = stored.parse().map_err(|e| {
            Error::Invalid(format!(
                "schema_version in the database is not a number ({stored:?}): {e}"
            ))
        })?;

        for (index, (name, sql)) in MIGRATIONS.iter().enumerate() {
            let version = index as i64 + 1;
            if version <= current {
                continue;
            }
            tracing::info!(migration = name, "applying schema change");
            conn.execute_batch("BEGIN")?;
            match conn.execute_batch(sql) {
                Ok(()) => {
                    conn.execute(
                        "INSERT INTO meta(key,value) VALUES('schema_version',?1)
                         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                        rusqlite::params![version.to_string()],
                    )?;
                    conn.execute_batch("COMMIT")?;
                }
                Err(err) => {
                    // A half-applied migration is worse than no migration: roll it back and
                    // say which file failed, because that is the one to fix.
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(Error::Db(err).context(format!("migration {name} failed")));
                }
            }
        }
        Ok(())
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("db lock poisoned");
        self.meta_on(&conn, key)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock().expect("db lock poisoned");
        conn.execute(
            "INSERT INTO meta(key,value) VALUES(?1,?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            rusqlite::params![key, value],
        )?;
        Ok(())
    }

    fn meta_on(&self, conn: &Connection, key: &str) -> Result<Option<String>> {
        let mut stmt = conn.prepare("SELECT value FROM meta WHERE key = ?1")?;
        let mut rows = stmt.query(rusqlite::params![key])?;
        match rows.next()? {
            Some(row) => Ok(Some(row.get(0)?)),
            None => Ok(None),
        }
    }

    /// Snapshot the database into `dest` for a backup.
    ///
    /// Copying a live SQLite file can produce an archive that only turns out to be corrupt
    /// when you need it, so this uses SQLite's own backup command.
    pub fn snapshot_to(&self, dest: &Path) -> Result<()> {
        let conn = self.conn.lock().expect("db lock poisoned");
        conn.execute(
            "VACUUM INTO ?1",
            rusqlite::params![dest.to_string_lossy().as_ref()],
        )?;
        Ok(())
    }
}
