//! `scomber.db`: connection journal (audit), candidates and statistics.
//!
//! The library (what the user wants) lives in `library.toml`; this database
//! only records what happened. Targets are referenced by their display key
//! `user@host[:port]`, so the journal stays readable on its own.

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
];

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
                .with_context(|| format!("не удалось создать {}", path.display()))?;
        } else {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).ok();
        }
        let conn = Connection::open(path).with_context(|| format!("не удалось открыть {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let mut db = Self { conn };
        db.migrate()
            .with_context(|| format!("не удалось обновить схему {}", path.display()))?;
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
            anyhow::bail!(
                "база создана более новой версией Scomber (схема {version}, эта версия знает до {})",
                MIGRATIONS.len()
            );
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

    pub fn session_close(&self, row: i64, ended_at: i64, reason: &str) -> anyhow::Result<()> {
        self.conn.execute(
            "UPDATE sessions SET ended_at = ?1, exit_reason = ?2 WHERE id = ?3 AND ended_at IS NULL",
            rusqlite::params![ended_at, reason, row],
        )?;
        Ok(())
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
                self.session_close(id, now, "Scomber был прерван")?;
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
