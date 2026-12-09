//! `scomber.db`: connection journal (audit), candidates and statistics.
//!
//! The library (what the user wants) lives in `library.toml`; this database
//! only records what happened. Targets are referenced by their display key
//! `user@host[:port]`, so the journal stays readable on its own.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use anyhow::Context;
use rusqlite::{Connection, OptionalExtension};

use crate::fsutil;

/// Bump when adding a migration to `MIGRATIONS`.
const MIGRATIONS: &[&str] = &[
    // v1
    r#"
    CREATE TABLE sessions (
        id            INTEGER PRIMARY KEY,
        target        TEXT    NOT NULL,          -- user@host[:port]
        kind          TEXT    NOT NULL,          -- tunnel | shell | scp | sftp | rsync | copy-id | other
        tunnel_bind   TEXT,                      -- for kind = tunnel
        origin        TEXT    NOT NULL,          -- own (started by Scomber) | foreign (seen in /proc)
        pid           INTEGER,
        started_at    INTEGER NOT NULL,          -- unix seconds
        ended_at      INTEGER,
        auth_method   TEXT,                      -- publickey | password | keyboard-interactive | unknown
        auth_key      TEXT,                      -- path or agent comment
        auth_key_fp   TEXT,                      -- SHA256:…
        password_from TEXT,                      -- vault | typed (when auth_method is password-like)
        exit_reason   TEXT,
        bytes_read    INTEGER,
        bytes_written INTEGER
    );
    CREATE INDEX sessions_target ON sessions(target, started_at);
    CREATE INDEX sessions_open ON sessions(ended_at) WHERE ended_at IS NULL;

    CREATE TABLE candidates (
        target      TEXT PRIMARY KEY,            -- user@host[:port]
        sources     TEXT NOT NULL,               -- comma list: process,history,ssh_config,scomber
        first_seen  INTEGER NOT NULL,
        last_seen   INTEGER NOT NULL,
        seen_count  INTEGER NOT NULL DEFAULT 1,
        hidden      INTEGER NOT NULL DEFAULT 0,  -- 1 = never suggest again
        snooze_until INTEGER                     -- suggest again after this time
    );
    "#,
    // v2: failures for the audit, without guessing from exit_reason texts.
    r#"
    ALTER TABLE sessions ADD COLUMN failed INTEGER NOT NULL DEFAULT 0;
    "#,
    // v3: "not now" for a candidate lasts until it is seen more often than then.
    r#"
    ALTER TABLE candidates ADD COLUMN snooze_count INTEGER;
    "#,
];

/// What the user said about a candidate.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CandidateMark {
    pub hidden: bool,
    /// "Not now": hidden until seen after this time…
    pub snooze_until: Option<i64>,
    /// …or more often than this.
    pub snooze_count: Option<u32>,
}

