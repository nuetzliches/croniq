//! SQLite store implementation with WAL mode.

use crate::migrations;
use crate::models::*;
use crate::note_threads;
use crate::retention_sql::DELETABLE_EXECUTION;
use crate::traits::*;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, params, params_from_iter};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use uuid::Uuid;

/// SQLite-backed store.
pub struct SqliteStore {
    conn: Mutex<Connection>,
}

impl SqliteStore {
    /// Open or create a SQLite database at the given path.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open(path).map_err(|e| StoreError::Database(e.to_string()))?;
        Self::init(conn)
    }

    /// Create an in-memory SQLite database (useful for testing).
    pub fn in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory().map_err(|e| StoreError::Database(e.to_string()))?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, StoreError> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;",
        )
        .map_err(|e| StoreError::Database(e.to_string()))?;
        migrations::migrate(&conn).map_err(|e| StoreError::Database(e.to_string()))?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// The connection, also after a panic while it was held (review
    /// 2026-10-24, S-5). Poisoning protects no in-memory invariant here: the
    /// state lives in the database, a write that runs in a transaction rolls
    /// back when its guard drops during the unwind, and a restart would not
    /// repair anything else either. Propagating the poison only turned one
    /// bad call into a dead store for the rest of the process.
    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }
}

// ─── Helpers ───

fn dt_to_sql(dt: &DateTime<Utc>) -> String {
    dt.to_rfc3339()
}

fn opt_dt_to_sql(dt: &Option<DateTime<Utc>>) -> Option<String> {
    dt.map(|d| d.to_rfc3339())
}

// Row parsing fails with an error, never a panic (review 2026-10-24, S-5).
// Every mapper runs with the connection mutex held: an `expect` on a timestamp
// in `datetime('now')` form (`2026-01-01 00:00:00`) or on a hand-edited UUID
// used to poison the mutex, and every later store call — scheduler, watchdog,
// every API route — panicked on it until the process restarted.

/// A value in column `idx` that does not parse as `what`.
fn bad_column(idx: usize, what: &str, value: &str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        idx,
        rusqlite::types::Type::Text,
        format!("invalid {what} in DB: {value:?}").into(),
    )
}

fn parse_dt(idx: usize, s: &str) -> rusqlite::Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| bad_column(idx, "datetime", s))
}

fn parse_opt_dt(idx: usize, s: Option<String>) -> rusqlite::Result<Option<DateTime<Utc>>> {
    s.map(|v| parse_dt(idx, &v)).transpose()
}

fn parse_uuid(idx: usize, s: &str) -> rusqlite::Result<Uuid> {
    Uuid::parse_str(s).map_err(|_| bad_column(idx, "UUID", s))
}

/// The RFC 3339 timestamp in column `idx`.
fn dt_col(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<DateTime<Utc>> {
    parse_dt(idx, &row.get::<_, String>(idx)?)
}

/// The nullable RFC 3339 timestamp in column `idx`.
fn opt_dt_col(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Option<DateTime<Utc>>> {
    parse_opt_dt(idx, row.get(idx)?)
}

/// The UUID in column `idx`.
fn uuid_col(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Uuid> {
    parse_uuid(idx, &row.get::<_, String>(idx)?)
}

fn map_err(e: rusqlite::Error) -> StoreError {
    StoreError::Database(e.to_string())
}

// ─── JobStore ───

impl JobStore for SqliteStore {
    fn get_job_state(&self, job_key: &str) -> Result<Option<JobState>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT job_key, next_fire_at, last_fired_at, fire_count, status, updated_at FROM job_states WHERE job_key = ?1")
            .map_err(map_err)?;

        let result = stmt
            .query_row(params![job_key], |row| {
                Ok(JobState {
                    job_key: row.get(0)?,
                    next_fire_at: opt_dt_col(row, 1)?,
                    last_fired_at: opt_dt_col(row, 2)?,
                    fire_count: row.get::<_, i64>(3)? as u64,
                    status: parse_job_status(&row.get::<_, String>(4)?),
                    updated_at: dt_col(row, 5)?,
                })
            })
            .optional()
            .map_err(map_err)?;

        Ok(result)
    }

    fn upsert_job_state(&self, state: &JobState) -> Result<(), StoreError> {
        let conn = self.lock();
        upsert_job_state_with(&conn, state)
    }

    fn list_job_states(&self) -> Result<Vec<JobState>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT job_key, next_fire_at, last_fired_at, fire_count, status, updated_at FROM job_states ORDER BY job_key")
            .map_err(map_err)?;

        let rows = stmt
            .query_map([], |row| {
                Ok(JobState {
                    job_key: row.get(0)?,
                    next_fire_at: opt_dt_col(row, 1)?,
                    last_fired_at: opt_dt_col(row, 2)?,
                    fire_count: row.get::<_, i64>(3)? as u64,
                    status: parse_job_status(&row.get::<_, String>(4)?),
                    updated_at: dt_col(row, 5)?,
                })
            })
            .map_err(map_err)?;

        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn list_register_fires(&self) -> Result<Vec<JobRegisterFire>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT job_key, config_hash, fired_at FROM job_register_fires ORDER BY job_key",
            )
            .map_err(map_err)?;

        let rows = stmt
            .query_map([], |row| {
                Ok(JobRegisterFire {
                    job_key: row.get(0)?,
                    config_hash: row.get(1)?,
                    fired_at: dt_col(row, 2)?,
                })
            })
            .map_err(map_err)?;

        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn upsert_register_fire(&self, record: &JobRegisterFire) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO job_register_fires (job_key, config_hash, fired_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(job_key) DO UPDATE SET
               config_hash = excluded.config_hash,
               fired_at = excluded.fired_at",
            params![
                record.job_key,
                record.config_hash,
                dt_to_sql(&record.fired_at)
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn delete_register_fire(&self, job_key: &str) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM job_register_fires WHERE job_key = ?1",
            params![job_key],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn delete_job_state(&self, job_key: &str) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM job_states WHERE job_key = ?1",
            params![job_key],
        )
        .map_err(map_err)?;
        Ok(())
    }
}

// ─── ExecutionStore ───

impl ExecutionStore for SqliteStore {
    fn create_execution(&self, exec: &Execution) -> Result<(), StoreError> {
        let conn = self.lock();
        insert_execution_with(&conn, exec)
    }

    fn create_execution_and_advance_job_state(
        &self,
        exec: &Execution,
        job_state: &JobState,
    ) -> Result<(), StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(map_err)?;
        insert_execution_with(&tx, exec)?;
        upsert_job_state_with(&tx, job_state)?;
        tx.commit().map_err(map_err)?;
        Ok(())
    }

    fn get_execution(&self, id: Uuid) -> Result<Option<Execution>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT id, job_key, fire_at, attempt, state, runner_id, claimed_at, started_at, completed_at, duration_ms, error, dead_reason, metadata, created_at, idempotency_key, scheduled_for FROM executions WHERE id = ?1")
            .map_err(map_err)?;

        stmt.query_row(params![id.to_string()], row_to_execution)
            .optional()
            .map_err(map_err)
    }

    fn claim_execution(
        &self,
        id: Uuid,
        runner_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Execution, StoreError> {
        let conn = self.lock();
        let affected = conn
            .execute(
                "UPDATE executions SET state = 'claimed', runner_id = ?1, claimed_at = ?2, started_at = ?2 WHERE id = ?3 AND state = 'queued'",
                params![runner_id, dt_to_sql(&now), id.to_string()],
            )
            .map_err(map_err)?;

        if affected == 0 {
            return Err(StoreError::Conflict(format!(
                "execution {id} is not in queued state"
            )));
        }

        drop(conn);
        self.get_execution(id)?
            .ok_or_else(|| StoreError::NotFound(format!("execution {id}")))
    }

    #[allow(clippy::too_many_arguments)]
    fn complete_execution(
        &self,
        id: Uuid,
        runner_id: Option<&str>,
        state: ExecutionState,
        duration_ms: Option<i64>,
        error: Option<&str>,
        dead_reason: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let conn = self.lock();
        let affected = conn
            .execute(
                "UPDATE executions SET state = ?1, completed_at = ?2, duration_ms = ?3, error = ?4, dead_reason = ?5 WHERE id = ?6 AND state = 'claimed' AND (?7 IS NULL OR runner_id = ?7)",
                params![
                    state_to_str(state),
                    dt_to_sql(&now),
                    duration_ms,
                    error,
                    dead_reason,
                    id.to_string(),
                    runner_id,
                ],
            )
            .map_err(map_err)?;
        Ok(affected > 0)
    }

    fn find_queued_executions(&self, limit: u32) -> Result<Vec<Execution>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT id, job_key, fire_at, attempt, state, runner_id, claimed_at, started_at, completed_at, duration_ms, error, dead_reason, metadata, created_at, idempotency_key, scheduled_for FROM executions WHERE state = 'queued' ORDER BY fire_at ASC LIMIT ?1")
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![limit], row_to_execution)
            .map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn list_executions(&self, filter: &ExecutionFilter) -> Result<Vec<Execution>, StoreError> {
        let conn = self.lock();
        let mut sql = String::from(
            "SELECT id, job_key, fire_at, attempt, state, runner_id, claimed_at, started_at, completed_at, duration_ms, error, dead_reason, metadata, created_at, idempotency_key, scheduled_for FROM executions WHERE 1=1",
        );
        let mut param_values: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();

        if let Some(ref jk) = filter.job_key {
            param_values.push(Box::new(jk.clone()));
            sql.push_str(&format!(" AND job_key = ?{}", param_values.len()));
        }
        if let Some(ref needle) = filter.job_key_contains {
            // SQLite's LIKE is case-insensitive for ASCII, which is the whole
            // of a job key. The leading wildcard rules out an index either
            // way, so nothing is lost by scanning (issue #753).
            param_values.push(Box::new(like_contains(needle)));
            sql.push_str(&format!(
                " AND job_key LIKE ?{} ESCAPE '\\'",
                param_values.len()
            ));
        }
        if let Some(ref keys) = filter.job_keys {
            if keys.is_empty() {
                // No favorites means no rows, not every row.
                sql.push_str(" AND 1=0");
            } else {
                let mut marks = Vec::with_capacity(keys.len());
                for key in keys {
                    param_values.push(Box::new(key.clone()));
                    marks.push(format!("?{}", param_values.len()));
                }
                sql.push_str(&format!(" AND job_key IN ({})", marks.join(", ")));
            }
        }
        if !filter.states.is_empty() {
            let mut marks = Vec::with_capacity(filter.states.len());
            for state in &filter.states {
                param_values.push(Box::new(state_to_str(*state).to_string()));
                marks.push(format!("?{}", param_values.len()));
            }
            sql.push_str(&format!(" AND state IN ({})", marks.join(", ")));
        }
        if let Some(ref rid) = filter.runner_id {
            param_values.push(Box::new(rid.clone()));
            sql.push_str(&format!(" AND runner_id = ?{}", param_values.len()));
        }
        if let Some(since) = filter.since {
            param_values.push(Box::new(dt_to_sql(&since)));
            sql.push_str(&format!(" AND created_at >= ?{}", param_values.len()));
        }
        if let Some(until) = filter.until {
            match filter.until_id {
                // Keyset cursor: strictly older than the row the caller last
                // saw, ties broken by id in the same direction as the sort.
                // Without this a tie group bigger than `limit` pins the cursor
                // in place forever (issue #654).
                Some(until_id) => {
                    param_values.push(Box::new(dt_to_sql(&until)));
                    let ts = param_values.len();
                    param_values.push(Box::new(dt_to_sql(&until)));
                    let ts2 = param_values.len();
                    param_values.push(Box::new(until_id.to_string()));
                    let id = param_values.len();
                    sql.push_str(&format!(
                        " AND (created_at < ?{ts} OR (created_at = ?{ts2} AND id < ?{id}))"
                    ));
                }
                // No cursor: `until` is a time window bound, inclusive as it
                // has been since #636.
                None => {
                    param_values.push(Box::new(dt_to_sql(&until)));
                    sql.push_str(&format!(" AND created_at <= ?{}", param_values.len()));
                }
            }
        }

        // `id` is the tiebreaker, not decoration: without it the order inside a
        // tie group is whatever SQLite feels like, so two calls can disagree
        // about which row is oldest and a cursor built from one is meaningless
        // to the other.
        sql.push_str(" ORDER BY created_at DESC, id DESC");

        let limit = filter.limit.unwrap_or(100).min(MAX_EXECUTIONS_LIMIT);
        param_values.push(Box::new(limit));
        sql.push_str(&format!(" LIMIT ?{}", param_values.len()));

        let mut stmt = conn.prepare(&sql).map_err(map_err)?;
        let params_ref: Vec<&dyn rusqlite::types::ToSql> =
            param_values.iter().map(|p| p.as_ref()).collect();

        let rows = stmt
            .query_map(params_ref.as_slice(), row_to_execution)
            .map_err(map_err)?;

        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn list_claimed_older_than(
        &self,
        cutoff: DateTime<Utc>,
        limit: u32,
    ) -> Result<Vec<Execution>, StoreError> {
        let conn = self.lock();
        // claimed_at is RFC 3339 text, which compares lexicographically in
        // chronological order (same trick as the since/until filters in
        // list_executions). NULL claimed_at sorts first in ASC, matching the
        // trait contract.
        let mut stmt = conn
            .prepare(
                "SELECT id, job_key, fire_at, attempt, state, runner_id, claimed_at, started_at, completed_at, duration_ms, error, dead_reason, metadata, created_at, idempotency_key, scheduled_for
                 FROM executions
                 WHERE state = 'claimed' AND (claimed_at IS NULL OR claimed_at <= ?1)
                 ORDER BY claimed_at ASC
                 LIMIT ?2",
            )
            .map_err(map_err)?;

        let rows = stmt
            .query_map(params![dt_to_sql(&cutoff), limit], row_to_execution)
            .map_err(map_err)?;

        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn find_execution_by_idempotency_key(
        &self,
        job_key: &str,
        idempotency_key: &str,
        window_start: DateTime<Utc>,
    ) -> Result<Option<Execution>, StoreError> {
        let conn = self.lock();
        // created_at is stored as RFC 3339 text, which compares
        // lexicographically in chronological order (same trick as the
        // since/until filters in list_executions).
        let mut stmt = conn
            .prepare(
                "SELECT id, job_key, fire_at, attempt, state, runner_id, claimed_at, started_at, completed_at, duration_ms, error, dead_reason, metadata, created_at, idempotency_key, scheduled_for
                 FROM executions
                 WHERE job_key = ?1 AND idempotency_key = ?2
                   AND (state IN ('queued', 'claimed') OR created_at >= ?3)
                 ORDER BY created_at DESC
                 LIMIT 1",
            )
            .map_err(map_err)?;

        stmt.query_row(
            params![job_key, idempotency_key, dt_to_sql(&window_start)],
            row_to_execution,
        )
        .optional()
        .map_err(map_err)
    }

    fn requeue_abandoned(
        &self,
        runner_id: &str,
        _now: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT id FROM executions WHERE runner_id = ?1 AND state = 'claimed'")
            .map_err(map_err)?;

        let ids: Vec<Uuid> = stmt
            .query_map(params![runner_id], |row| uuid_col(row, 0))
            .map_err(map_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_err)?;

        if !ids.is_empty() {
            conn.execute(
                "UPDATE executions SET state = 'queued', runner_id = NULL, claimed_at = NULL, started_at = NULL WHERE runner_id = ?1 AND state = 'claimed'",
                params![runner_id],
            )
            .map_err(map_err)?;
        }

        Ok(ids)
    }

    fn requeue_if_claimed(&self, id: Uuid, _now: DateTime<Utc>) -> Result<bool, StoreError> {
        let conn = self.lock();
        let affected = conn
            .execute(
                "UPDATE executions SET state = 'queued', runner_id = NULL, claimed_at = NULL, started_at = NULL WHERE id = ?1 AND state = 'claimed'",
                params![id.to_string()],
            )
            .map_err(map_err)?;
        Ok(affected > 0)
    }

    fn cancel_execution(&self, id: Uuid, now: DateTime<Utc>) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE executions SET state = 'cancelled', completed_at = ?1 WHERE id = ?2 AND state IN ('queued', 'claimed')",
            params![dt_to_sql(&now), id.to_string()],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn count_by_state(&self) -> Result<HashMap<ExecutionState, u64>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT state, COUNT(*) FROM executions GROUP BY state")
            .map_err(map_err)?;

        let rows = stmt
            .query_map([], |row| {
                let state_str: String = row.get(0)?;
                let count: i64 = row.get(1)?;
                Ok((parse_execution_state(&state_str), count as u64))
            })
            .map_err(map_err)?;

        let mut map = HashMap::new();
        for row in rows {
            let (state, count) = row.map_err(map_err)?;
            map.insert(state, count);
        }
        Ok(map)
    }

    fn count_executions_in_states(
        &self,
        job_key: &str,
        states: &[ExecutionState],
    ) -> Result<u64, StoreError> {
        if states.is_empty() {
            return Ok(0);
        }
        let conn = self.lock();
        let placeholders: Vec<String> = (0..states.len()).map(|i| format!("?{}", i + 2)).collect();
        let sql = format!(
            "SELECT COUNT(*) FROM executions WHERE job_key = ?1 AND state IN ({}){}",
            placeholders.join(", "),
            inflight_index_term(states)
        );
        let mut stmt = conn.prepare(&sql).map_err(map_err)?;

        let mut param_values: Vec<Box<dyn rusqlite::types::ToSql>> =
            vec![Box::new(job_key.to_string())];
        for state in states {
            param_values.push(Box::new(state_to_str(*state).to_string()));
        }
        let params_ref: Vec<&dyn rusqlite::types::ToSql> =
            param_values.iter().map(|p| p.as_ref()).collect();

        let count: i64 = stmt
            .query_row(params_ref.as_slice(), |row| row.get(0))
            .map_err(map_err)?;
        Ok(count as u64)
    }

    fn count_executions_in_group_in_states(
        &self,
        group: &str,
        states: &[ExecutionState],
    ) -> Result<u64, StoreError> {
        if states.is_empty() {
            return Ok(0);
        }
        let conn = self.lock();
        let placeholders: Vec<String> = (0..states.len()).map(|i| format!("?{}", i + 2)).collect();
        let sql = format!(
            "SELECT COUNT(*) FROM executions WHERE concurrency_group = ?1 AND state IN ({})",
            placeholders.join(", ")
        );
        let mut stmt = conn.prepare(&sql).map_err(map_err)?;

        let mut param_values: Vec<Box<dyn rusqlite::types::ToSql>> =
            vec![Box::new(group.to_string())];
        for state in states {
            param_values.push(Box::new(state_to_str(*state).to_string()));
        }
        let params_ref: Vec<&dyn rusqlite::types::ToSql> =
            param_values.iter().map(|p| p.as_ref()).collect();

        let count: i64 = stmt
            .query_row(params_ref.as_slice(), |row| row.get(0))
            .map_err(map_err)?;
        Ok(count as u64)
    }

    fn job_execution_metrics(&self) -> Result<Vec<JobExecutionMetrics>, StoreError> {
        let conn = self.lock();

        // Cumulative duration-bucket columns are generated from the shared
        // boundary list so the SQL and the Prometheus renderer can't drift.
        let bucket_cols: String = JOB_DURATION_BUCKETS_SECONDS
            .iter()
            .map(|secs| {
                let ms = (secs * 1000.0).round() as i64;
                format!(
                    ", SUM(CASE WHEN duration_ms IS NOT NULL AND duration_ms <= {ms} THEN 1 ELSE 0 END)"
                )
            })
            .collect();

        let sql = format!(
            "SELECT job_key, \
             SUM(CASE WHEN state = 'completed' THEN 1 ELSE 0 END), \
             SUM(CASE WHEN state = 'failed' THEN 1 ELSE 0 END), \
             SUM(CASE WHEN state = 'dead' THEN 1 ELSE 0 END), \
             SUM(CASE WHEN state = 'cancelled' THEN 1 ELSE 0 END), \
             SUM(CASE WHEN duration_ms IS NOT NULL THEN 1 ELSE 0 END), \
             COALESCE(SUM(duration_ms), 0), \
             MAX(completed_at){bucket_cols} \
             FROM executions GROUP BY job_key"
        );

        let n_buckets = JOB_DURATION_BUCKETS_SECONDS.len();
        let mut stmt = conn.prepare(&sql).map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                let mut duration_buckets = Vec::with_capacity(n_buckets);
                for i in 0..n_buckets {
                    // Bucket columns follow the eight fixed leading columns.
                    duration_buckets.push(row.get::<_, i64>(8 + i)? as u64);
                }
                Ok(JobExecutionMetrics {
                    job_key: row.get(0)?,
                    completed: row.get::<_, i64>(1)? as u64,
                    failed: row.get::<_, i64>(2)? as u64,
                    dead: row.get::<_, i64>(3)? as u64,
                    cancelled: row.get::<_, i64>(4)? as u64,
                    duration_count: row.get::<_, i64>(5)? as u64,
                    duration_sum_ms: row.get::<_, i64>(6)?,
                    last_run_at: opt_dt_col(row, 7)?,
                    duration_buckets,
                })
            })
            .map_err(map_err)?;

        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn job_runtime_since(&self, since: DateTime<Utc>) -> Result<Vec<JobRuntime>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            // The lower median wait: row `(n + 1) / 2` of each job's waits in
            // ascending order — what Postgres' `percentile_disc(0.5)` picks.
            // The duration medians use the same row, ranked per job and
            // outcome; cancelled runs have no outcome and no median.
            .prepare(
                "WITH runs AS ( \
                   SELECT job_key, state, duration_ms, \
                     CASE WHEN state = 'completed' THEN 'ok' \
                          WHEN state IN ('failed', 'dead') THEN 'failed' END AS outcome, \
                     MAX(0, CAST(ROUND( \
                       (julianday(claimed_at) - julianday(fire_at)) * 86400000) AS INTEGER)) AS wait_ms \
                   FROM executions \
                   WHERE completed_at IS NOT NULL AND completed_at >= ?1 \
                     AND duration_ms IS NOT NULL \
                 ), ranked AS ( \
                   SELECT job_key, wait_ms, \
                     ROW_NUMBER() OVER (PARTITION BY job_key ORDER BY wait_ms) AS rn, \
                     COUNT(*) OVER (PARTITION BY job_key) AS n \
                   FROM runs WHERE wait_ms IS NOT NULL \
                 ), medians AS ( \
                   SELECT job_key, wait_ms AS median \
                   FROM ranked WHERE rn = (n + 1) / 2 \
                 ), ranked_dur AS ( \
                   SELECT job_key, outcome, duration_ms, \
                     ROW_NUMBER() OVER (PARTITION BY job_key, outcome ORDER BY duration_ms) AS rn, \
                     COUNT(*) OVER (PARTITION BY job_key, outcome) AS n \
                   FROM runs WHERE outcome IS NOT NULL \
                 ), dur_medians AS ( \
                   SELECT job_key, \
                     MAX(CASE WHEN outcome = 'ok' THEN duration_ms END) AS ok_median, \
                     MAX(CASE WHEN outcome = 'failed' THEN duration_ms END) AS failed_median \
                   FROM ranked_dur WHERE rn = (n + 1) / 2 GROUP BY job_key \
                 ) \
                 SELECT r.job_key, COUNT(*), \
                 SUM(CASE WHEN r.outcome = 'failed' THEN 1 ELSE 0 END), \
                 SUM(r.duration_ms) AS total, \
                 COALESCE(MAX(m.median), 0), \
                 SUM(CASE WHEN r.outcome = 'failed' THEN r.duration_ms ELSE 0 END), \
                 MAX(d.ok_median), MAX(d.failed_median) \
                 FROM runs r LEFT JOIN medians m ON m.job_key = r.job_key \
                 LEFT JOIN dur_medians d ON d.job_key = r.job_key \
                 GROUP BY r.job_key ORDER BY total DESC, r.job_key",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![dt_to_sql(&since)], |row| {
                Ok(JobRuntime {
                    job_key: row.get(0)?,
                    runs: row.get::<_, i64>(1)? as u64,
                    failed: row.get::<_, i64>(2)? as u64,
                    total_ms: row.get(3)?,
                    wait_median_ms: row.get(4)?,
                    failed_ms: row.get(5)?,
                    succeeded_median_ms: row.get(6)?,
                    failed_median_ms: row.get(7)?,
                })
            })
            .map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn prune_executions_older_than(
        &self,
        cutoff: DateTime<Utc>,
        limit: u32,
    ) -> Result<u64, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(map_err)?;
        let cutoff_s = dt_to_sql(&cutoff);
        // Child logs first: `execution_logs` has an enforced FK to
        // `executions(id)` (PRAGMA foreign_keys=ON), so the parent delete
        // would fail otherwise. Both subqueries are identical and
        // deterministic (ORDER BY completed_at, id) over an unmodified
        // `executions` table, so they select the exact same batch.
        let selection = format!(
            "SELECT e.id FROM executions e
             WHERE e.completed_at IS NOT NULL AND e.completed_at <= ?1
               AND {DELETABLE_EXECUTION}
             ORDER BY e.completed_at ASC, e.id ASC
             LIMIT ?2"
        );
        tx.execute(
            &format!("DELETE FROM execution_logs WHERE execution_id IN ({selection})"),
            params![cutoff_s, limit],
        )
        .map_err(map_err)?;
        let affected = tx
            .execute(
                &format!("DELETE FROM executions WHERE id IN ({selection})"),
                params![cutoff_s, limit],
            )
            .map_err(map_err)?;
        tx.commit().map_err(map_err)?;
        Ok(affected as u64)
    }

    fn prune_executions_keep_last(
        &self,
        job_key: &str,
        keep_last: u32,
        limit: u32,
    ) -> Result<u64, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(map_err)?;
        // Keep the newest `keep_last` terminal rows (OFFSET), delete up to
        // `limit` older ones. Child logs first (see `prune_executions_older_than`).
        let selection = format!(
            "SELECT e.id FROM executions e
             WHERE e.job_key = ?1 AND e.completed_at IS NOT NULL
               AND {DELETABLE_EXECUTION}
             ORDER BY e.completed_at DESC, e.id DESC
             LIMIT ?2 OFFSET ?3"
        );
        tx.execute(
            &format!("DELETE FROM execution_logs WHERE execution_id IN ({selection})"),
            params![job_key, limit, keep_last],
        )
        .map_err(map_err)?;
        let affected = tx
            .execute(
                &format!("DELETE FROM executions WHERE id IN ({selection})"),
                params![job_key, limit, keep_last],
            )
            .map_err(map_err)?;
        tx.commit().map_err(map_err)?;
        Ok(affected as u64)
    }
}

