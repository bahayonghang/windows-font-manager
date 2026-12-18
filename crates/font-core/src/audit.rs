//! Immutable, append-only SQLite audit log (`audit_log`, `ADR-0004` / Issue #10).
//!
//! Only exposes [`StateDb::append_audit_entry`] and [`StateDb::list_audit_log`] —
//! update and delete operations are intentionally absent so every state-changing
//! attempt (succeeded, failed, or permission-denied) remains tamper-evident.

use std::collections::HashSet;

use rusqlite::{params, params_from_iter, types::Value as SqlValue};
use serde::{Deserialize, Serialize};

use crate::db::{DbError, StateDb};

/// Input payload for recording one immutable audit log entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewAuditEntry {
    pub channel: String,
    pub client_name: Option<String>,
    pub action: String,
    pub target_summary: String,
    pub safety_snapshot: Option<String>,
    pub success: bool,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

/// Persisted immutable entry stored in `audit_log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: i64,
    pub timestamp: String,
    pub channel: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    pub action: String,
    pub target_summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub safety_snapshot: Option<String>,
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

/// Optional filters for [`StateDb::list_audit_log`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditFilter {
    pub action: Option<String>,
    pub client_name: Option<String>,
    pub channel: Option<String>,
    pub success: Option<bool>,
}

impl StateDb {
    /// Ensure `audit_log` contains all required columns via idempotent migration while
    /// staying backward-compatible with databases created by the base schema v1.
    pub fn ensure_audit_schema(&self) -> Result<(), DbError> {
        if self.readonly {
            return Ok(());
        }
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS audit_log (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp       TEXT NOT NULL,
                channel         TEXT NOT NULL,
                client_name     TEXT,
                action          TEXT NOT NULL,
                target_summary  TEXT NOT NULL,
                safety_snapshot TEXT,
                success         INTEGER NOT NULL,
                error_code      TEXT,
                error_message   TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_audit_timestamp ON audit_log(timestamp);",
        )?;

        let existing = self.audit_table_columns()?;
        let additions = [
            ("channel", "TEXT NOT NULL DEFAULT ''"),
            ("client_name", "TEXT"),
            ("target_summary", "TEXT NOT NULL DEFAULT ''"),
            ("safety_snapshot", "TEXT"),
            ("success", "INTEGER NOT NULL DEFAULT 1"),
            ("error_code", "TEXT"),
            ("error_message", "TEXT"),
        ];
        for (col, def) in additions {
            if !existing.contains(col) {
                self.conn
                    .execute(&format!("ALTER TABLE audit_log ADD COLUMN {col} {def}"), [])?;
            }
        }

        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_audit_action ON audit_log(action);
             CREATE INDEX IF NOT EXISTS idx_audit_client_name ON audit_log(client_name);
             CREATE TRIGGER IF NOT EXISTS trg_audit_log_no_update
             BEFORE UPDATE ON audit_log
             BEGIN
                 SELECT RAISE(ABORT, 'audit_log is append-only');
             END;
             CREATE TRIGGER IF NOT EXISTS trg_audit_log_no_delete
             BEFORE DELETE ON audit_log
             BEGIN
                 SELECT RAISE(ABORT, 'audit_log is append-only');
             END;",
        )?;