impl CandidateMark {
    pub fn hides(&self, c: &crate::candidates::Candidate) -> bool {
        if self.hidden {
            return true;
        }
        match (self.snooze_until, self.snooze_count) {
            (Some(until), Some(count)) => c.last.is_none_or(|l| l <= until) && c.count <= count,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AuditRow {
    pub target: String,
    pub tunnel_bind: Option<String>,
    pub last: i64,
    pub count: i64,
    pub seconds: i64,
    pub failures: i64,
    /// e.g. "publickey /home/u/.ssh/laba", "password".
    pub last_auth: Option<String>,
    /// How many of `count` were seen from outside Scomber.
    pub foreign: i64,
}

pub struct Db {
    conn: Connection,
}

impl Db {
    /// Open (creating if needed) with mode 0600 and run pending migrations.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            fsutil::ensure_private_dir(dir)?;
        }
        if !path.exists() {
            // Create the file ourselves so it never exists with a wider mode.
            OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(path)
                .with_context(|| tf!("не удалось создать {}", "cannot create {}", path.display()))?;
        } else {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).ok();
        }
        let conn =
            Connection::open(path).with_context(|| tf!("не удалось открыть {}", "cannot open {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let mut db = Self { conn };
        db.migrate().with_context(|| {
            tf!(
                "не удалось обновить схему {}",
                "cannot upgrade the schema of {}",
                path.display()
            )
        })?;
        Ok(db)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> anyhow::Result<Self> {
        let mut db = Self {
            conn: Connection::open_in_memory()?,
        };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&mut self) -> anyhow::Result<()> {
        let version = self.schema_version()?;
        if version > MIGRATIONS.len() {
            anyhow::bail!(tf!(
                "база создана более новой версией Scomber (схема {version}, эта версия знает до {})",
                "the database was made by a newer Scomber (schema {version}, this version knows up to {})",
                MIGRATIONS.len()
            ));
        }
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = self.conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
            tx.commit()?;
        }
        Ok(())
    }

    pub fn schema_version(&self) -> anyhow::Result<usize> {
        let v: i64 = self.conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        Ok(usize::try_from(v).unwrap_or(usize::MAX))
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Journal a session Scomber started itself (`kind`: shell, tunnel, …). Returns the row id.
    pub fn session_open(&self, target: &str, kind: &str, pid: Option<u32>, started_at: i64) -> anyhow::Result<i64> {
        self.conn.execute(
            "INSERT INTO sessions(target, kind, origin, pid, started_at) VALUES (?1, ?2, 'own', ?3, ?4)",
            rusqlite::params![target, kind, pid, started_at],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn session_auth(&self, row: i64, auth: &crate::sshlog::AuthInfo) -> anyhow::Result<()> {
        self.conn.execute(
            "UPDATE sessions SET auth_method = ?1, auth_key = ?2, auth_key_fp = ?3 WHERE id = ?4",
            rusqlite::params![auth.method, auth.key, auth.fingerprint, row],
        )?;
        Ok(())
    }

    pub fn session_close(&self, row: i64, ended_at: i64, reason: &str, failed: bool) -> anyhow::Result<()> {
        self.conn.execute(
            "UPDATE sessions SET ended_at = ?1, exit_reason = ?2, failed = ?3 WHERE id = ?4 AND ended_at IS NULL",
            rusqlite::params![ended_at, reason, failed, row],
        )?;
        Ok(())
    }

    /// A connection seen in /proc, not started by Scomber.
    pub fn foreign_open(&self, f: &crate::procscan::Foreign) -> anyhow::Result<i64> {
        self.conn.execute(
            "INSERT INTO sessions(target, kind, origin, pid, started_at, auth_method, auth_key)
             VALUES (?1, ?2, 'foreign', ?3, ?4, 'unknown', ?5)",
            rusqlite::params![f.target, f.kind.db(), f.pid, f.started_at, f.auth_guess],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn foreign_close(&self, row: i64, ended_at: i64, read: u64, written: u64) -> anyhow::Result<()> {
        self.conn.execute(
            "UPDATE sessions SET ended_at = ?1, exit_reason = ?5, bytes_read = ?2, bytes_written = ?3
             WHERE id = ?4 AND ended_at IS NULL",
            rusqlite::params![
                ended_at,
                read as i64,
                written as i64,
                row,
                t!("процесс завершён", "process ended")
            ],
        )?;
        Ok(())
    }

    /// Note that `target` was seen in `source` (process, history, ssh_config, scomber).
    pub fn candidate_seen(&self, target: &str, source: &str, at: i64) -> anyhow::Result<()> {
        let existing: Option<String> = self
            .conn
            .query_row("SELECT sources FROM candidates WHERE target = ?1", [target], |r| {
                r.get(0)
            })
            .optional()?;
        match existing {
            None => {
                self.conn.execute(
                    "INSERT INTO candidates(target, sources, first_seen, last_seen) VALUES (?1, ?2, ?3, ?3)",
                    rusqlite::params![target, source, at],
                )?;
            }
            Some(sources) => {
                let mut list: Vec<&str> = sources.split(',').filter(|s| !s.is_empty()).collect();
                if !list.contains(&source) {
                    list.push(source);
                }
                self.conn.execute(
                    "UPDATE candidates SET sources = ?1, last_seen = MAX(last_seen, ?2), seen_count = seen_count + 1
                     WHERE target = ?3",
                    rusqlite::params![list.join(","), at, target],
                )?;
            }
        }
        Ok(())
    }

    /// Candidates the daemon and Scomber recorded: key, sources, count, last seen.
    pub fn candidates_stored(&self) -> anyhow::Result<Vec<crate::candidates::Stored>> {
        let mut st = self
            .conn
            .prepare("SELECT target, sources, seen_count, last_seen FROM candidates WHERE sources <> ''")?;
        let rows = st
            .query_map([], |r| {
                let sources: String = r.get(1)?;
                Ok((
                    r.get::<_, String>(0)?,
                    sources
                        .split(',')
                        .filter_map(crate::candidates::Source::from_db)
                        .collect(),
                    r.get::<_, i64>(2)? as u32,
                    r.get::<_, i64>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Hidden and "not now" marks by candidate key.
    pub fn candidate_marks(&self) -> anyhow::Result<HashMap<String, CandidateMark>> {
        let mut st = self
            .conn
            .prepare("SELECT target, hidden, snooze_until, snooze_count FROM candidates")?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    CandidateMark {
                        hidden: r.get(1)?,
                        snooze_until: r.get(2)?,
                        snooze_count: r.get::<_, Option<i64>>(3)?.map(|c| c as u32),
                    },
                ))
            })?
            .collect::<Result<HashMap<_, _>, _>>()?;
        Ok(rows)
    }

    /// Mark a candidate: hidden for good, "not now" (until seen again), or clear both.
    pub fn candidate_mark(&self, key: &str, mark: &CandidateMark, now: i64) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO candidates(target, sources, first_seen, last_seen, seen_count, hidden, snooze_until, snooze_count)
             VALUES (?1, '', ?2, 0, 0, ?3, ?4, ?5)
             ON CONFLICT(target) DO UPDATE SET hidden = ?3, snooze_until = ?4, snooze_count = ?5",
            rusqlite::params![key, now, mark.hidden, mark.snooze_until, mark.snooze_count.map(i64::from)],
        )?;
        Ok(())
    }

    /// Where each key fingerprint got in: fingerprint, target, times, last time.
    pub fn key_usage(&self) -> anyhow::Result<Vec<(String, String, i64, i64)>> {
        let mut st = self.conn.prepare(
            "SELECT auth_key_fp, target, COUNT(*), MAX(started_at) FROM sessions
             WHERE auth_method = 'publickey' AND auth_key_fp IS NOT NULL
             GROUP BY auth_key_fp, target ORDER BY MAX(started_at) DESC",
        )?;
        let rows = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Per target (and tunnel bind): last use, count, total seconds, last auth, failures.
    pub fn audit(&self, now: i64) -> anyhow::Result<Vec<AuditRow>> {
        let mut st = self.conn.prepare(
            "SELECT target, tunnel_bind, MAX(started_at), COUNT(*),
                    SUM(COALESCE(ended_at, ?1) - started_at), SUM(failed),
                    (SELECT s2.auth_method || COALESCE(' ' || s2.auth_key, '') FROM sessions s2
                      WHERE s2.target = s.target AND s2.tunnel_bind IS s.tunnel_bind AND s2.auth_method IS NOT NULL
                      ORDER BY s2.started_at DESC LIMIT 1),
                    SUM(origin = 'foreign')
             FROM sessions s GROUP BY target, tunnel_bind ORDER BY target, tunnel_bind",
        )?;
        let rows = st
            .query_map([now], |r| {
                Ok(AuditRow {
                    target: r.get(0)?,
                    tunnel_bind: r.get(1)?,
                    last: r.get(2)?,
                    count: r.get(3)?,
                    seconds: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    failures: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    last_auth: r.get(6)?,
                    foreign: r.get::<_, Option<i64>>(7)?.unwrap_or(0),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Close journal rows of non-tunnel sessions whose process is gone (a crashed TUI).
    pub fn close_orphan_sessions(&self, now: i64) -> anyhow::Result<usize> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, pid FROM sessions WHERE ended_at IS NULL AND origin = 'own' AND kind <> 'tunnel'")?;
        let rows: Vec<(i64, Option<i64>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut n = 0;
        for (id, pid) in rows {
            let alive = pid.is_some_and(|p| Path::new(&format!("/proc/{p}")).exists());
            if !alive {
                self.session_close(id, now, t!("Scomber был прерван", "Scomber was interrupted"), false)?;
                n += 1;
            }
        }
        Ok(n)
    }

    /// When the target was last used and how many sessions it had.
    pub fn usage(&self, target: &str) -> anyhow::Result<Option<(i64, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT MAX(started_at), COUNT(*) FROM sessions WHERE target = ?1 HAVING COUNT(*) > 0",
                [target],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn creates_private_db_with_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/scomber.db");
        let db = Db::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), MIGRATIONS.len());
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        drop(db);
        // reopening is a no-op migration
        assert_eq!(Db::open(&path).unwrap().schema_version().unwrap(), MIGRATIONS.len());
    }

    #[test]
    fn refuses_newer_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scomber.db");
        Db::open(&path)
            .unwrap()
            .conn()
            .pragma_update(None, "user_version", 99)
            .unwrap();
        let err = Db::open(&path).err().unwrap().to_string();
        assert!(err.contains("обновить схему"), "{err}");
    }

    #[test]
    fn usage_counts_sessions() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.usage("u@h").unwrap(), None);
        for t in [100, 300, 200] {
            db.conn()
                .execute(
                    "INSERT INTO sessions(target, kind, origin, started_at) VALUES ('u@h', 'shell', 'own', ?1)",
                    [t],
                )
                .unwrap();
        }
        assert_eq!(db.usage("u@h").unwrap(), Some((300, 3)));
    }
}