// ─── RunnerStore ───

impl RunnerStore for SqliteStore {
    fn upsert_runner(&self, runner: &Runner) -> Result<(), StoreError> {
        let conn = self.lock();
        let caps = serde_json::to_string(&runner.capabilities).unwrap();
        let inflight = serde_json::to_string(&runner.inflight).unwrap();
        conn.execute(
            "INSERT INTO runners (runner_id, capabilities, max_inflight, last_poll_at, inflight, status, registered_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(runner_id) DO UPDATE SET
               capabilities = excluded.capabilities,
               max_inflight = excluded.max_inflight,
               last_poll_at = excluded.last_poll_at,
               inflight = excluded.inflight,
               status = excluded.status",
            params![
                runner.runner_id,
                caps,
                runner.max_inflight,
                dt_to_sql(&runner.last_poll_at),
                inflight,
                runner_status_to_str(runner.status),
                dt_to_sql(&runner.registered_at),
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn get_runner(&self, runner_id: &str) -> Result<Option<Runner>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT runner_id, capabilities, max_inflight, last_poll_at, inflight, status, registered_at FROM runners WHERE runner_id = ?1")
            .map_err(map_err)?;

        stmt.query_row(params![runner_id], row_to_runner)
            .optional()
            .map_err(map_err)
    }

    fn list_runners(&self) -> Result<Vec<Runner>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT runner_id, capabilities, max_inflight, last_poll_at, inflight, status, registered_at FROM runners ORDER BY runner_id")
            .map_err(map_err)?;

        let rows = stmt.query_map([], row_to_runner).map_err(map_err)?;

        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn remove_runner(&self, runner_id: &str) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM runners WHERE runner_id = ?1",
            params![runner_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn update_poll(
        &self,
        runner_id: &str,
        inflight: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let conn = self.lock();
        let inflight_json = serde_json::to_string(&inflight).unwrap();
        conn.execute(
            "UPDATE runners SET last_poll_at = ?1, inflight = ?2, status = 'online' WHERE runner_id = ?3",
            params![dt_to_sql(&now), inflight_json, runner_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn runner_identity_bind(
        &self,
        runner_id: &str,
        owner_id: &str,
        now: DateTime<Utc>,
    ) -> Result<String, StoreError> {
        // Insert-then-read under one held connection lock, so the pair is
        // atomic with respect to other callers of this store: a second
        // credential racing the first poll of a `runner_id` reads back the
        // winner's owner instead of overwriting it.
        let conn = self.lock();
        conn.execute(
            "INSERT INTO runner_identities (runner_id, owner_id, bound_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(runner_id) DO NOTHING",
            params![runner_id, owner_id, dt_to_sql(&now)],
        )
        .map_err(map_err)?;
        conn.query_row(
            "SELECT owner_id FROM runner_identities WHERE runner_id = ?1",
            params![runner_id],
            |row| row.get(0),
        )
        .map_err(map_err)
    }

    fn runner_identity_owner(&self, runner_id: &str) -> Result<Option<String>, StoreError> {
        let conn = self.lock();
        conn.query_row(
            "SELECT owner_id FROM runner_identities WHERE runner_id = ?1",
            params![runner_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_err)
    }

    fn runner_identity_release(&self, runner_id: &str) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM runner_identities WHERE runner_id = ?1",
            params![runner_id],
        )
        .map_err(map_err)?;
        Ok(())
    }
}

// ─── DeadLetterStore ───

impl DeadLetterStore for SqliteStore {
    fn add_dead_letter(&self, dl: &DeadLetter) -> Result<(), StoreError> {
        let conn = self.lock();
        insert_dead_letter_with(&conn, dl)
    }

    fn complete_as_dead(
        &self,
        execution_id: Uuid,
        runner_id: Option<&str>,
        duration_ms: Option<i64>,
        error: Option<&str>,
        dead_letter: &DeadLetter,
        now: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(map_err)?;
        let updated = update_to_dead_with(
            &tx,
            execution_id,
            runner_id,
            duration_ms,
            error,
            Some(&dead_letter.dead_reason),
            now,
        )?;
        if !updated {
            // Dropping the uncommitted transaction rolls it back — the
            // dead-letter row must not exist for a run we didn't kill.
            return Ok(false);
        }
        insert_dead_letter_with(&tx, dead_letter)?;
        tx.commit().map_err(map_err)?;
        Ok(true)
    }

    fn replay_dead_letter(
        &self,
        dead_letter_id: Uuid,
        execution: &Execution,
    ) -> Result<(), StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(map_err)?;
        let affected = tx
            .execute(
                "DELETE FROM dead_letters WHERE id = ?1",
                params![dead_letter_id.to_string()],
            )
            .map_err(map_err)?;
        if affected == 0 {
            // Dropping the uncommitted transaction rolls it back.
            return Err(StoreError::NotFound(format!(
                "dead letter {dead_letter_id}"
            )));
        }
        insert_execution_with(&tx, execution)?;
        tx.commit().map_err(map_err)?;
        Ok(())
    }

    fn get_dead_letter(&self, id: Uuid) -> Result<Option<DeadLetter>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT id, execution_id, job_key, fire_at, attempt, error, dead_reason, metadata, created_at, expires_at, scheduled_for FROM dead_letters WHERE id = ?1")
            .map_err(map_err)?;

        stmt.query_row(params![id.to_string()], row_to_dead_letter)
            .optional()
            .map_err(map_err)
    }

    fn list_dead_letters(&self, filter: &DeadLetterFilter) -> Result<Vec<DeadLetter>, StoreError> {
        let conn = self.lock();
        let mut sql = String::from(
            "SELECT id, execution_id, job_key, fire_at, attempt, error, dead_reason, metadata, created_at, expires_at, scheduled_for FROM dead_letters WHERE 1=1",
        );

        let mut param_values: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();

        if let Some(ref jk) = filter.job_key {
            param_values.push(Box::new(jk.clone()));
            sql.push_str(&format!(" AND job_key = ?{}", param_values.len()));
        }

        sql.push_str(" ORDER BY created_at DESC");
        let limit = filter.limit.unwrap_or(100).min(MAX_PAGE_LIMIT);
        param_values.push(Box::new(limit));
        sql.push_str(&format!(" LIMIT ?{}", param_values.len()));

        let mut stmt = conn.prepare(&sql).map_err(map_err)?;
        let params_ref: Vec<&dyn rusqlite::types::ToSql> =
            param_values.iter().map(|p| p.as_ref()).collect();
        let rows = stmt
            .query_map(params_ref.as_slice(), row_to_dead_letter)
            .map_err(map_err)?;

        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn count_dead_letters(&self, job_key: Option<&str>) -> Result<u64, StoreError> {
        let conn = self.lock();
        let count: i64 = match job_key {
            Some(key) => conn.query_row(
                "SELECT COUNT(1) FROM dead_letters WHERE job_key = ?1",
                params![key],
                |row| row.get(0),
            ),
            None => conn.query_row("SELECT COUNT(1) FROM dead_letters", [], |row| row.get(0)),
        }
        .map_err(map_err)?;
        Ok(count.max(0) as u64)
    }

    fn remove_dead_letter(&self, id: Uuid) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM dead_letters WHERE id = ?1",
            params![id.to_string()],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn remove_dead_letters(&self, ids: &[Uuid]) -> Result<u64, StoreError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let conn = self.lock();
        let placeholders = vec!["?"; ids.len()].join(",");
        let sql = format!("DELETE FROM dead_letters WHERE id IN ({placeholders})");
        let affected = conn
            .execute(&sql, params_from_iter(ids.iter().map(|id| id.to_string())))
            .map_err(map_err)?;
        Ok(affected as u64)
    }

    fn clear_dead_letters(&self, job_key: Option<&str>) -> Result<u64, StoreError> {
        let conn = self.lock();
        let affected = match job_key {
            Some(jk) => conn
                .execute("DELETE FROM dead_letters WHERE job_key = ?1", params![jk])
                .map_err(map_err)?,
            None => conn
                .execute("DELETE FROM dead_letters", [])
                .map_err(map_err)?,
        };
        Ok(affected as u64)
    }

    fn purge_expired(&self, now: DateTime<Utc>) -> Result<u64, StoreError> {
        let conn = self.lock();
        let affected = conn
            .execute(
                "DELETE FROM dead_letters WHERE expires_at IS NOT NULL AND expires_at <= ?1",
                params![dt_to_sql(&now)],
            )
            .map_err(map_err)?;
        Ok(affected as u64)
    }
}

// ─── AuthStore ───

impl AuthStore for SqliteStore {
    fn create_client(&self, client: &ApiClient) -> Result<(), StoreError> {
        let conn = self.lock();
        let scopes = serde_json::to_string(&client.scopes).unwrap_or_default();
        conn.execute(
            "INSERT INTO api_clients (client_id, name, scopes, is_active, created_at, managed_by)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(client_id) DO UPDATE SET name = excluded.name, scopes = excluded.scopes, is_active = excluded.is_active, managed_by = excluded.managed_by",
            params![client.client_id, client.name, scopes, client.is_active, dt_to_sql(&client.created_at), client.managed_by],
        ).map_err(map_err)?;
        Ok(())
    }

    fn get_client(&self, client_id: &str) -> Result<Option<ApiClient>, StoreError> {
        let conn = self.lock();
        conn.prepare("SELECT client_id, name, scopes, is_active, created_at, managed_by FROM api_clients WHERE client_id = ?1")
            .map_err(map_err)?
            .query_row(params![client_id], |row| {
                let scopes_str: String = row.get(2)?;
                Ok(ApiClient {
                    client_id: row.get(0)?,
                    name: row.get(1)?,
                    scopes: serde_json::from_str(&scopes_str).unwrap_or_default(),
                    is_active: row.get::<_, bool>(3)?,
                    created_at: dt_col(row, 4)?,
                    managed_by: row.get(5)?,
                })
            })
            .optional()
            .map_err(map_err)
    }

    fn list_clients(&self) -> Result<Vec<ApiClient>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT client_id, name, scopes, is_active, created_at, managed_by FROM api_clients ORDER BY name").map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                let scopes_str: String = row.get(2)?;
                Ok(ApiClient {
                    client_id: row.get(0)?,
                    name: row.get(1)?,
                    scopes: serde_json::from_str(&scopes_str).unwrap_or_default(),
                    is_active: row.get::<_, bool>(3)?,
                    created_at: dt_col(row, 4)?,
                    managed_by: row.get(5)?,
                })
            })
            .map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn delete_client(&self, client_id: &str) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM api_keys WHERE client_id = ?1",
            params![client_id],
        )
        .map_err(map_err)?;
        conn.execute(
            "DELETE FROM api_clients WHERE client_id = ?1",
            params![client_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn create_api_key(&self, key: &ApiKey) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO api_keys (key_id, client_id, key_hash, key_prefix, expires_at, revoked_at, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![key.key_id, key.client_id, key.key_hash, key.key_prefix, opt_dt_to_sql(&key.expires_at), opt_dt_to_sql(&key.revoked_at), dt_to_sql(&key.created_at)],
        ).map_err(map_err)?;
        Ok(())
    }

    fn find_api_key_by_hash(&self, key_hash: &str) -> Result<Option<ApiKey>, StoreError> {
        let conn = self.lock();
        conn.prepare(
            "SELECT key_id, client_id, key_hash, key_prefix, expires_at, revoked_at, created_at
               FROM api_keys WHERE key_hash = ?1
              ORDER BY revoked_at IS NULL DESC, expires_at IS NULL DESC,
                       expires_at DESC, created_at DESC
              LIMIT 1",
        )
        .map_err(map_err)?
        .query_row(params![key_hash], |row| {
            Ok(ApiKey {
                key_id: row.get(0)?,
                client_id: row.get(1)?,
                key_hash: row.get(2)?,
                key_prefix: row.get(3)?,
                expires_at: opt_dt_col(row, 4)?,
                revoked_at: opt_dt_col(row, 5)?,
                created_at: dt_col(row, 6)?,
            })
        })
        .optional()
        .map_err(map_err)
    }

    fn revoke_api_key(&self, key_id: &str, now: DateTime<Utc>) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE api_keys SET revoked_at = ?1 WHERE key_id = ?2",
            params![dt_to_sql(&now), key_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn restore_api_key(&self, key_id: &str) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE api_keys SET revoked_at = NULL, expires_at = NULL WHERE key_id = ?1",
            params![key_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn set_api_key_expiry(
        &self,
        key_id: &str,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE api_keys SET expires_at = ?1 WHERE key_id = ?2",
            params![expires_at.as_ref().map(dt_to_sql), key_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn list_api_keys(&self, client_id: &str) -> Result<Vec<ApiKey>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT key_id, client_id, key_hash, key_prefix, expires_at, revoked_at, created_at FROM api_keys WHERE client_id = ?1 ORDER BY created_at DESC").map_err(map_err)?;
        let rows = stmt
            .query_map(params![client_id], |row| {
                Ok(ApiKey {
                    key_id: row.get(0)?,
                    client_id: row.get(1)?,
                    key_hash: row.get(2)?,
                    key_prefix: row.get(3)?,
                    expires_at: opt_dt_col(row, 4)?,
                    revoked_at: opt_dt_col(row, 5)?,
                    created_at: dt_col(row, 6)?,
                })
            })
            .map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn get_credentials(&self, username: &str) -> Result<Option<PasswordCredential>, StoreError> {
        let conn = self.lock();
        conn.prepare("SELECT user_id, username, password_hash, failed_attempts, locked_until, created_at FROM password_credentials WHERE username = ?1")
            .map_err(map_err)?
            .query_row(params![username], |row| {
                Ok(PasswordCredential {
                    user_id: row.get(0)?,
                    username: row.get(1)?,
                    password_hash: row.get(2)?,
                    failed_attempts: row.get::<_, u32>(3)?,
                    locked_until: opt_dt_col(row, 4)?,
                    created_at: dt_col(row, 5)?,
                })
            })
            .optional()
            .map_err(map_err)
    }

    fn upsert_credentials(&self, cred: &PasswordCredential) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO password_credentials (user_id, username, password_hash, failed_attempts, locked_until, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(user_id) DO UPDATE SET username = excluded.username, password_hash = excluded.password_hash, failed_attempts = excluded.failed_attempts, locked_until = excluded.locked_until",
            params![cred.user_id, cred.username, cred.password_hash, cred.failed_attempts, opt_dt_to_sql(&cred.locked_until), dt_to_sql(&cred.created_at)],
        ).map_err(map_err)?;
        Ok(())
    }

    fn create_refresh_token(&self, token: &RefreshToken) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO refresh_tokens (token_hash, client_id, user_id, expires_at, revoked_at, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![token.token_hash, token.client_id, token.user_id, dt_to_sql(&token.expires_at), opt_dt_to_sql(&token.revoked_at), dt_to_sql(&token.created_at)],
        ).map_err(map_err)?;
        Ok(())
    }

    fn validate_refresh_token(&self, token_hash: &str) -> Result<Option<RefreshToken>, StoreError> {
        let conn = self.lock();
        conn.prepare("SELECT token_hash, client_id, user_id, expires_at, revoked_at, created_at FROM refresh_tokens WHERE token_hash = ?1 AND revoked_at IS NULL")
            .map_err(map_err)?
            .query_row(params![token_hash], |row| {
                Ok(RefreshToken {
                    token_hash: row.get(0)?,
                    client_id: row.get(1)?,
                    user_id: row.get(2)?,
                    expires_at: dt_col(row, 3)?,
                    revoked_at: opt_dt_col(row, 4)?,
                    created_at: dt_col(row, 5)?,
                })
            })
            .optional()
            .map_err(map_err)
    }

    fn refresh_token_is_known(&self, token_hash: &str) -> Result<bool, StoreError> {
        let conn = self.lock();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(1) FROM refresh_tokens WHERE token_hash = ?1",
                params![token_hash],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(count > 0)
    }

    fn revoke_refresh_token(&self, token_hash: &str, now: DateTime<Utc>) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE refresh_tokens SET revoked_at = ?1 WHERE token_hash = ?2",
            params![dt_to_sql(&now), token_hash],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn refresh_token_get(&self, token_hash: &str) -> Result<Option<RefreshToken>, StoreError> {
        let conn = self.lock();
        conn.prepare("SELECT token_hash, client_id, user_id, expires_at, revoked_at, created_at FROM refresh_tokens WHERE token_hash = ?1")
            .map_err(map_err)?
            .query_row(params![token_hash], |row| {
                Ok(RefreshToken {
                    token_hash: row.get(0)?,
                    client_id: row.get(1)?,
                    user_id: row.get(2)?,
                    expires_at: dt_col(row, 3)?,
                    revoked_at: opt_dt_col(row, 4)?,
                    created_at: dt_col(row, 5)?,
                })
            })
            .optional()
            .map_err(map_err)
    }

    fn revoke_refresh_tokens_for_user(
        &self,
        user_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE refresh_tokens SET revoked_at = ?1 WHERE user_id = ?2 AND revoked_at IS NULL",
            params![dt_to_sql(&now), user_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn users_create(&self, user: &User) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO users (user_id, username, email, display_name, role, is_active, created_at, updated_at, last_login_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(user_id) DO UPDATE SET
                username = excluded.username,
                email = excluded.email,
                display_name = excluded.display_name,
                role = excluded.role,
                is_active = excluded.is_active,
                updated_at = excluded.updated_at",
            params![
                user.user_id,
                user.username,
                user.email,
                user.display_name,
                user.role.as_str(),
                user.is_active as i64,
                dt_to_sql(&user.created_at),
                dt_to_sql(&user.updated_at),
                opt_dt_to_sql(&user.last_login_at),
            ],
        ).map_err(map_err)?;
        Ok(())
    }

    fn users_get_by_id(&self, user_id: &str) -> Result<Option<User>, StoreError> {
        let conn = self.lock();
        conn.prepare("SELECT user_id, username, email, display_name, role, is_active, created_at, updated_at, last_login_at FROM users WHERE user_id = ?1")
            .map_err(map_err)?
            .query_row(params![user_id], map_user_row)
            .optional()
            .map_err(map_err)
    }

    fn users_get_by_username(&self, username: &str) -> Result<Option<User>, StoreError> {
        let conn = self.lock();
        conn.prepare("SELECT user_id, username, email, display_name, role, is_active, created_at, updated_at, last_login_at FROM users WHERE username = ?1")
            .map_err(map_err)?
            .query_row(params![username], map_user_row)
            .optional()
            .map_err(map_err)
    }

    fn users_list(&self) -> Result<Vec<User>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT user_id, username, email, display_name, role, is_active, created_at, updated_at, last_login_at FROM users ORDER BY username")
            .map_err(map_err)?;
        let rows = stmt.query_map([], map_user_row).map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn users_update(&self, user: &User) -> Result<(), StoreError> {
        // users_create is upsert-on-user_id, so update is the same write.
        // The last-admin-demotion check lives in the API layer (calls
        // users_count_active_admins before mutating).
        self.users_create(user)
    }

    fn users_delete(&self, user_id: &str) -> Result<(), StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(map_err)?;
        for sql in USER_DELETE_STATEMENTS {
            tx.execute(&sql.replace("$1", "?1"), params![user_id])
                .map_err(map_err)?;
        }
        tx.commit().map_err(map_err)
    }

    fn users_set_last_login(&self, user_id: &str, at: DateTime<Utc>) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE users SET last_login_at = ?1, updated_at = ?1 WHERE user_id = ?2",
            params![dt_to_sql(&at), user_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn users_count_active_admins(&self) -> Result<u64, StoreError> {
        let conn = self.lock();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM users WHERE role = 'admin' AND is_active = 1",
                [],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(count as u64)
    }

    fn users_token_generation(&self, user_id: &str) -> Result<Option<i64>, StoreError> {
        let conn = self.lock();
        conn.query_row(
            "SELECT token_generation FROM users WHERE user_id = ?1",
            [user_id],
            |row| row.get::<_, i64>(0),
        )
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(map_err(other)),
        })
    }

    fn users_bump_token_generation(&self, user_id: &str) -> Result<(), StoreError> {
        let conn = self.lock();
        // Read-modify-write in one statement so two concurrent bumps (a reset
        // racing a deactivation) cannot land on the same value.
        conn.execute(
            "UPDATE users SET token_generation = token_generation + 1 WHERE user_id = ?1",
            [user_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn invitations_create(&self, invite: &Invitation) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO invitations (invitation_id, email, role, token_hash, invited_by, expires_at, accepted_at, revoked_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                invite.invitation_id,
                invite.email,
                invite.role.as_str(),
                invite.token_hash,
                invite.invited_by,
                dt_to_sql(&invite.expires_at),
                opt_dt_to_sql(&invite.accepted_at),
                opt_dt_to_sql(&invite.revoked_at),
                dt_to_sql(&invite.created_at),
            ],
        ).map_err(map_err)?;
        Ok(())
    }

    fn invitations_get(&self, invitation_id: &str) -> Result<Option<Invitation>, StoreError> {
        let conn = self.lock();
        conn.prepare("SELECT invitation_id, email, role, token_hash, invited_by, expires_at, accepted_at, revoked_at, created_at FROM invitations WHERE invitation_id = ?1")
            .map_err(map_err)?
            .query_row(params![invitation_id], map_invitation_row)
            .optional()
            .map_err(map_err)
    }

    fn invitations_get_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<Invitation>, StoreError> {
        let conn = self.lock();
        conn.prepare("SELECT invitation_id, email, role, token_hash, invited_by, expires_at, accepted_at, revoked_at, created_at FROM invitations WHERE token_hash = ?1")
            .map_err(map_err)?
            .query_row(params![token_hash], map_invitation_row)
            .optional()
            .map_err(map_err)
    }

    fn invitations_list(&self) -> Result<Vec<Invitation>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT invitation_id, email, role, token_hash, invited_by, expires_at, accepted_at, revoked_at, created_at FROM invitations ORDER BY created_at DESC")
            .map_err(map_err)?;
        let rows = stmt.query_map([], map_invitation_row).map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn invitations_mark_accepted(
        &self,
        invitation_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE invitations SET accepted_at = ?1 WHERE invitation_id = ?2",
            params![dt_to_sql(&at), invitation_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn invitations_claim(
        &self,
        invitation_id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let conn = self.lock();
        let n = conn
            .execute(
                "UPDATE invitations SET accepted_at = ?1 \
                 WHERE invitation_id = ?2 AND accepted_at IS NULL AND revoked_at IS NULL",
                params![dt_to_sql(&at), invitation_id],
            )
            .map_err(map_err)?;
        Ok(n == 1)
    }

    fn invitations_revoke(&self, invitation_id: &str, at: DateTime<Utc>) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE invitations SET revoked_at = ?1 WHERE invitation_id = ?2",
            params![dt_to_sql(&at), invitation_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn password_resets_create(&self, reset: &PasswordReset) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO password_resets (reset_id, user_id, token_hash, expires_at, used_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                reset.reset_id,
                reset.user_id,
                reset.token_hash,
                dt_to_sql(&reset.expires_at),
                opt_dt_to_sql(&reset.used_at),
                dt_to_sql(&reset.created_at),
            ],
        ).map_err(map_err)?;
        Ok(())
    }

    fn password_resets_get_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<PasswordReset>, StoreError> {
        let conn = self.lock();
        conn.prepare("SELECT reset_id, user_id, token_hash, expires_at, used_at, created_at FROM password_resets WHERE token_hash = ?1")
            .map_err(map_err)?
            .query_row(params![token_hash], |row| {
                Ok(PasswordReset {
                    reset_id: row.get(0)?,
                    user_id: row.get(1)?,
                    token_hash: row.get(2)?,
                    expires_at: dt_col(row, 3)?,
                    used_at: opt_dt_col(row, 4)?,
                    created_at: dt_col(row, 5)?,
                })
            })
            .optional()
            .map_err(map_err)
    }

    fn password_resets_mark_used(
        &self,
        reset_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE password_resets SET used_at = ?1 WHERE reset_id = ?2",
            params![dt_to_sql(&at), reset_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn password_resets_invalidate_for_user(
        &self,
        user_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE password_resets SET used_at = ?1 WHERE user_id = ?2 AND used_at IS NULL",
            params![dt_to_sql(&at), user_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn totp_upsert(&self, secret: &TotpSecret) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO totp_secrets (user_id, secret_enc, enabled, confirmed_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(user_id) DO UPDATE SET
                secret_enc = excluded.secret_enc,
                enabled = excluded.enabled,
                confirmed_at = excluded.confirmed_at",
            params![
                secret.user_id,
                secret.secret_enc,
                secret.enabled as i64,
                opt_dt_to_sql(&secret.confirmed_at),
                dt_to_sql(&secret.created_at),
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn totp_get(&self, user_id: &str) -> Result<Option<TotpSecret>, StoreError> {
        let conn = self.lock();
        conn.prepare(
            "SELECT user_id, secret_enc, enabled, confirmed_at, created_at FROM totp_secrets WHERE user_id = ?1",
        )
        .map_err(map_err)?
        .query_row(params![user_id], |row| {
            Ok(TotpSecret {
                user_id: row.get(0)?,
                secret_enc: row.get(1)?,
                enabled: row.get::<_, bool>(2)?,
                confirmed_at: opt_dt_col(row, 3)?,
                created_at: dt_col(row, 4)?,
            })
        })
        .optional()
        .map_err(map_err)
    }

    fn totp_set_enabled(
        &self,
        user_id: &str,
        enabled: bool,
        confirmed_at: Option<DateTime<Utc>>,
    ) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE totp_secrets SET enabled = ?1, confirmed_at = ?2 WHERE user_id = ?3",
            params![enabled as i64, opt_dt_to_sql(&confirmed_at), user_id,],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn totp_delete(&self, user_id: &str) -> Result<(), StoreError> {
        let conn = self.lock();
        // Recovery codes cascade via FK ON DELETE CASCADE (foreign_keys PRAGMA on),
        // but be explicit to keep the contract test stable across backends.
        conn.execute(
            "DELETE FROM totp_secrets WHERE user_id = ?1",
            params![user_id],
        )
        .map_err(map_err)?;
        conn.execute(
            "DELETE FROM recovery_codes WHERE user_id = ?1",
            params![user_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn recovery_codes_replace_all(
        &self,
        user_id: &str,
        codes: &[RecoveryCode],
    ) -> Result<(), StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(map_err)?;
        tx.execute(
            "DELETE FROM recovery_codes WHERE user_id = ?1",
            params![user_id],
        )
        .map_err(map_err)?;
        for code in codes {
            tx.execute(
                "INSERT INTO recovery_codes (code_id, user_id, code_hash, used_at, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    code.code_id,
                    code.user_id,
                    code.code_hash,
                    opt_dt_to_sql(&code.used_at),
                    dt_to_sql(&code.created_at),
                ],
            )
            .map_err(map_err)?;
        }
        tx.commit().map_err(map_err)?;
        Ok(())
    }

    fn recovery_codes_find_unused(
        &self,
        user_id: &str,
        code_hash: &str,
    ) -> Result<Option<RecoveryCode>, StoreError> {
        let conn = self.lock();
        conn.prepare(
            "SELECT code_id, user_id, code_hash, used_at, created_at FROM recovery_codes
             WHERE user_id = ?1 AND code_hash = ?2 AND used_at IS NULL",
        )
        .map_err(map_err)?
        .query_row(params![user_id, code_hash], |row| {
            Ok(RecoveryCode {
                code_id: row.get(0)?,
                user_id: row.get(1)?,
                code_hash: row.get(2)?,
                used_at: opt_dt_col(row, 3)?,
                created_at: dt_col(row, 4)?,
            })
        })
        .optional()
        .map_err(map_err)
    }

    fn recovery_codes_mark_used(&self, code_id: &str, at: DateTime<Utc>) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE recovery_codes SET used_at = ?1 WHERE code_id = ?2",
            params![dt_to_sql(&at), code_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn recovery_codes_count_unused(&self, user_id: &str) -> Result<u64, StoreError> {
        let conn = self.lock();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM recovery_codes WHERE user_id = ?1 AND used_at IS NULL",
                params![user_id],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(count as u64)
    }

    fn pat_create(&self, pat: &PersonalAccessToken) -> Result<(), StoreError> {
        let conn = self.lock();
        let scopes_json =
            serde_json::to_string(&pat.scopes).map_err(|e| StoreError::Database(e.to_string()))?;
        conn.execute(
            "INSERT INTO personal_access_tokens (token_id, user_id, name, token_hash, token_prefix, scopes, expires_at, revoked_at, last_used_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                pat.token_id,
                pat.user_id,
                pat.name,
                pat.token_hash,
                pat.token_prefix,
                scopes_json,
                opt_dt_to_sql(&pat.expires_at),
                opt_dt_to_sql(&pat.revoked_at),
                opt_dt_to_sql(&pat.last_used_at),
                dt_to_sql(&pat.created_at),
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn pat_find_by_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<PersonalAccessToken>, StoreError> {
        let conn = self.lock();
        conn.prepare(
            "SELECT token_id, user_id, name, token_hash, token_prefix, scopes, expires_at, revoked_at, last_used_at, created_at
             FROM personal_access_tokens WHERE token_hash = ?1",
        )
        .map_err(map_err)?
        .query_row(params![token_hash], map_pat_row)
        .optional()
        .map_err(map_err)
    }

    fn pat_list(&self, user_id: &str) -> Result<Vec<PersonalAccessToken>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT token_id, user_id, name, token_hash, token_prefix, scopes, expires_at, revoked_at, last_used_at, created_at FROM personal_access_tokens WHERE user_id = ?1 ORDER BY created_at DESC")
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![user_id], map_pat_row)
            .map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn pat_revoke(&self, token_id: &str, at: DateTime<Utc>) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE personal_access_tokens SET revoked_at = ?1 WHERE token_id = ?2",
            params![dt_to_sql(&at), token_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn pat_touch_last_used(&self, token_id: &str, at: DateTime<Utc>) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE personal_access_tokens SET last_used_at = ?1 WHERE token_id = ?2",
            params![dt_to_sql(&at), token_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn oidc_link(&self, identity: &OidcIdentity) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO oidc_identities (provider, subject, user_id, email, linked_at, last_login_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(provider, subject) DO UPDATE SET
                user_id = excluded.user_id,
                email = excluded.email,
                last_login_at = excluded.last_login_at",
            params![
                identity.provider,
                identity.subject,
                identity.user_id,
                identity.email,
                dt_to_sql(&identity.linked_at),
                opt_dt_to_sql(&identity.last_login_at),
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn oidc_get_by_subject(
        &self,
        provider: &str,
        subject: &str,
    ) -> Result<Option<OidcIdentity>, StoreError> {
        let conn = self.lock();
        conn.prepare(
            "SELECT provider, subject, user_id, email, linked_at, last_login_at FROM oidc_identities WHERE provider = ?1 AND subject = ?2",
        )
        .map_err(map_err)?
        .query_row(params![provider, subject], |row| {
            Ok(OidcIdentity {
                provider: row.get(0)?,
                subject: row.get(1)?,
                user_id: row.get(2)?,
                email: row.get(3)?,
                linked_at: dt_col(row, 4)?,
                last_login_at: opt_dt_col(row, 5)?,
            })
        })
        .optional()
        .map_err(map_err)
    }

    fn oidc_touch_last_login(
        &self,
        provider: &str,
        subject: &str,
        at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE oidc_identities SET last_login_at = ?1 WHERE provider = ?2 AND subject = ?3",
            params![dt_to_sql(&at), provider, subject],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn oidc_pending_create(&self, pending: &OidcPendingLogin) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO oidc_pending_logins (state, nonce, redirect_to, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                pending.state,
                pending.nonce,
                pending.redirect_to,
                dt_to_sql(&pending.created_at),
                dt_to_sql(&pending.expires_at),
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn oidc_pending_take(&self, state: &str) -> Result<Option<OidcPendingLogin>, StoreError> {
        let conn = self.lock();
        // Atomic read+delete to make state single-use even under
        // concurrent callbacks. SQLite has no RETURNING DELETE in older
        // versions, so we select first, then delete by PK.
        let found: Option<OidcPendingLogin> = conn
            .prepare(
                "SELECT state, nonce, redirect_to, created_at, expires_at FROM oidc_pending_logins WHERE state = ?1",
            )
            .map_err(map_err)?
            .query_row(params![state], |row| {
                Ok(OidcPendingLogin {
                    state: row.get(0)?,
                    nonce: row.get(1)?,
                    redirect_to: row.get(2)?,
                    created_at: dt_col(row, 3)?,
                    expires_at: dt_col(row, 4)?,
                })
            })
            .optional()
            .map_err(map_err)?;
        if found.is_some() {
            conn.execute(
                "DELETE FROM oidc_pending_logins WHERE state = ?1",
                params![state],
            )
            .map_err(map_err)?;
        }
        Ok(found)
    }

    fn oidc_pending_purge_expired(&self, now: DateTime<Utc>) -> Result<u64, StoreError> {
        let conn = self.lock();
        let affected = conn
            .execute(
                "DELETE FROM oidc_pending_logins WHERE expires_at < ?1",
                params![dt_to_sql(&now)],
            )
            .map_err(map_err)?;
        Ok(affected as u64)
    }

    fn audit_log(&self, event: &AuditEvent) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO audit_log (event_id, actor_type, actor_id, action, target_type, target_id, diff_json, ip_address, user_agent, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                event.event_id,
                event.actor_type,
                event.actor_id,
                event.action,
                event.target_type,
                event.target_id,
                event.diff_json,
                event.ip_address,
                event.user_agent,
                dt_to_sql(&event.created_at),
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn audit_list(&self, filter: &AuditFilter) -> Result<Vec<AuditEvent>, StoreError> {
        let conn = self.lock();
        // Build a dynamic WHERE clause. Bind params in the same order
        // they're pushed onto `clauses`/`vals`.
        let mut clauses: Vec<&str> = Vec::new();
        let mut vals: Vec<String> = Vec::new();
        if let Some(v) = &filter.actor_type {
            clauses.push("actor_type = ?");
            vals.push(v.clone());
        }
        if let Some(v) = &filter.actor_id {
            clauses.push("actor_id = ?");
            vals.push(v.clone());
        }
        if let Some(v) = &filter.action {
            clauses.push("action = ?");
            vals.push(v.clone());
        }
        if let Some(v) = &filter.target_type {
            clauses.push("target_type = ?");
            vals.push(v.clone());
        }
        if let Some(v) = &filter.target_id {
            clauses.push("target_id = ?");
            vals.push(v.clone());
        }
        if let Some(t) = filter.since {
            clauses.push("created_at >= ?");
            vals.push(dt_to_sql(&t));
        }
        if let Some(t) = filter.until {
            match &filter.until_id {
                // Keyset cursor, as in `list_executions` (S-8).
                Some(id) => {
                    clauses.push("(created_at < ? OR (created_at = ? AND event_id < ?))");
                    vals.push(dt_to_sql(&t));
                    vals.push(dt_to_sql(&t));
                    vals.push(id.clone());
                }
                None => {
                    clauses.push("created_at <= ?");
                    vals.push(dt_to_sql(&t));
                }
            }
        }

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        let limit = filter.limit.unwrap_or(200).min(MAX_PAGE_LIMIT);
        let sql = format!(
            "SELECT event_id, actor_type, actor_id, action, target_type, target_id, diff_json, ip_address, user_agent, created_at
             FROM audit_log {where_sql} ORDER BY created_at DESC, event_id DESC LIMIT {limit}"
        );
        let mut stmt = conn.prepare(&sql).map_err(map_err)?;
        let bind_params: Vec<&dyn rusqlite::ToSql> =
            vals.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
        let rows = stmt
            .query_map(bind_params.as_slice(), |row| {
                Ok(AuditEvent {
                    event_id: row.get(0)?,
                    actor_type: row.get(1)?,
                    actor_id: row.get(2)?,
                    action: row.get(3)?,
                    target_type: row.get(4)?,
                    target_id: row.get(5)?,
                    diff_json: row.get(6)?,
                    ip_address: row.get(7)?,
                    user_agent: row.get(8)?,
                    created_at: dt_col(row, 9)?,
                })
            })
            .map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }
}

fn map_pat_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PersonalAccessToken> {
    let scopes_json: String = row.get(5)?;
    let scopes: Vec<String> = serde_json::from_str(&scopes_json).unwrap_or_default();
    Ok(PersonalAccessToken {
        token_id: row.get(0)?,
        user_id: row.get(1)?,
        name: row.get(2)?,
        token_hash: row.get(3)?,
        token_prefix: row.get(4)?,
        scopes,
        expires_at: opt_dt_col(row, 6)?,
        revoked_at: opt_dt_col(row, 7)?,
        last_used_at: opt_dt_col(row, 8)?,
        created_at: dt_col(row, 9)?,
    })
}

fn map_invitation_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Invitation> {
    use std::str::FromStr;
    let role_str: String = row.get(2)?;
    let role = Role::from_str(&role_str).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Text,
            format!("unknown role: {role_str}").into(),
        )
    })?;
    Ok(Invitation {
        invitation_id: row.get(0)?,
        email: row.get(1)?,
        role,
        token_hash: row.get(3)?,
        invited_by: row.get(4)?,
        expires_at: dt_col(row, 5)?,
        accepted_at: opt_dt_col(row, 6)?,
        revoked_at: opt_dt_col(row, 7)?,
        created_at: dt_col(row, 8)?,
    })
}

fn map_user_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<User> {
    use std::str::FromStr;
    let role_str: String = row.get(4)?;
    let role = Role::from_str(&role_str).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            4,
            rusqlite::types::Type::Text,
            format!("unknown role: {role_str}").into(),
        )
    })?;
    Ok(User {
        user_id: row.get(0)?,
        username: row.get(1)?,
        email: row.get(2)?,
        display_name: row.get(3)?,
        role,
        is_active: row.get::<_, bool>(5)?,
        created_at: dt_col(row, 6)?,
        updated_at: dt_col(row, 7)?,
        last_login_at: opt_dt_col(row, 8)?,
    })
}

// ─── JobDefinitionStore ───

fn map_job_def_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<JobDefinition> {
    let meta_str: String = row.get(4)?;
    let max_retries: Option<i64> = row.get(8)?;
    let dead_letter_enabled: Option<i64> = row.get(9)?;
    let tags_str: String = row.get(10)?;
    Ok(JobDefinition {
        job_key: row.get(0)?,
        description: row.get(1)?,
        assigned_runner_id: row.get(2)?,
        is_active: row.get::<_, bool>(3)?,
        metadata: serde_json::from_str(&meta_str).unwrap_or_default(),
        created_at: dt_col(row, 5)?,
        updated_at: dt_col(row, 6)?,
        timeout: row.get(7)?,
        max_retries: max_retries.map(|n| n as u32),
        dead_letter_enabled: dead_letter_enabled.map(|n| n != 0),
        tags: serde_json::from_str(&tags_str).unwrap_or_default(),
        dead_letter_retention: row.get(11)?,
        dead_letter_operator_hint: row.get(12)?,
        dead_letter_replay_max_age: row.get(13)?,
    })
}

impl JobDefinitionStore for SqliteStore {
    fn create_job_definition(&self, job: &JobDefinition) -> Result<(), StoreError> {
        let conn = self.lock();
        let metadata = serde_json::to_string(&job.metadata).unwrap_or_default();
        let tags = serde_json::to_string(&job.tags).unwrap_or_else(|_| "[]".into());
        conn.execute(
            "INSERT INTO job_definitions
                (job_key, description, assigned_runner_id, is_active, metadata,
                 created_at, updated_at, timeout, max_retries, dead_letter_enabled, tags,
                 dead_letter_retention, dead_letter_operator_hint, dead_letter_replay_max_age)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(job_key) DO UPDATE SET
                description=excluded.description,
                assigned_runner_id=excluded.assigned_runner_id,
                is_active=excluded.is_active,
                metadata=excluded.metadata,
                updated_at=excluded.updated_at,
                timeout=excluded.timeout,
                max_retries=excluded.max_retries,
                dead_letter_enabled=excluded.dead_letter_enabled,
                tags=excluded.tags,
                dead_letter_retention=excluded.dead_letter_retention,
                dead_letter_operator_hint=excluded.dead_letter_operator_hint,
                dead_letter_replay_max_age=excluded.dead_letter_replay_max_age",
            params![
                job.job_key,
                job.description,
                job.assigned_runner_id,
                job.is_active,
                metadata,
                dt_to_sql(&job.created_at),
                dt_to_sql(&job.updated_at),
                job.timeout,
                job.max_retries,
                job.dead_letter_enabled,
                tags,
                job.dead_letter_retention,
                job.dead_letter_operator_hint,
                job.dead_letter_replay_max_age,
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn get_job_definition(&self, job_key: &str) -> Result<Option<JobDefinition>, StoreError> {
        let conn = self.lock();
        conn.prepare(
            "SELECT job_key, description, assigned_runner_id, is_active, metadata,
                    created_at, updated_at, timeout, max_retries, dead_letter_enabled, tags,
                    dead_letter_retention, dead_letter_operator_hint, dead_letter_replay_max_age
             FROM job_definitions WHERE job_key = ?1",
        )
        .map_err(map_err)?
        .query_row(params![job_key], map_job_def_row)
        .optional()
        .map_err(map_err)
    }

    fn list_job_definitions(&self) -> Result<Vec<JobDefinition>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT job_key, description, assigned_runner_id, is_active, metadata,
                    created_at, updated_at, timeout, max_retries, dead_letter_enabled, tags,
                    dead_letter_retention, dead_letter_operator_hint, dead_letter_replay_max_age
             FROM job_definitions ORDER BY job_key",
            )
            .map_err(map_err)?;
        let rows = stmt.query_map([], map_job_def_row).map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn delete_job_definition(&self, job_key: &str) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM trigger_definitions WHERE job_key = ?1",
            params![job_key],
        )
        .map_err(map_err)?;
        conn.execute(
            "DELETE FROM job_definitions WHERE job_key = ?1",
            params![job_key],
        )
        .map_err(map_err)?;
        Ok(())
    }
}

// ─── TriggerDefinitionStore ───

impl TriggerDefinitionStore for SqliteStore {
    fn create_trigger(&self, t: &TriggerDefinition) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO trigger_definitions (trigger_id, job_key, cron_expression, timezone, calendar, window, not_before, not_after, enabled, managed_by, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(trigger_id) DO UPDATE SET job_key=excluded.job_key, cron_expression=excluded.cron_expression, timezone=excluded.timezone, calendar=excluded.calendar, window=excluded.window, not_before=excluded.not_before, not_after=excluded.not_after, enabled=excluded.enabled, managed_by=excluded.managed_by, updated_at=excluded.updated_at",
            params![t.trigger_id, t.job_key, t.cron_expression, t.timezone, t.calendar, t.window, opt_dt_to_sql(&t.not_before), opt_dt_to_sql(&t.not_after), t.enabled, t.managed_by, dt_to_sql(&t.created_at), dt_to_sql(&t.updated_at)],
        ).map_err(map_err)?;
        Ok(())
    }

    fn get_trigger(&self, trigger_id: &str) -> Result<Option<TriggerDefinition>, StoreError> {
        let conn = self.lock();
        conn.prepare("SELECT trigger_id, job_key, cron_expression, timezone, calendar, window, not_before, not_after, enabled, managed_by, created_at, updated_at FROM trigger_definitions WHERE trigger_id = ?1")
            .map_err(map_err)?
            .query_row(params![trigger_id], |row| {
                Ok(TriggerDefinition {
                    trigger_id: row.get(0)?,
                    job_key: row.get(1)?,
                    cron_expression: row.get(2)?,
                    timezone: row.get(3)?,
                    calendar: row.get(4)?,
                    window: row.get(5)?,
                    not_before: opt_dt_col(row, 6)?,
                    not_after: opt_dt_col(row, 7)?,
                    enabled: row.get::<_, bool>(8)?,
                    managed_by: row.get(9)?,
                    created_at: dt_col(row, 10)?,
                    updated_at: dt_col(row, 11)?,
                })
            })
            .optional()
            .map_err(map_err)
    }

    fn list_triggers(&self, job_key: Option<&str>) -> Result<Vec<TriggerDefinition>, StoreError> {
        let conn = self.lock();
        if let Some(jk) = job_key {
            let mut stmt = conn.prepare("SELECT trigger_id, job_key, cron_expression, timezone, calendar, window, not_before, not_after, enabled, managed_by, created_at, updated_at FROM trigger_definitions WHERE job_key = ?1 ORDER BY created_at").map_err(map_err)?;
            let rows = stmt
                .query_map(params![jk], row_to_trigger_def)
                .map_err(map_err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
        } else {
            let mut stmt = conn.prepare("SELECT trigger_id, job_key, cron_expression, timezone, calendar, window, not_before, not_after, enabled, managed_by, created_at, updated_at FROM trigger_definitions ORDER BY created_at").map_err(map_err)?;
            let rows = stmt.query_map([], row_to_trigger_def).map_err(map_err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
        }
    }

    fn delete_trigger(&self, trigger_id: &str) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM trigger_definitions WHERE trigger_id = ?1",
            params![trigger_id],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn update_trigger(&self, t: &TriggerDefinition) -> Result<bool, StoreError> {
        // Scoped to `managed_by != 'dsl'` so Croniqfile-owned rows can
        // never be edited through this path even if a caller fabricates
        // the trigger_id; everything else (`api`, `runner`, future
        // operator imports) is editable. Returns rows_affected as the
        // found-flag — the handler maps `false` to 404.
        let conn = self.lock();
        let n = conn
            .execute(
                "UPDATE trigger_definitions
             SET cron_expression = ?2, timezone = ?3, calendar = ?4, window = ?5, enabled = ?6, updated_at = ?7
             WHERE trigger_id = ?1 AND managed_by != 'dsl'",
                params![
                    t.trigger_id,
                    t.cron_expression,
                    t.timezone,
                    t.calendar,
                    t.window,
                    t.enabled,
                    dt_to_sql(&t.updated_at),
                ],
            )
            .map_err(map_err)?;
        Ok(n > 0)
    }
}

// ─── CalendarDefinitionStore ───

impl CalendarDefinitionStore for SqliteStore {
    fn create_calendar(&self, cal: &CalendarDefinition) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO calendar_definitions (calendar_id, name, timezone, rules, managed_by, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(calendar_id) DO UPDATE SET name=excluded.name, timezone=excluded.timezone, rules=excluded.rules, managed_by=excluded.managed_by, updated_at=excluded.updated_at",
            params![cal.calendar_id, cal.name, cal.timezone, cal.rules, cal.managed_by, dt_to_sql(&cal.created_at), dt_to_sql(&cal.updated_at)],
        ).map_err(|e| match &e {
            // The only unique key the upsert does not absorb is the name
            // (migration 037, review 2026-10-24, P-12).
            rusqlite::Error::SqliteFailure(f, _)
                if f.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
            {
                calendar_name_taken(&cal.name)
            }
            _ => map_err(e),
        })?;
        Ok(())
    }

    fn get_calendar(&self, calendar_id: &str) -> Result<Option<CalendarDefinition>, StoreError> {
        let conn = self.lock();
        conn.prepare("SELECT calendar_id, name, timezone, rules, managed_by, created_at, updated_at FROM calendar_definitions WHERE calendar_id = ?1")
            .map_err(map_err)?
            .query_row(params![calendar_id], |row| {
                Ok(CalendarDefinition {
                    calendar_id: row.get(0)?,
                    name: row.get(1)?,
                    timezone: row.get(2)?,
                    rules: row.get(3)?,
                    managed_by: row.get(4)?,
                    created_at: dt_col(row, 5)?,
                    updated_at: dt_col(row, 6)?,
                })
            })
            .optional()
            .map_err(map_err)
    }

    fn list_calendars(&self) -> Result<Vec<CalendarDefinition>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT calendar_id, name, timezone, rules, managed_by, created_at, updated_at FROM calendar_definitions ORDER BY name").map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(CalendarDefinition {
                    calendar_id: row.get(0)?,
                    name: row.get(1)?,
                    timezone: row.get(2)?,
                    rules: row.get(3)?,
                    managed_by: row.get(4)?,
                    created_at: dt_col(row, 5)?,
                    updated_at: dt_col(row, 6)?,
                })
            })
            .map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn delete_calendar(&self, calendar_id: &str) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM calendar_definitions WHERE calendar_id = ?1 AND managed_by != 'dsl'",
            params![calendar_id],
        )
        .map_err(map_err)?;
        Ok(())
    }
}

// ─── ExecutionLogStore ───

impl ExecutionLogStore for SqliteStore {
    fn append_log(&self, entry: &ExecutionLogEntry) -> Result<(), StoreError> {
        let conn = self.lock();
        let next = next_seq_for_execution(&conn, entry.execution_id)?;
        insert_log_with(&conn, entry, next)
    }

    fn append_logs_batch(&self, entries: &[ExecutionLogEntry]) -> Result<(), StoreError> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock();
        // Group by execution_id so each group gets a contiguous seq range.
        // In practice every entry in a single batch shares one execution_id
        // (push_log_events is per-execution), but be defensive.
        let mut next_seq_by_exec: std::collections::HashMap<Uuid, i64> =
            std::collections::HashMap::new();

        let tx = conn.transaction().map_err(map_err)?;
        for entry in entries {
            let next = match next_seq_by_exec.get(&entry.execution_id).copied() {
                Some(n) => n,
                None => next_seq_for_execution(&tx, entry.execution_id)?,
            };
            insert_log_with(&tx, entry, next)?;
            next_seq_by_exec.insert(entry.execution_id, next + 1);
        }
        tx.commit().map_err(map_err)?;
        Ok(())
    }

    fn read_logs(
        &self,
        execution_id: Uuid,
        limit: u32,
    ) -> Result<Vec<ExecutionLogEntry>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT id, execution_id, timestamp, level, message, fields, seq \
             FROM execution_logs WHERE execution_id = ?1 \
             ORDER BY timestamp ASC, seq ASC LIMIT ?2",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![execution_id.to_string(), limit], |row| {
                let fields_str: String = row.get(5)?;
                Ok(ExecutionLogEntry {
                    id: uuid_col(row, 0)?,
                    execution_id: uuid_col(row, 1)?,
                    timestamp: dt_col(row, 2)?,
                    level: row.get(3)?,
                    message: row.get(4)?,
                    fields: serde_json::from_str(&fields_str).unwrap_or_default(),
                    seq: row.get(6)?,
                })
            })
            .map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }
}

fn next_seq_for_execution(
    conn: &rusqlite::Connection,
    execution_id: Uuid,
) -> Result<i64, StoreError> {
    let max: Option<i64> = conn
        .query_row(
            "SELECT MAX(seq) FROM execution_logs WHERE execution_id = ?1",
            params![execution_id.to_string()],
            |row| row.get(0),
        )
        .map_err(map_err)?;
    Ok(max.map(|m| m + 1).unwrap_or(0))
}

fn insert_log_with(
    conn: &rusqlite::Connection,
    entry: &ExecutionLogEntry,
    seq: i64,
) -> Result<(), StoreError> {
    let fields = serde_json::to_string(&entry.fields).unwrap_or_default();
    conn.execute(
        "INSERT INTO execution_logs (id, execution_id, timestamp, level, message, fields, seq) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            entry.id.to_string(),
            entry.execution_id.to_string(),
            dt_to_sql(&entry.timestamp),
            entry.level,
            entry.message,
            fields,
            seq,
        ],
    )
    .map_err(map_err)?;
    Ok(())
}

// ─── DslAdoptionStore ───

impl DslAdoptionStore for SqliteStore {
    fn insert_adoption(&self, adoption: &DslAdoption) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO dsl_adoptions (resource_type, resource_key, adopted_at, adopted_by)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(resource_type, resource_key) DO UPDATE SET
                adopted_at = excluded.adopted_at,
                adopted_by = excluded.adopted_by",
            params![
                adoption.resource_type,
                adoption.resource_key,
                dt_to_sql(&adoption.adopted_at),
                adoption.adopted_by,
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn delete_adoption(&self, resource_type: &str, resource_key: &str) -> Result<bool, StoreError> {
        let conn = self.lock();
        let n = conn
            .execute(
                "DELETE FROM dsl_adoptions WHERE resource_type = ?1 AND resource_key = ?2",
                params![resource_type, resource_key],
            )
            .map_err(map_err)?;
        Ok(n > 0)
    }

    fn is_adopted(&self, resource_type: &str, resource_key: &str) -> Result<bool, StoreError> {
        let conn = self.lock();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM dsl_adoptions WHERE resource_type = ?1 AND resource_key = ?2",
                params![resource_type, resource_key],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(n > 0)
    }

    fn list_adoptions(&self, resource_type: &str) -> Result<Vec<DslAdoption>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT resource_type, resource_key, adopted_at, adopted_by
                 FROM dsl_adoptions WHERE resource_type = ?1 ORDER BY resource_key",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![resource_type], |row| {
                Ok(DslAdoption {
                    resource_type: row.get(0)?,
                    resource_key: row.get(1)?,
                    adopted_at: dt_col(row, 2)?,
                    adopted_by: row.get(3)?,
                })
            })
            .map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }
}

impl AlertStore for SqliteStore {
    fn record_alert_delivery(&self, d: &AlertDelivery) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT OR IGNORE INTO alert_deliveries
                (delivery_id, rule_name, channel_name, job_key, execution_id,
                 state, error, fired_at, delivered_at, kind)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                d.delivery_id,
                d.rule_name,
                d.channel_name,
                d.job_key,
                d.execution_id,
                d.state.as_str(),
                d.error,
                dt_to_sql(&d.fired_at),
                opt_dt_to_sql(&d.delivered_at),
                d.kind.as_str(),
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn list_alert_deliveries(
        &self,
        filter: &AlertDeliveryFilter,
    ) -> Result<Vec<AlertDelivery>, StoreError> {
        let conn = self.lock();
        let mut sql = String::from(
            "SELECT delivery_id, rule_name, channel_name, job_key, execution_id,
                    state, error, fired_at, delivered_at, kind
             FROM alert_deliveries WHERE 1=1",
        );
        let mut params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(ref jk) = filter.job_key {
            sql.push_str(" AND job_key = ?");
            params.push(Box::new(jk.clone()));
        }
        if let Some(ref rn) = filter.rule_name {
            sql.push_str(" AND rule_name = ?");
            params.push(Box::new(rn.clone()));
        }
        if let Some(since) = filter.since {
            sql.push_str(" AND fired_at >= ?");
            params.push(Box::new(dt_to_sql(&since)));
        }
        if let Some(until) = filter.until {
            match &filter.until_id {
                // Keyset cursor, as in `list_executions` (S-8).
                Some(id) => {
                    sql.push_str(" AND (fired_at < ? OR (fired_at = ? AND delivery_id < ?))");
                    params.push(Box::new(dt_to_sql(&until)));
                    params.push(Box::new(dt_to_sql(&until)));
                    params.push(Box::new(id.clone()));
                }
                None => {
                    sql.push_str(" AND fired_at <= ?");
                    params.push(Box::new(dt_to_sql(&until)));
                }
            }
        }
        sql.push_str(" ORDER BY fired_at DESC, delivery_id DESC");
        let limit = filter.limit.unwrap_or(200).min(MAX_PAGE_LIMIT);
        sql.push_str(&format!(" LIMIT {limit}"));

        let mut stmt = conn.prepare(&sql).map_err(map_err)?;
        let param_refs: Vec<&dyn rusqlite::ToSql> = params.iter().map(|b| b.as_ref()).collect();
        let rows = stmt
            .query_map(param_refs.as_slice(), row_to_alert_delivery)
            .map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn last_alert_fire_at(
        &self,
        rule_name: &str,
        job_key: &str,
    ) -> Result<Option<DateTime<Utc>>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT fired_at FROM alert_deliveries
                 WHERE rule_name = ?1 AND job_key = ?2
                   AND kind = 'alert' AND state <> 'acknowledged'
                   AND fired_at > COALESCE(
                       (SELECT MAX(fired_at) FROM alert_deliveries
                        WHERE job_key = ?2 AND kind = 'recovery'), '')
                 ORDER BY fired_at DESC LIMIT 1",
            )
            .map_err(map_err)?;
        stmt.query_row(params![rule_name, job_key], |row| dt_col(row, 0))
            .optional()
            .map_err(map_err)
    }

