use anyhow::{Context, Result};
use atock_core::model::{PauseState, Task, TaskState};
use atock_core::watchdog::{DurationStats, WatchdogState};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::sync::Mutex;

pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed opening sqlite db at {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS tasks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                state TEXT NOT NULL,
                category TEXT NOT NULL,
                cwd TEXT NOT NULL,
                git_root TEXT,
                signature TEXT NOT NULL,
                boot_id TEXT NOT NULL,
                enqueued_at TEXT NOT NULL,
                ended_at TEXT,
                duration_secs INTEGER,
                json TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_tasks_state ON tasks(state);
            CREATE INDEX IF NOT EXISTS idx_tasks_hist ON tasks(state, category, signature, ended_at);

            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            "#,
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn next_task_id(&self) -> Result<u64> {
        let conn = self.conn.lock().unwrap();
        let max_id: Option<i64> = conn
            .query_row("SELECT MAX(id) FROM tasks", [], |r| r.get(0))
            .optional()?
            .flatten();
        Ok((max_id.unwrap_or(0) + 1) as u64)
    }

    pub fn upsert_task(&self, task: &Task) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let json = serde_json::to_string(task)?;
        let state = serde_json::to_string(&task.state)?
            .trim_matches('"')
            .to_string();
        let duration_secs: Option<i64> = match (task.started_at, task.ended_at) {
            (Some(s), Some(e)) => Some((e - s).num_seconds().max(0)),
            _ => None,
        };
        conn.execute(
            r#"
            INSERT INTO tasks (id, state, category, cwd, git_root, signature, boot_id, enqueued_at, ended_at, duration_secs, json)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
            ON CONFLICT(id) DO UPDATE SET
                state = excluded.state,
                category = excluded.category,
                ended_at = excluded.ended_at,
                duration_secs = excluded.duration_secs,
                json = excluded.json
            "#,
            params![
                task.id as i64,
                state,
                task.category,
                task.cwd,
                task.git_root,
                task.signature,
                task.boot_id,
                task.enqueued_at.to_rfc3339(),
                task.ended_at.map(|t| t.to_rfc3339()),
                duration_secs,
                json,
            ],
        )?;
        Ok(())
    }

    pub fn load_active_tasks(&self) -> Result<Vec<Task>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT json FROM tasks WHERE state IN ('queued', 'running') ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(t) = serde_json::from_str::<Task>(&r?) {
                out.push(t);
            }
        }
        Ok(out)
    }

    pub fn load_recent_terminal(&self, limit: usize) -> Result<Vec<Task>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT json FROM tasks WHERE state NOT IN ('queued', 'running') ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(t) = serde_json::from_str::<Task>(&r?) {
                out.push(t);
            }
        }
        Ok(out)
    }

    pub fn get_task(&self, id: u64) -> Result<Option<Task>> {
        let conn = self.conn.lock().unwrap();
        let json: Option<String> = conn
            .query_row("SELECT json FROM tasks WHERE id = ?1", params![id as i64], |r| {
                r.get(0)
            })
            .optional()?;
        match json {
            Some(j) => Ok(Some(serde_json::from_str(&j)?)),
            None => Ok(None),
        }
    }

    pub fn load_recent_terminal_states(&self, limit: usize) -> Result<Vec<(u64, TaskState)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, state FROM tasks WHERE state NOT IN ('queued', 'running') ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            let id: i64 = row.get(0)?;
            let state: String = row.get(1)?;
            Ok((id as u64, state))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (id, s) = r?;
            if let Ok(st) = serde_json::from_str::<TaskState>(&format!("\"{s}\"")) {
                out.push((id, st));
            }
        }
        Ok(out)
    }

    /// Estimate duration (seconds) from historical completed runs (p75 of last 20 matching runs).
    pub fn learn_eta_secs(
        &self,
        category: &str,
        signature: &str,
        project_key: &str,
    ) -> Option<u64> {
        let conn = self.conn.lock().unwrap();

        // First try exact (project, signature, category)
        let mut durations = query_durations(
            &conn,
            "SELECT duration_secs FROM tasks
             WHERE state = 'completed' AND duration_secs IS NOT NULL AND duration_secs > 0
               AND category = ?1 AND signature = ?2 AND (git_root = ?3 OR cwd = ?3)
             ORDER BY id DESC LIMIT 20",
            params![category, signature, project_key],
        );

        // Fallback to (signature, category) across projects
        if durations.is_empty() {
            durations = query_durations(
                &conn,
                "SELECT duration_secs FROM tasks
                 WHERE state = 'completed' AND duration_secs IS NOT NULL AND duration_secs > 0
                   AND category = ?1 AND signature = ?2
                 ORDER BY id DESC LIMIT 20",
                params![category, signature],
            );
        }

        if durations.is_empty() {
            return None;
        }
        durations.sort_unstable();
        let idx = ((durations.len() - 1) * 3) / 4; // p75
        Some(durations[idx].max(1))
    }

    /// Compute historical duration statistics (mean, stddev, max, 2σ/3σ thresholds) from completed runs.
    pub fn duration_stats(
        &self,
        category: &str,
        signature: &str,
        project_key: &str,
    ) -> Option<DurationStats> {
        let conn = self.conn.lock().unwrap();

        let mut durations = query_durations(
            &conn,
            "SELECT duration_secs FROM tasks
             WHERE state = 'completed' AND duration_secs IS NOT NULL AND duration_secs > 0
               AND category = ?1 AND signature = ?2 AND (git_root = ?3 OR cwd = ?3)
             ORDER BY id DESC LIMIT 50",
            params![category, signature, project_key],
        );

        if durations.len() < 3 {
            let broader = query_durations(
                &conn,
                "SELECT duration_secs FROM tasks
                 WHERE state = 'completed' AND duration_secs IS NOT NULL AND duration_secs > 0
                   AND category = ?1 AND signature = ?2
                 ORDER BY id DESC LIMIT 50",
                params![category, signature],
            );
            if broader.len() > durations.len() {
                durations = broader;
            }
        }

        DurationStats::from_samples(&durations)
    }

    pub fn get_watchdog_state(&self) -> WatchdogState {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'watchdog_state'",
                [],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        raw.and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn set_watchdog_state(&self, state: &WatchdogState) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let val = serde_json::to_string(state)?;
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('watchdog_state', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![val],
        )?;
        Ok(())
    }

    pub fn get_pause(&self) -> PauseState {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE key = 'pause'", [], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        raw.and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(PauseState {
                paused: false,
                drain_cutoff_id: None,
                reason: None,
                since: None,
            })
    }

    pub fn set_pause(&self, pause: &PauseState) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let val = serde_json::to_string(pause)?;
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('pause', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![val],
        )?;
        Ok(())
    }

    pub fn get_last_ended(&self) -> Option<DateTime<Utc>> {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'last_task_ended_at'",
                [],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        raw.and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
            .map(|d| d.with_timezone(&Utc))
    }

    pub fn set_last_ended(&self, ts: DateTime<Utc>) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('last_task_ended_at', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![ts.to_rfc3339()],
        )?;
        Ok(())
    }
}

fn query_durations(conn: &Connection, sql: &str, p: impl rusqlite::Params) -> Vec<u64> {
    let Ok(mut stmt) = conn.prepare(sql) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map(p, |r| r.get::<_, i64>(0)) else {
        return Vec::new();
    };
    rows.filter_map(|r| r.ok().map(|v| v.max(1) as u64)).collect()
}
