//! SQLite-backed structured history store (PLAN-090 T-01).
//!
//! Stores each command execution with structured metadata:
//! `cwd`, `exit_status`, `duration_ms`, `session_id`, `timestamp_ms`.
//! Uses `rusqlite 0.30` (matching root `Cargo.lock`) with WAL mode and
//! one-time migration from legacy plain-text `~/.auto-shell-history`.

use std::path::Path;
use std::sync::{Arc, Mutex};

use miette::{IntoDiagnostic, Result};
use rusqlite::{params, Connection, OptionalExtension};

/// A single structured history record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub id: i64,
    pub command: String,
    pub cwd: Option<String>,
    pub exit_status: Option<i32>,
    pub duration_ms: Option<i64>,
    pub session_id: Option<i64>,
    pub timestamp_ms: i64,
}

impl HistoryEntry {
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            id: 0,
            command: command.into(),
            cwd: None,
            exit_status: None,
            duration_ms: None,
            session_id: None,
            timestamp_ms: now_millis(),
        }
    }
}

/// Thread-safe, cloneable SQLite history store.
#[derive(Clone)]
pub struct HistoryStore {
    conn: Arc<Mutex<Connection>>,
}

impl HistoryStore {
    /// Open (or create) a file-backed SQLite history database.
    /// If the `history` table is empty and `legacy_txt` exists, imports
    /// non-empty lines in a single transaction as a one-time migration.
    pub fn open_file(db_path: &Path, legacy_txt: Option<&Path>) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).into_diagnostic()?;
        }
        let conn = Connection::open(db_path).into_diagnostic()?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .into_diagnostic()?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .into_diagnostic()?;
        let store = Self::from_connection(conn)?;
        if let Some(txt) = legacy_txt {
            if txt.exists() && store.count() == 0 {
                store.migrate_legacy_file(txt)?;
            }
        }
        Ok(store)
    }

    /// Open an in-memory SQLite history store (used for `--private` mode and tests).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().into_diagnostic()?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                command TEXT NOT NULL,
                cwd TEXT,
                exit_status INTEGER,
                duration_ms INTEGER,
                session_id INTEGER,
                timestamp_ms INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_history_ts ON history(timestamp_ms DESC);
            CREATE INDEX IF NOT EXISTS idx_history_cwd ON history(cwd);
            CREATE INDEX IF NOT EXISTS idx_history_session ON history(session_id);",
        )
        .into_diagnostic()?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn migrate_legacy_file(&self, legacy_txt: &Path) -> Result<()> {
        let Ok(content) = std::fs::read_to_string(legacy_txt) else {
            return Ok(());
        };
        let mut guard = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let tx = guard.transaction().into_diagnostic()?;
        let base_ts = now_millis();
        {
            let mut stmt = tx
                .prepare("INSERT INTO history (command, timestamp_ms) VALUES (?1, ?2)")
                .into_diagnostic()?;
            for (idx, line) in content.lines().enumerate() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                stmt.execute(params![trimmed, base_ts + idx as i64])
                    .into_diagnostic()?;
            }
        }
        tx.commit().into_diagnostic()?;
        Ok(())
    }

    /// Save a history entry. If `entry.id > 0`, updates the existing row;
    /// otherwise inserts a new row and returns its assigned `id`.
    pub fn save(&self, entry: &HistoryEntry) -> Result<i64> {
        let guard = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        if entry.id > 0 {
            guard
                .execute(
                    "UPDATE history
                     SET command = ?1, cwd = ?2, exit_status = ?3, duration_ms = ?4, session_id = ?5, timestamp_ms = ?6
                     WHERE id = ?7",
                    params![
                        entry.command,
                        entry.cwd,
                        entry.exit_status,
                        entry.duration_ms,
                        entry.session_id,
                        entry.timestamp_ms,
                        entry.id,
                    ],
                )
                .into_diagnostic()?;
            Ok(entry.id)
        } else {
            guard
                .execute(
                    "INSERT INTO history (command, cwd, exit_status, duration_ms, session_id, timestamp_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        entry.command,
                        entry.cwd,
                        entry.exit_status,
                        entry.duration_ms,
                        entry.session_id,
                        entry.timestamp_ms,
                    ],
                )
                .into_diagnostic()?;
            Ok(guard.last_insert_rowid())
        }
    }

    /// Update execution context (`cwd`, `exit_status`, `duration_ms`) for an entry.
    pub fn update_context(
        &self,
        id: i64,
        cwd: Option<&str>,
        exit_status: Option<i32>,
        duration_ms: Option<i64>,
    ) -> Result<()> {
        let guard = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .execute(
                "UPDATE history
                 SET cwd = COALESCE(?1, cwd),
                     exit_status = COALESCE(?2, exit_status),
                     duration_ms = COALESCE(?3, duration_ms)
                 WHERE id = ?4",
                params![cwd, exit_status, duration_ms, id],
            )
            .into_diagnostic()?;
        Ok(())
    }

    /// Load a single entry by `id`.
    pub fn load(&self, id: i64) -> Result<Option<HistoryEntry>> {
        let guard = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .query_row(
                "SELECT id, command, cwd, exit_status, duration_ms, session_id, timestamp_ms
                 FROM history WHERE id = ?1",
                params![id],
                row_to_entry,
            )
            .optional()
            .into_diagnostic()
    }

    /// Search entries with optional prefix, substring, cwd, and session filters.
    pub fn search(
        &self,
        prefix: Option<&str>,
        substr: Option<&str>,
        cwd: Option<&str>,
        session_id: Option<i64>,
        limit: usize,
        ascending: bool,
    ) -> Vec<HistoryEntry> {
        let guard = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let mut clauses: Vec<String> = Vec::new();
        let mut values: Vec<rusqlite::types::Value> = Vec::new();

        if let Some(p) = prefix.filter(|s| !s.is_empty()) {
            clauses.push("command LIKE ? ESCAPE '\\'".to_string());
            values.push(rusqlite::types::Value::Text(format!(
                "{}%",
                escape_like(p)
            )));
        }
        if let Some(s) = substr.filter(|s| !s.is_empty()) {
            clauses.push("command LIKE ? ESCAPE '\\'".to_string());
            values.push(rusqlite::types::Value::Text(format!(
                "%{}%",
                escape_like(s)
            )));
        }
        if let Some(c) = cwd.filter(|s| !s.is_empty()) {
            clauses.push("cwd = ?".to_string());
            values.push(rusqlite::types::Value::Text(c.to_string()));
        }
        if let Some(sid) = session_id {
            clauses.push("session_id = ?".to_string());
            values.push(rusqlite::types::Value::Integer(sid));
        }

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        let order = if ascending { "ASC" } else { "DESC" };
        let cap = limit.max(1) as i64;
        values.push(rusqlite::types::Value::Integer(cap));

        let sql = format!(
            "SELECT id, command, cwd, exit_status, duration_ms, session_id, timestamp_ms
             FROM history {where_sql}
             ORDER BY id {order}
             LIMIT ?"
        );

        let Ok(mut stmt) = guard.prepare(&sql) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(values), row_to_entry) else {
            return Vec::new();
        };
        rows.flatten().collect()
    }

    /// Return the most recent `limit` entries (newest first).
    pub fn recent(&self, limit: usize, session_id: Option<i64>) -> Vec<HistoryEntry> {
        self.search(None, None, None, session_id, limit, false)
    }

    /// Return the most recent `limit` command strings in chronological order (oldest first).
    pub fn recent_commands(&self, limit: usize) -> Vec<String> {
        let mut entries = self.recent(limit, None);
        entries.reverse();
        entries.into_iter().map(|e| e.command).collect()
    }

    /// Extract last-argument tokens from recent commands (newest first, deduplicated
    /// consecutively) for Fish-style `Alt+Up` / `Alt+.` argument picking.
    pub fn argument_tokens(&self, max_entries: usize) -> Vec<String> {
        let entries = self.recent(max_entries, None);
        let mut tokens = Vec::new();
        for entry in entries {
            let parts = ash_core::parser::parse_args(&entry.command);
            if parts.len() >= 2 {
                if let Some(last) = parts.last() {
                    if !last.is_empty() && tokens.last() != Some(last) {
                        tokens.push(last.clone());
                    }
                }
            }
        }
        tokens
    }

    /// Delete an entry by `id`.
    pub fn delete(&self, id: i64) -> Result<()> {
        let guard = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .execute("DELETE FROM history WHERE id = ?1", params![id])
            .into_diagnostic()?;
        Ok(())
    }

    /// Clear all history entries.
    pub fn clear(&self) -> Result<()> {
        let guard = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        guard.execute("DELETE FROM history", []).into_diagnostic()?;
        Ok(())
    }

    /// Count total history entries.
    pub fn count(&self) -> usize {
        let guard = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .query_row("SELECT COUNT(*) FROM history", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0) as usize
    }
}