    fn get_alert_delivery(&self, delivery_id: &str) -> Result<Option<AlertDelivery>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT delivery_id, rule_name, channel_name, job_key, execution_id,
                        state, error, fired_at, delivered_at, kind
                 FROM alert_deliveries WHERE delivery_id = ?1",
            )
            .map_err(map_err)?;
        stmt.query_row(params![delivery_id], row_to_alert_delivery)
            .optional()
            .map_err(map_err)
    }

    fn upsert_alert_rule_override(&self, ov: &AlertRuleOverride) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO alert_rule_overrides
                (rule_name, enabled, snooze_until, throttle_secs,
                 note, set_by_user_id, set_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(rule_name) DO UPDATE SET
                enabled        = excluded.enabled,
                snooze_until   = excluded.snooze_until,
                throttle_secs  = excluded.throttle_secs,
                note           = excluded.note,
                set_by_user_id = excluded.set_by_user_id,
                set_at         = excluded.set_at,
                expires_at     = excluded.expires_at",
            params![
                ov.rule_name,
                ov.enabled,
                opt_dt_to_sql(&ov.snooze_until),
                ov.throttle_secs.map(|s| s as i64),
                ov.note,
                ov.set_by_user_id,
                dt_to_sql(&ov.set_at),
                opt_dt_to_sql(&ov.expires_at),
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn get_alert_rule_override(
        &self,
        rule_name: &str,
    ) -> Result<Option<AlertRuleOverride>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT rule_name, enabled, snooze_until, throttle_secs,
                        note, set_by_user_id, set_at, expires_at
                 FROM alert_rule_overrides WHERE rule_name = ?1",
            )
            .map_err(map_err)?;
        stmt.query_row(params![rule_name], row_to_alert_rule_override)
            .optional()
            .map_err(map_err)
    }

    fn list_alert_rule_overrides(&self) -> Result<Vec<AlertRuleOverride>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT rule_name, enabled, snooze_until, throttle_secs,
                        note, set_by_user_id, set_at, expires_at
                 FROM alert_rule_overrides ORDER BY set_at DESC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], row_to_alert_rule_override)
            .map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn delete_alert_rule_override(&self, rule_name: &str) -> Result<bool, StoreError> {
        let conn = self.lock();
        let n = conn
            .execute(
                "DELETE FROM alert_rule_overrides WHERE rule_name = ?1",
                params![rule_name],
            )
            .map_err(map_err)?;
        Ok(n > 0)
    }

    fn delete_expired_alert_rule_overrides(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError> {
        let conn = self.lock();
        let now_sql = dt_to_sql(&now);
        let cleared = {
            let mut stmt = conn
                .prepare(
                    "SELECT rule_name FROM alert_rule_overrides
                     WHERE expires_at IS NOT NULL AND expires_at <= ?1",
                )
                .map_err(map_err)?;
            let rows = stmt
                .query_map(params![now_sql], |row| row.get::<_, String>(0))
                .map_err(map_err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(map_err)?
        };
        if !cleared.is_empty() {
            conn.execute(
                "DELETE FROM alert_rule_overrides
                 WHERE expires_at IS NOT NULL AND expires_at <= ?1",
                params![now_sql],
            )
            .map_err(map_err)?;
        }
        Ok(cleared)
    }

    fn prune_alert_rule_overrides(
        &self,
        valid_rule_names: &[String],
    ) -> Result<Vec<String>, StoreError> {
        let conn = self.lock();
        let existing = {
            let mut stmt = conn
                .prepare("SELECT rule_name FROM alert_rule_overrides")
                .map_err(map_err)?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(map_err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(map_err)?
        };
        let valid: std::collections::HashSet<&str> =
            valid_rule_names.iter().map(String::as_str).collect();
        let orphans: Vec<String> = existing
            .into_iter()
            .filter(|name| !valid.contains(name.as_str()))
            .collect();
        for name in &orphans {
            conn.execute(
                "DELETE FROM alert_rule_overrides WHERE rule_name = ?1",
                params![name],
            )
            .map_err(map_err)?;
        }
        Ok(orphans)
    }

    fn upsert_job_alert_ack(&self, ack: &JobAlertAck) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            &format!(
                "INSERT OR REPLACE INTO job_alert_acks ({JOB_ALERT_ACK_COLUMNS})
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"
            ),
            params![
                ack.job_key,
                ack.note,
                ack.acked_by,
                ack.acked_by_name,
                dt_to_sql(&ack.acked_at),
                dt_to_sql(&ack.expires_at),
                ack.suppressed_count as i64,
                ack.last_execution_id,
                ack.last_error,
                opt_dt_to_sql(&ack.last_suppressed_at),
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn get_job_alert_ack(&self, job_key: &str) -> Result<Option<JobAlertAck>, StoreError> {
        let conn = self.lock();
        conn.query_row(
            &format!("SELECT {JOB_ALERT_ACK_COLUMNS} FROM job_alert_acks WHERE job_key = ?1"),
            params![job_key],
            row_to_job_alert_ack,
        )
        .optional()
        .map_err(map_err)
    }

    fn list_job_alert_acks(&self) -> Result<Vec<JobAlertAck>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {JOB_ALERT_ACK_COLUMNS} FROM job_alert_acks ORDER BY acked_at DESC"
            ))
            .map_err(map_err)?;
        let rows = stmt.query_map([], row_to_job_alert_ack).map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn take_job_alert_ack(&self, job_key: &str) -> Result<Option<JobAlertAck>, StoreError> {
        // Read and delete under the one connection lock, so a concurrent
        // take cannot see the row as well.
        let conn = self.lock();
        let ack = conn
            .query_row(
                &format!("SELECT {JOB_ALERT_ACK_COLUMNS} FROM job_alert_acks WHERE job_key = ?1"),
                params![job_key],
                row_to_job_alert_ack,
            )
            .optional()
            .map_err(map_err)?;
        if ack.is_some() {
            conn.execute(
                "DELETE FROM job_alert_acks WHERE job_key = ?1",
                params![job_key],
            )
            .map_err(map_err)?;
        }
        Ok(ack)
    }

    fn record_job_alert_ack_suppression(
        &self,
        job_key: &str,
        execution_id: &str,
        error: &str,
        at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE job_alert_acks SET
                suppressed_count = suppressed_count
                    + CASE WHEN last_execution_id IS ?2 THEN 0 ELSE 1 END,
                last_execution_id = ?2,
                last_error = ?3,
                last_suppressed_at = ?4
             WHERE job_key = ?1",
            params![job_key, execution_id, error, dt_to_sql(&at)],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn take_expired_job_alert_acks(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<JobAlertAck>, StoreError> {
        let conn = self.lock();
        let now_sql = dt_to_sql(&now);
        let expired = {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {JOB_ALERT_ACK_COLUMNS} FROM job_alert_acks WHERE expires_at <= ?1"
                ))
                .map_err(map_err)?;
            let rows = stmt
                .query_map(params![now_sql], row_to_job_alert_ack)
                .map_err(map_err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(map_err)?
        };
        for ack in &expired {
            conn.execute(
                "DELETE FROM job_alert_acks WHERE job_key = ?1",
                params![ack.job_key],
            )
            .map_err(map_err)?;
        }
        Ok(expired)
    }

    fn record_job_failure(
        &self,
        job_key: &str,
        execution_id: &str,
        error: &str,
        at: DateTime<Utc>,
    ) -> Result<JobFailureStreak, StoreError> {
        let conn = self.lock();
        let at_sql = dt_to_sql(&at);
        conn.execute(
            "INSERT INTO job_failure_streaks
                (job_key, consecutive, since, last_execution_id, last_error, last_failed_at)
             VALUES (?1, 1, ?2, ?3, ?4, ?2)
             ON CONFLICT(job_key) DO UPDATE SET
                consecutive       = consecutive + 1,
                last_execution_id = excluded.last_execution_id,
                last_error        = excluded.last_error,
                last_failed_at    = excluded.last_failed_at",
            params![job_key, at_sql, execution_id, error],
        )
        .map_err(map_err)?;
        conn.query_row(
            &format!(
                "SELECT {JOB_FAILURE_STREAK_COLUMNS} FROM job_failure_streaks WHERE job_key = ?1"
            ),
            params![job_key],
            row_to_job_failure_streak,
        )
        .map_err(map_err)
    }

    fn take_job_failure_streak(
        &self,
        job_key: &str,
    ) -> Result<Option<JobFailureStreak>, StoreError> {
        // Read and delete under the one connection lock, so a concurrent
        // take cannot see the row as well.
        let conn = self.lock();
        let streak = conn
            .query_row(
                &format!(
                    "SELECT {JOB_FAILURE_STREAK_COLUMNS} FROM job_failure_streaks \
                     WHERE job_key = ?1"
                ),
                params![job_key],
                row_to_job_failure_streak,
            )
            .optional()
            .map_err(map_err)?;
        if streak.is_some() {
            conn.execute(
                "DELETE FROM job_failure_streaks WHERE job_key = ?1",
                params![job_key],
            )
            .map_err(map_err)?;
        }
        Ok(streak)
    }
}

impl MaintenanceStore for SqliteStore {
    fn get_maintenance(&self) -> Result<MaintenanceState, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT manual_active, window_start, window_end, note, updated_by, updated_at,
                        active_since
                 FROM maintenance WHERE id = 1",
            )
            .map_err(map_err)?;
        stmt.query_row([], row_to_maintenance)
            .optional()
            .map_err(map_err)
            .map(Option::unwrap_or_default)
    }

    fn set_maintenance(&self, state: &MaintenanceState) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO maintenance
                (id, manual_active, window_start, window_end, note, updated_by, updated_at,
                 active_since)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                manual_active = excluded.manual_active,
                window_start  = excluded.window_start,
                window_end    = excluded.window_end,
                note          = excluded.note,
                updated_by    = excluded.updated_by,
                updated_at    = excluded.updated_at,
                active_since  = excluded.active_since",
            params![
                state.manual_active,
                opt_dt_to_sql(&state.window_start),
                opt_dt_to_sql(&state.window_end),
                state.note,
                state.updated_by,
                opt_dt_to_sql(&state.updated_at),
                opt_dt_to_sql(&state.active_since),
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }
}