        Ok(())
    }

    fn audit_table_columns(&self) -> Result<HashSet<String>, DbError> {
        let mut stmt = self.conn.prepare("PRAGMA table_info(audit_log)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        let mut cols = HashSet::new();
        for row in rows {
            cols.insert(row?);
        }
        Ok(cols)
    }

    /// Append one immutable audit record to `audit_log`.
    pub fn append_audit_entry(&self, entry: &NewAuditEntry) -> Result<AuditEntry, DbError> {
        self.ensure_audit_schema()?;
        let cols = self.audit_table_columns()?;
        let timestamp = chrono::Utc::now().to_rfc3339();
        let success_int = i32::from(entry.success);

        if cols.contains("actor") && cols.contains("outcome") {
            let actor = entry
                .client_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(entry.channel.as_str());
            let outcome = if entry.success { "ok" } else { "error" };
            self.conn.execute(
                "INSERT INTO audit_log (
                    timestamp, actor, action, target, outcome, detail_json,
                    channel, client_name, target_summary, safety_snapshot,
                    success, error_code, error_message
                ) VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    timestamp,
                    actor,
                    entry.action,
                    entry.target_summary,
                    outcome,
                    entry.channel,
                    entry.client_name,
                    entry.target_summary,
                    entry.safety_snapshot,
                    success_int,
                    entry.error_code,
                    entry.error_message,
                ],
            )?;
        } else {
            self.conn.execute(
                "INSERT INTO audit_log (
                    timestamp, channel, client_name, action, target_summary,
                    safety_snapshot, success, error_code, error_message
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    timestamp,
                    entry.channel,
                    entry.client_name,
                    entry.action,
                    entry.target_summary,
                    entry.safety_snapshot,
                    success_int,
                    entry.error_code,
                    entry.error_message,
                ],
            )?;
        }

        let id = self.conn.last_insert_rowid();
        Ok(AuditEntry {
            id,
            timestamp,
            channel: entry.channel.clone(),
            client_name: entry.client_name.clone(),
            action: entry.action.clone(),
            target_summary: entry.target_summary.clone(),
            safety_snapshot: entry.safety_snapshot.clone(),
            success: entry.success,
            error_code: entry.error_code.clone(),
            error_message: entry.error_message.clone(),
        })
    }

    /// Query paginated audit log entries in reverse chronological order (`id DESC`).
    ///
    /// Returns `(entries, total_matching_count)`.
    pub fn list_audit_log(
        &self,
        filter: &AuditFilter,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<AuditEntry>, usize), DbError> {
        self.ensure_audit_schema()?;

        let mut clauses: Vec<&'static str> = Vec::new();
        let mut values: Vec<SqlValue> = Vec::new();

        if let Some(ref action) = filter.action {
            let trimmed = action.trim();
            if !trimmed.is_empty() {
                clauses.push("LOWER(action) = LOWER(?)");
                values.push(SqlValue::Text(trimmed.to_owned()));
            }
        }
        if let Some(ref client) = filter.client_name {
            let trimmed = client.trim();
            if !trimmed.is_empty() {
                clauses.push("LOWER(COALESCE(client_name, '')) = LOWER(?)");
                values.push(SqlValue::Text(trimmed.to_owned()));
            }
        }
        if let Some(ref channel) = filter.channel {
            let trimmed = channel.trim();
            if !trimmed.is_empty() {
                clauses.push("LOWER(channel) = LOWER(?)");
                values.push(SqlValue::Text(trimmed.to_owned()));
            }
        }
        if let Some(success) = filter.success {
            clauses.push("success = ?");
            values.push(SqlValue::Integer(i64::from(i32::from(success))));
        }

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };

        let count_sql = format!("SELECT COUNT(*) FROM audit_log {where_sql}");
        let total: i64 =
            self.conn
                .query_row(&count_sql, params_from_iter(values.iter()), |row| {
                    row.get(0)
                })?;

        let mut query_values = values;
        query_values.push(SqlValue::Integer(limit as i64));
        query_values.push(SqlValue::Integer(offset as i64));

        let query_sql = format!(
            "SELECT id, timestamp, channel, client_name, action, target_summary,
                    safety_snapshot, success, error_code, error_message
             FROM audit_log
             {where_sql}
             ORDER BY id DESC
             LIMIT ? OFFSET ?"
        );

        let mut stmt = self.conn.prepare(&query_sql)?;
        let rows = stmt.query_map(params_from_iter(query_values.iter()), |row| {
            let success_i: i64 = row.get(7)?;
            Ok(AuditEntry {
                id: row.get(0)?,
                timestamp: row.get(1)?,
                channel: row.get(2)?,
                client_name: row.get(3)?,
                action: row.get(4)?,
                target_summary: row.get(5)?,
                safety_snapshot: row.get(6)?,
                success: success_i != 0,
                error_code: row.get(8)?,
                error_message: row.get(9)?,
            })
        })?;

        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }

        Ok((items, total.max(0) as usize))
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::{AuditFilter, NewAuditEntry};
    use crate::db::StateDb;

    #[test]
    fn audit_log_migrates_idempotently_appends_and_filters_with_pagination() {
        let tmp = TempDir::new().unwrap();
        let db = StateDb::open(&tmp.path().join("state.db")).unwrap();

        // Calling ensure_audit_schema twice must succeed cleanly.
        db.ensure_audit_schema().unwrap();
        db.ensure_audit_schema().unwrap();

        let first = db
            .append_audit_entry(&NewAuditEntry {
                channel: "cli".into(),
                client_name: Some("cli:local".into()),
                action: "activate_fonts".into(),
                target_summary: "Alpha Sans".into(),
                safety_snapshot: None,
                success: true,
                error_code: None,
                error_message: None,
            })
            .unwrap();
        let second = db
            .append_audit_entry(&NewAuditEntry {
                channel: "stdio_mcp".into(),
                client_name: Some("mcp:claude".into()),
                action: "deactivate_fonts".into(),
                target_summary: "5 targets".into(),
                safety_snapshot: Some("safety-2026-01-01".into()),
                success: true,
                error_code: None,
                error_message: None,
            })
            .unwrap();
        let third = db
            .append_audit_entry(&NewAuditEntry {
                channel: "http_api".into(),
                client_name: Some("http:agent".into()),
                action: "empty_trash".into(),
                target_summary: "trash".into(),
                safety_snapshot: None,
                success: false,
                error_code: Some("permission_denied".into()),
                error_message: Some("L2 actions are disabled".into()),
            })
            .unwrap();

        assert!(first.id < second.id && second.id < third.id);

        // Reverse chronological order + pagination.
        let (page1, total) = db.list_audit_log(&AuditFilter::default(), 2, 0).unwrap();
        assert_eq!(total, 3);
        assert_eq!(page1.len(), 2);
        assert_eq!(page1[0].id, third.id);
        assert!(!page1[0].success);
        assert_eq!(page1[0].error_code.as_deref(), Some("permission_denied"));
        assert_eq!(page1[1].id, second.id);
        assert_eq!(
            page1[1].safety_snapshot.as_deref(),
            Some("safety-2026-01-01")
        );

        let (page2, total2) = db.list_audit_log(&AuditFilter::default(), 2, 2).unwrap();
        assert_eq!(total2, 3);
        assert_eq!(page2.len(), 1);
        assert_eq!(page2[0].id, first.id);

        // Filter by action and client_name.
        let (by_action, t_act) = db
            .list_audit_log(
                &AuditFilter {
                    action: Some("deactivate_fonts".into()),
                    ..Default::default()
                },
                50,
                0,
            )
            .unwrap();
        assert_eq!(t_act, 1);
        assert_eq!(by_action[0].id, second.id);

        let (by_client, t_cli) = db
            .list_audit_log(
                &AuditFilter {
                    client_name: Some("mcp:claude".into()),
                    ..Default::default()
                },
                50,
                0,
            )
            .unwrap();
        assert_eq!(t_cli, 1);
        assert_eq!(by_client[0].id, second.id);

        // Append-only triggers enforce immutability at the SQLite layer.
        assert!(
            db.conn
                .execute("UPDATE audit_log SET action = 'tampered'", [])
                .is_err()
        );
        assert!(db.conn.execute("DELETE FROM audit_log", []).is_err());
    }
}