fn row_to_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryEntry> {
    Ok(HistoryEntry {
        id: row.get(0)?,
        command: row.get(1)?,
        cwd: row.get(2)?,
        exit_status: row.get(3)?,
        duration_ms: row.get(4)?,
        session_id: row.get(5)?,
        timestamp_ms: row.get(6)?,
    })
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_update_context_and_search_roundtrip() {
        let store = HistoryStore::open_in_memory().unwrap();
        let mut e1 = HistoryEntry::new("ls -la");
        e1.session_id = Some(42);
        let id1 = store.save(&e1).unwrap();
        store
            .update_context(id1, Some("/tmp/proj"), Some(0), Some(14))
            .unwrap();

        let mut e2 = HistoryEntry::new("cargo test");
        e2.session_id = Some(42);
        let id2 = store.save(&e2).unwrap();
        store
            .update_context(id2, Some("/tmp/proj"), Some(101), Some(3200))
            .unwrap();

        let loaded = store.load(id2).unwrap().unwrap();
        assert_eq!(loaded.command, "cargo test");
        assert_eq!(loaded.cwd.as_deref(), Some("/tmp/proj"));
        assert_eq!(loaded.exit_status, Some(101));
        assert_eq!(loaded.duration_ms, Some(3200));
        assert_eq!(loaded.session_id, Some(42));

        let by_prefix = store.search(Some("cargo"), None, None, None, 10, false);
        assert_eq!(by_prefix.len(), 1);
        assert_eq!(by_prefix[0].id, id2);

        let by_cwd = store.search(None, None, Some("/tmp/proj"), Some(42), 10, true);
        assert_eq!(by_cwd.len(), 2);
        assert_eq!(by_cwd[0].command, "ls -la");
        assert_eq!(by_cwd[1].command, "cargo test");

        assert_eq!(store.recent_commands(10), vec!["ls -la", "cargo test"]);
        assert_eq!(store.argument_tokens(10), vec!["test", "-la"]);
    }

    #[test]
    fn open_file_migrates_legacy_text_once() {
        let dir = std::env::temp_dir().join(format!("ash-hist-mig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let txt = dir.join("old_history.txt");
        let db = dir.join("history.db");
        std::fs::write(&txt, "echo one\n\ncd /tmp\nls -la\n").unwrap();

        let store = HistoryStore::open_file(&db, Some(&txt)).unwrap();
        assert_eq!(store.count(), 3);
        assert_eq!(store.recent_commands(10), vec!["echo one", "cd /tmp", "ls -la"]);

        // Re-opening must not duplicate migrated lines.
        let store2 = HistoryStore::open_file(&db, Some(&txt)).unwrap();
        assert_eq!(store2.count(), 3);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