impl NoteStore for SqliteStore {
    fn create_note(&self, note: &JobNote) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO job_notes
                (id, job_key, execution_id, kind, body, author_id, author_name, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                note.id.to_string(),
                note.job_key,
                note.execution_id.map(|id| id.to_string()),
                note.kind.as_str(),
                note.body,
                note.author_id,
                note.author_name,
                dt_to_sql(&note.created_at),
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn get_note(&self, id: Uuid) -> Result<Option<JobNote>, StoreError> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id, job_key, execution_id, kind, body, author_id, author_name, created_at
             FROM job_notes WHERE id = ?1",
            params![id.to_string()],
            row_to_job_note,
        )
        .optional()
        .map_err(map_err)
    }

    fn list_notes(&self, filter: &NoteFilter) -> Result<Vec<JobNote>, StoreError> {
        let conn = self.lock();
        let mut sql = String::from(
            "SELECT id, job_key, execution_id, kind, body, author_id, author_name, created_at
             FROM job_notes WHERE 1=1",
        );
        let mut param_values: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();
        if let Some(ref jk) = filter.job_key {
            param_values.push(Box::new(jk.clone()));
            sql.push_str(&format!(" AND job_key = ?{}", param_values.len()));
        }
        if !filter.execution_ids.is_empty() {
            let mut marks = Vec::with_capacity(filter.execution_ids.len());
            for id in &filter.execution_ids {
                param_values.push(Box::new(id.to_string()));
                marks.push(format!("?{}", param_values.len()));
            }
            sql.push_str(&format!(" AND execution_id IN ({})", marks.join(", ")));
        }
        sql.push_str(" ORDER BY created_at DESC, id DESC");
        param_values.push(Box::new(filter.limit.unwrap_or(100).min(MAX_PAGE_LIMIT)));
        sql.push_str(&format!(" LIMIT ?{}", param_values.len()));

        let mut stmt = conn.prepare(&sql).map_err(map_err)?;
        let rows = stmt
            .query_map(
                params_from_iter(param_values.iter().map(|p| p.as_ref())),
                row_to_job_note,
            )
            .map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn delete_note(&self, id: Uuid) -> Result<bool, StoreError> {
        let conn = self.lock();
        let removed = conn
            .execute(
                "DELETE FROM job_notes WHERE id = ?1",
                params![id.to_string()],
            )
            .map_err(map_err)?;
        Ok(removed > 0)
    }

    fn list_note_threads(&self, query: &NoteThreadQuery) -> Result<NoteThreadPage, StoreError> {
        // One lock for all four reads: `latest_note_at` must not name a note
        // written after the page was read.
        let conn = self.lock();

        // Grouping on (job_key, execution_id) puts every note that names no
        // run into one group per job — the job's own thread. The comparisons
        // are on RFC3339 text, which orders like time because every value is
        // written by `dt_to_sql`, the bound one included.
        let mut stmt = conn
            .prepare(
                "SELECT job_key, execution_id, last_note_at, note_count, mine, unread
                 FROM (
                     SELECT job_key, execution_id,
                            MAX(created_at) AS last_note_at,
                            COUNT(*) AS note_count,
                            MAX(author_id = ?1) AS mine,
                            MAX(author_id <> ?1 AND (?2 IS NULL OR created_at > ?2)) AS unread
                     FROM job_notes
                     GROUP BY job_key, execution_id
                 )
                 WHERE (?3 = 0 OR mine = 1) AND (?4 = 0 OR unread = 1)
                 ORDER BY last_note_at DESC, job_key ASC, execution_id ASC NULLS FIRST
                 LIMIT ?5",
            )
            .map_err(map_err)?;
        let mut threads = stmt
            .query_map(
                params![
                    query.reader_id,
                    opt_dt_to_sql(&query.seen_at),
                    query.mine_only,
                    query.unread_only,
                    query.limit,
                ],
                |row| {
                    let execution_id: Option<String> = row.get(1)?;
                    Ok(NoteThread {
                        job_key: row.get(0)?,
                        execution_id: execution_id.and_then(|id| Uuid::parse_str(&id).ok()),
                        execution: None,
                        last_note_at: dt_col(row, 2)?,
                        note_count: row.get::<_, i64>(3)?.max(0) as u64,
                        mine: row.get(4)?,
                        unread: row.get(5)?,
                        notes: Vec::new(),
                    })
                },
            )
            .map_err(map_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_err)?;
        drop(stmt);

        if !threads.is_empty() {
            let keys = note_threads::thread_keys(&threads);
            let notes = thread_notes(&conn, &keys, query.notes_per_thread.max(1))?;
            let runs = executions_by_id(&conn, &keys.run_ids)?;
            note_threads::fill(&mut threads, notes, runs);
        }

        let latest: Option<String> = conn
            .query_row("SELECT MAX(created_at) FROM job_notes", [], |r| r.get(0))
            .map_err(map_err)?;
        Ok(NoteThreadPage {
            threads,
            latest_note_at: parse_opt_dt(0, latest).map_err(map_err)?,
        })
    }

    fn count_unread_note_threads(
        &self,
        reader_id: &str,
        seen_at: Option<DateTime<Utc>>,
    ) -> Result<u64, StoreError> {
        let conn = self.lock();
        // Two fixed statements rather than one with `?2 IS NULL OR …`: the
        // planner cannot use the created_at index (migration 033) for a range
        // that may not be there, and this count is polled by every dashboard.
        let count: i64 = match seen_at {
            Some(seen_at) => conn.query_row(
                "SELECT COUNT(*) FROM (
                     SELECT 1 FROM job_notes
                     WHERE created_at > ?2 AND author_id <> ?1
                     GROUP BY job_key, execution_id)",
                params![reader_id, dt_to_sql(&seen_at)],
                |r| r.get(0),
            ),
            None => conn.query_row(
                "SELECT COUNT(*) FROM (
                     SELECT 1 FROM job_notes
                     WHERE author_id <> ?1
                     GROUP BY job_key, execution_id)",
                params![reader_id],
                |r| r.get(0),
            ),
        }
        .map_err(map_err)?;
        Ok(count.max(0) as u64)
    }

    fn get_notes_seen(&self, user_id: &str) -> Result<Option<DateTime<Utc>>, StoreError> {
        let conn = self.lock();
        notes_seen(&conn, user_id)
    }

    fn advance_notes_seen(
        &self,
        user_id: &str,
        at: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, StoreError> {
        let conn = self.lock();
        // `MAX` on the text is `MAX` on the instant: both sides come from
        // `dt_to_sql`, which always writes `+00:00` and 0, 3, 6 or 9 fraction
        // digits, and `+` sorts below `.` and below every digit — so a shorter
        // fraction compares as the smaller time, as it is.
        conn.execute(
            "INSERT INTO user_notes_seen (user_id, seen_at) VALUES (?1, ?2)
             ON CONFLICT (user_id) DO UPDATE
                 SET seen_at = MAX(user_notes_seen.seen_at, excluded.seen_at)",
            params![user_id, dt_to_sql(&at)],
        )
        .map_err(map_err)?;
        notes_seen(&conn, user_id)?
            .ok_or_else(|| StoreError::Database("notes-seen marker vanished".to_string()))
    }
}

/// The newest `per_thread` notes of each thread named by `keys`, newest first.
fn thread_notes(
    conn: &Connection,
    keys: &note_threads::ThreadKeys,
    per_thread: u32,
) -> Result<Vec<JobNote>, StoreError> {
    let mut param_values: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();
    let mut alternatives = Vec::new();
    if !keys.run_ids.is_empty() {
        let mut marks = Vec::with_capacity(keys.run_ids.len());
        for id in &keys.run_ids {
            param_values.push(Box::new(id.to_string()));
            marks.push(format!("?{}", param_values.len()));
        }
        alternatives.push(format!("execution_id IN ({})", marks.join(", ")));
    }
    if !keys.job_keys.is_empty() {
        let mut marks = Vec::with_capacity(keys.job_keys.len());
        for key in &keys.job_keys {
            param_values.push(Box::new(key.clone()));
            marks.push(format!("?{}", param_values.len()));
        }
        alternatives.push(format!(
            "(execution_id IS NULL AND job_key IN ({}))",
            marks.join(", ")
        ));
    }
    if alternatives.is_empty() {
        return Ok(Vec::new());
    }
    param_values.push(Box::new(per_thread));
    let sql = format!(
        "SELECT id, job_key, execution_id, kind, body, author_id, author_name, created_at
         FROM (
             SELECT id, job_key, execution_id, kind, body, author_id, author_name, created_at,
                    ROW_NUMBER() OVER (PARTITION BY job_key, execution_id
                                       ORDER BY created_at DESC, id DESC) AS rn
             FROM job_notes
             WHERE {}
         )
         WHERE rn <= ?{}
         ORDER BY created_at DESC, id DESC",
        alternatives.join(" OR "),
        param_values.len()
    );
    let mut stmt = conn.prepare(&sql).map_err(map_err)?;
    let rows = stmt
        .query_map(
            params_from_iter(param_values.iter().map(|p| p.as_ref())),
            row_to_job_note,
        )
        .map_err(map_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
}

/// The runs among `ids` that still exist, in no particular order.
fn executions_by_id(conn: &Connection, ids: &[Uuid]) -> Result<Vec<Execution>, StoreError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let marks: Vec<String> = (1..=ids.len()).map(|n| format!("?{n}")).collect();
    let sql = format!(
        "SELECT id, job_key, fire_at, attempt, state, runner_id, claimed_at, started_at, completed_at, duration_ms, error, dead_reason, metadata, created_at, idempotency_key, scheduled_for
         FROM executions WHERE id IN ({})",
        marks.join(", ")
    );
    let mut stmt = conn.prepare(&sql).map_err(map_err)?;
    let rows = stmt
        .query_map(
            params_from_iter(ids.iter().map(|id| id.to_string())),
            row_to_execution,
        )
        .map_err(map_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
}

fn notes_seen(conn: &Connection, user_id: &str) -> Result<Option<DateTime<Utc>>, StoreError> {
    let seen: Option<String> = conn
        .query_row(
            "SELECT seen_at FROM user_notes_seen WHERE user_id = ?1",
            params![user_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_err)?;
    parse_opt_dt(0, seen).map_err(map_err)
}

impl FavoriteStore for SqliteStore {
    fn list_favorites(&self, user_id: &str) -> Result<Vec<String>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT job_key FROM user_favorite_jobs WHERE user_id = ?1 ORDER BY job_key")
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![user_id], |r| r.get(0))
            .map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    fn add_favorite(
        &self,
        user_id: &str,
        job_key: &str,
        at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO user_favorite_jobs (user_id, job_key, created_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT (user_id, job_key) DO NOTHING",
            params![user_id, job_key, dt_to_sql(&at)],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn remove_favorite(&self, user_id: &str, job_key: &str) -> Result<bool, StoreError> {
        let conn = self.lock();
        let removed = conn
            .execute(
                "DELETE FROM user_favorite_jobs WHERE user_id = ?1 AND job_key = ?2",
                params![user_id, job_key],
            )
            .map_err(map_err)?;
        Ok(removed > 0)
    }
}

impl Store for SqliteStore {}

// ─── Row mappers ───

fn row_to_execution(row: &rusqlite::Row<'_>) -> Result<Execution, rusqlite::Error> {
    let metadata_str: String = row.get(12)?;
    let fire_at = dt_col(row, 2)?;
    Ok(Execution {
        id: uuid_col(row, 0)?,
        job_key: row.get(1)?,
        fire_at,
        // NULL for rows written before migration 022 (or by an older binary
        // running against a migrated DB) — fall back to fire_at.
        scheduled_for: opt_dt_col(row, 15)?.unwrap_or(fire_at),
        attempt: row.get::<_, u32>(3)?,
        state: parse_execution_state(&row.get::<_, String>(4)?),
        runner_id: row.get(5)?,
        claimed_at: opt_dt_col(row, 6)?,
        started_at: opt_dt_col(row, 7)?,
        completed_at: opt_dt_col(row, 8)?,
        duration_ms: row.get(9)?,
        error: row.get(10)?,
        dead_reason: row.get(11)?,
        idempotency_key: row.get(14)?,
        metadata: serde_json::from_str(&metadata_str).unwrap_or_default(),
        created_at: dt_col(row, 13)?,
    })
}

fn row_to_runner(row: &rusqlite::Row<'_>) -> Result<Runner, rusqlite::Error> {
    let caps_str: String = row.get(1)?;
    let inflight_str: String = row.get(4)?;
    Ok(Runner {
        runner_id: row.get(0)?,
        capabilities: serde_json::from_str(&caps_str).unwrap_or_default(),
        max_inflight: row.get::<_, u32>(2)?,
        last_poll_at: dt_col(row, 3)?,
        inflight: serde_json::from_str(&inflight_str).unwrap_or_default(),
        status: parse_runner_status(&row.get::<_, String>(5)?),
        registered_at: dt_col(row, 6)?,
    })
}

fn row_to_dead_letter(row: &rusqlite::Row<'_>) -> Result<DeadLetter, rusqlite::Error> {
    let metadata_str: String = row.get(7)?;
    let fire_at = dt_col(row, 3)?;
    Ok(DeadLetter {
        id: uuid_col(row, 0)?,
        execution_id: uuid_col(row, 1)?,
        job_key: row.get(2)?,
        fire_at,
        // NULL for rows written before migration 022 — fall back to fire_at.
        scheduled_for: opt_dt_col(row, 10)?.unwrap_or(fire_at),
        attempt: row.get::<_, u32>(4)?,
        error: row.get(5)?,
        dead_reason: row.get(6)?,
        metadata: serde_json::from_str(&metadata_str).unwrap_or_default(),
        created_at: dt_col(row, 8)?,
        expires_at: opt_dt_col(row, 9)?,
    })
}

fn row_to_job_note(row: &rusqlite::Row<'_>) -> Result<JobNote, rusqlite::Error> {
    let execution_id: Option<String> = row.get(2)?;
    let kind: String = row.get(3)?;
    Ok(JobNote {
        id: uuid_col(row, 0)?,
        job_key: row.get(1)?,
        execution_id: execution_id.and_then(|id| Uuid::parse_str(&id).ok()),
        // The CHECK constraint keeps anything else out of the table.
        kind: NoteKind::parse(&kind).unwrap_or(NoteKind::Note),
        body: row.get(4)?,
        author_id: row.get(5)?,
        author_name: row.get(6)?,
        created_at: dt_col(row, 7)?,
    })
}

fn row_to_alert_delivery(row: &rusqlite::Row<'_>) -> Result<AlertDelivery, rusqlite::Error> {
    let state_str: String = row.get(5)?;
    let state = AlertDeliveryState::parse_db(&state_str).unwrap_or(AlertDeliveryState::Failed);
    Ok(AlertDelivery {
        delivery_id: row.get(0)?,
        rule_name: row.get(1)?,
        channel_name: row.get(2)?,
        job_key: row.get(3)?,
        execution_id: row.get(4)?,
        state,
        error: row.get(6)?,
        fired_at: dt_col(row, 7)?,
        delivered_at: opt_dt_col(row, 8)?,
        kind: AlertDeliveryKind::parse_db(&row.get::<_, String>(9)?),
    })
}

const JOB_FAILURE_STREAK_COLUMNS: &str =
    "job_key, consecutive, since, last_execution_id, last_error, last_failed_at";

fn row_to_job_failure_streak(row: &rusqlite::Row<'_>) -> Result<JobFailureStreak, rusqlite::Error> {
    Ok(JobFailureStreak {
        job_key: row.get(0)?,
        consecutive: row.get::<_, i64>(1)?.max(0) as u32,
        since: dt_col(row, 2)?,
        last_execution_id: row.get(3)?,
        last_error: row.get(4)?,
        last_failed_at: dt_col(row, 5)?,
    })
}

const JOB_ALERT_ACK_COLUMNS: &str = "job_key, note, acked_by, acked_by_name, acked_at, expires_at,
     suppressed_count, last_execution_id, last_error, last_suppressed_at";

fn row_to_job_alert_ack(row: &rusqlite::Row<'_>) -> Result<JobAlertAck, rusqlite::Error> {
    Ok(JobAlertAck {
        job_key: row.get(0)?,
        note: row.get(1)?,
        acked_by: row.get(2)?,
        acked_by_name: row.get(3)?,
        acked_at: dt_col(row, 4)?,
        expires_at: dt_col(row, 5)?,
        suppressed_count: row.get::<_, i64>(6)?.max(0) as u32,
        last_execution_id: row.get(7)?,
        last_error: row.get(8)?,
        last_suppressed_at: opt_dt_col(row, 9)?,
    })
}

fn row_to_alert_rule_override(
    row: &rusqlite::Row<'_>,
) -> Result<AlertRuleOverride, rusqlite::Error> {
    Ok(AlertRuleOverride {
        rule_name: row.get(0)?,
        enabled: row.get(1)?,
        snooze_until: opt_dt_col(row, 2)?,
        throttle_secs: row.get::<_, Option<i64>>(3)?.map(|s| s as u64),
        note: row.get(4)?,
        set_by_user_id: row.get(5)?,
        set_at: dt_col(row, 6)?,
        expires_at: opt_dt_col(row, 7)?,
    })
}

fn row_to_maintenance(row: &rusqlite::Row<'_>) -> Result<MaintenanceState, rusqlite::Error> {
    Ok(MaintenanceState {
        manual_active: row.get(0)?,
        window_start: opt_dt_col(row, 1)?,
        window_end: opt_dt_col(row, 2)?,
        note: row.get(3)?,
        updated_by: row.get(4)?,
        updated_at: opt_dt_col(row, 5)?,
        active_since: opt_dt_col(row, 6)?,
    })
}

fn row_to_trigger_def(row: &rusqlite::Row<'_>) -> Result<TriggerDefinition, rusqlite::Error> {
    Ok(TriggerDefinition {
        trigger_id: row.get(0)?,
        job_key: row.get(1)?,
        cron_expression: row.get(2)?,
        timezone: row.get(3)?,
        calendar: row.get(4)?,
        window: row.get(5)?,
        not_before: opt_dt_col(row, 6)?,
        not_after: opt_dt_col(row, 7)?,
        enabled: row.get::<_, bool>(8)?,
        managed_by: row.get(9)?,
        created_at: dt_col(row, 10)?,
        updated_at: dt_col(row, 11)?,
    })
}

// ─── Reusable insert/upsert helpers ───
//
// These take `&rusqlite::Connection` so the same SQL works against either a
// plain pooled connection (single-statement methods) or a transaction (the
// atomic scheduler-tick method, where `&Transaction` derefs to `&Connection`).

/// The single SQLite insert path for executions, behind both
/// `create_execution` and `create_execution_and_advance_job_state`.
///
/// `concurrency_group` is derived here from the execution's own metadata
/// rather than passed in by callers (issue #546). That is what makes the
/// group hold on every fire path — scheduler fire, manual trigger, retry
/// chain, MCP tools, API — without a single call site knowing about it, and
/// it guarantees the row that *blocks* on a group is the row that *counts*
/// toward it.
fn insert_execution_with(conn: &rusqlite::Connection, exec: &Execution) -> Result<(), StoreError> {
    let metadata = serde_json::to_string(&exec.metadata).unwrap_or_default();
    let concurrency_group = crate::models::concurrency_group_of(exec);
    conn.execute(
        "INSERT INTO executions (id, job_key, fire_at, attempt, state, runner_id, claimed_at, started_at, completed_at, duration_ms, error, dead_reason, metadata, created_at, idempotency_key, scheduled_for, concurrency_group)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            exec.id.to_string(),
            exec.job_key,
            dt_to_sql(&exec.fire_at),
            exec.attempt,
            state_to_str(exec.state),
            exec.runner_id,
            opt_dt_to_sql(&exec.claimed_at),
            opt_dt_to_sql(&exec.started_at),
            opt_dt_to_sql(&exec.completed_at),
            exec.duration_ms,
            exec.error,
            exec.dead_reason,
            metadata,
            dt_to_sql(&exec.created_at),
            exec.idempotency_key,
            dt_to_sql(&exec.scheduled_for),
            concurrency_group,
        ],
    )
    .map_err(map_err)?;
    Ok(())
}

fn update_to_dead_with(
    conn: &rusqlite::Connection,
    id: Uuid,
    runner_id: Option<&str>,
    duration_ms: Option<i64>,
    error: Option<&str>,
    dead_reason: Option<&str>,
    now: DateTime<Utc>,
) -> Result<bool, StoreError> {
    let affected = conn
        .execute(
            "UPDATE executions SET state = 'dead', completed_at = ?1, duration_ms = ?2, error = ?3, dead_reason = ?4 WHERE id = ?5 AND state IN ('claimed', 'failed') AND (?6 IS NULL OR runner_id = ?6)",
            params![
                dt_to_sql(&now),
                duration_ms,
                error,
                dead_reason,
                id.to_string(),
                runner_id,
            ],
        )
        .map_err(map_err)?;
    Ok(affected > 0)
}

fn insert_dead_letter_with(conn: &rusqlite::Connection, dl: &DeadLetter) -> Result<(), StoreError> {
    let metadata = serde_json::to_string(&dl.metadata).unwrap();
    conn.execute(
        "INSERT INTO dead_letters (id, execution_id, job_key, fire_at, attempt, error, dead_reason, metadata, created_at, expires_at, scheduled_for)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            dl.id.to_string(),
            dl.execution_id.to_string(),
            dl.job_key,
            dt_to_sql(&dl.fire_at),
            dl.attempt,
            dl.error,
            dl.dead_reason,
            metadata,
            dt_to_sql(&dl.created_at),
            opt_dt_to_sql(&dl.expires_at),
            dt_to_sql(&dl.scheduled_for),
        ],
    )
    .map_err(map_err)?;
    Ok(())
}

fn upsert_job_state_with(conn: &rusqlite::Connection, state: &JobState) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO job_states (job_key, next_fire_at, last_fired_at, fire_count, status, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(job_key) DO UPDATE SET
           next_fire_at = excluded.next_fire_at,
           last_fired_at = excluded.last_fired_at,
           fire_count = excluded.fire_count,
           status = excluded.status,
           updated_at = excluded.updated_at",
        params![
            state.job_key,
            opt_dt_to_sql(&state.next_fire_at),
            opt_dt_to_sql(&state.last_fired_at),
            state.fire_count as i64,
            format!("{:?}", state.status).to_lowercase(),
            dt_to_sql(&state.updated_at),
        ],
    )
    .map_err(map_err)?;
    Ok(())
}

// ─── String conversions ───

/// The literal WHERE term of the partial index `idx_executions_job_key_inflight`
/// (migration 036) when every requested state lies inside it, else nothing.
///
/// Both planners use a partial index only when they can prove that the query
/// implies its predicate, and a bound `state IN (?2)` proves nothing. The
/// concurrency guard asks for `[Claimed]` on every poll under the queue lock;
/// without this term it walked the job's whole history through
/// `idx_executions_job_key` (review 2026-10-24, S-3).
pub(crate) fn inflight_index_term(states: &[ExecutionState]) -> &'static str {
    if states
        .iter()
        .all(|s| matches!(s, ExecutionState::Queued | ExecutionState::Claimed))
    {
        " AND state IN ('queued', 'claimed')"
    } else {
        ""
    }
}

fn state_to_str(state: ExecutionState) -> &'static str {
    match state {
        ExecutionState::Queued => "queued",
        ExecutionState::Claimed => "claimed",
        ExecutionState::Completed => "completed",
        ExecutionState::Failed => "failed",
        ExecutionState::Dead => "dead",
        ExecutionState::Cancelled => "cancelled",
    }
}

fn parse_execution_state(s: &str) -> ExecutionState {
    match s {
        "queued" => ExecutionState::Queued,
        "claimed" => ExecutionState::Claimed,
        "completed" => ExecutionState::Completed,
        "failed" => ExecutionState::Failed,
        "dead" => ExecutionState::Dead,
        "cancelled" => ExecutionState::Cancelled,
        _ => ExecutionState::Queued,
    }
}

fn parse_job_status(s: &str) -> JobStatus {
    match s {
        "active" => JobStatus::Active,
        "paused" => JobStatus::Paused,
        "disabled" => JobStatus::Disabled,
        "exhausted" => JobStatus::Exhausted,
        _ => JobStatus::Active,
    }
}

fn runner_status_to_str(status: RunnerStatus) -> &'static str {
    match status {
        RunnerStatus::Online => "online",
        RunnerStatus::Stale => "stale",
        RunnerStatus::Dead => "dead",
    }
}

fn parse_runner_status(s: &str) -> RunnerStatus {
    match s {
        "online" => RunnerStatus::Online,
        "stale" => RunnerStatus::Stale,
        "dead" => RunnerStatus::Dead,
        _ => RunnerStatus::Online,
    }
}

/// Extension trait for optional query results.
trait OptionalExt<T> {
    fn optional(self) -> Result<Option<T>, rusqlite::Error>;
}

impl<T> OptionalExt<T> for Result<T, rusqlite::Error> {
    fn optional(self) -> Result<Option<T>, rusqlite::Error> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn execution(job_key: &str) -> Execution {
        let at = Utc.with_ymd_and_hms(2026, 10, 1, 12, 0, 0).unwrap();
        Execution {
            id: Uuid::new_v4(),
            job_key: job_key.into(),
            fire_at: at,
            scheduled_for: at,
            attempt: 1,
            state: ExecutionState::Queued,
            runner_id: None,
            claimed_at: None,
            started_at: None,
            completed_at: None,
            duration_ms: None,
            error: None,
            dead_reason: None,
            idempotency_key: None,
            metadata: HashMap::new(),
            created_at: at,
        }
    }

    /// A row a human or a script wrote in `datetime('now')` form, or with a
    /// UUID that is not one, fails the call that reads it and nothing else
    /// (review 2026-10-24, S-5). It used to panic under the connection mutex,
    /// poison it, and take every later store call down with it.
    #[test]
    fn a_malformed_row_is_an_error_not_a_dead_store() {
        let store = SqliteStore::in_memory().unwrap();
        let bad = execution("ops:hand-edited");
        let good = execution("ops:fine");
        store.create_execution(&bad).unwrap();
        store.create_execution(&good).unwrap();
        store
            .lock()
            .execute(
                "UPDATE executions SET created_at = '2026-01-01 00:00:00' WHERE id = ?1",
                params![bad.id.to_string()],
            )
            .unwrap();

        let err = store.get_execution(bad.id).unwrap_err();
        assert!(
            err.to_string().contains("2026-01-01 00:00:00"),
            "the error names the offending value: {err}"
        );
        assert!(store.list_executions(&ExecutionFilter::default()).is_err());
        // The store is still alive for every row that is fine.
        assert_eq!(store.get_execution(good.id).unwrap().unwrap().id, good.id);

        let id = Uuid::new_v4();
        store.lock().execute(
            "INSERT INTO dead_letters (id, execution_id, job_key, fire_at, attempt, error, dead_reason, metadata, created_at)
             VALUES (?1, 'not-a-uuid', 'ops:hand-edited', '2026-10-01T12:00:00Z', 1, 'x', 'x', '{}', '2026-10-01T12:00:00Z')",
            params![id.to_string()],
        )
        .unwrap();
        assert!(store.get_dead_letter(id).is_err());
        assert!(store.list_job_states().is_ok());
    }

    /// A panic while the connection is held must not wedge the store.
    #[test]
    fn a_panic_under_the_lock_does_not_poison_the_store() {
        let store = SqliteStore::in_memory().unwrap();
        std::thread::scope(|s| {
            let joined = s
                .spawn(|| {
                    let _conn = store.lock();
                    panic!("boom while holding the connection");
                })
                .join();
            assert!(joined.is_err());
        });
        assert!(store.conn.is_poisoned());
        store.create_execution(&execution("ops:after")).unwrap();
        assert_eq!(
            store
                .list_executions(&ExecutionFilter::default())
                .unwrap()
                .len(),
            1
        );
    }
}
