//! Durable media ambiguity breaker ledger and attention queue integration.

use std::collections::HashMap;

use os_db::{
    DbError, OsDb,
    rusqlite::{Connection, ToSql, params, params_from_iter},
};

use super::{storage, write};
use crate::PoolError;
use crate::router::AmbiguousAlert;

// The report API carries no workspace or thread. Prefer the job's attribution.
// Only untracked jobs use this workspace, and only threadless jobs need an inbox thread.
const MEDIA_INBOX: &str = "os-pool:media-inbox";
const MEDIA_INBOX_TRACK_JSON: &str =
    r#"{"track":"native","pool_id":"pool_media_drivers","model":"system","reasoning_effort":null}"#;

// Leave room for the timestamp even on SQLite builds with a 999-variable limit.
pub(super) const ALERT_BATCH: usize = 500;

fn insert_alert(conn: &Connection, alert: &AmbiguousAlert) -> Result<(), DbError> {
    let (workspace, studio, thread): (String, String, Option<String>) = conn.query_row(
        "SELECT workspace_id, studio_id, thread_id FROM telemetry_media_jobs WHERE job_id=?1",
        [&alert.job_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let thread = match thread {
        Some(thread) => thread,
        None => {
            let thread = format!("os-pool:media-inbox:{workspace}");
            conn.execute(
                "INSERT INTO threads (id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, ?3, 'ceo', 'Media alerts', ?4, 'idle', ?5, ?5) ON CONFLICT(id) DO NOTHING",
                params![thread, workspace, studio, MEDIA_INBOX_TRACK_JSON, alert.created_at_ms],
            )?;
            thread
        }
    };
    conn.execute(
        "INSERT INTO attention_queue (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, 'ambiguous_alert', 3, ?5,
                 json_object('job_id', ?6, 'pool_id', ?7, 'endpoint_id', ?8, 'detail', ?9), 'pending', ?10)",
        params![
            alert.alert_id,
            studio,
            workspace,
            thread,
            format!("Media job {}: {}", alert.job_id, alert.detail),
            alert.job_id,
            alert.pool_id,
            alert.endpoint_id,
            alert.detail,
            alert.created_at_ms
        ],
    )?;
    Ok(())
}

pub(crate) fn save_ambiguity(
    db: &OsDb,
    alert: &AmbiguousAlert,
    driver: &str,
) -> Result<(), PoolError> {
    let inserted = write(db, |tx| {
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM attention_queue WHERE id=?1 AND kind='ambiguous_alert'
            AND json_extract(payload_json, '$.job_id')=?2)",
            (&alert.alert_id, &alert.job_id),
            |row| row.get::<_, bool>(0),
        )? {
            return Ok(false);
        }
        let updated = tx.execute(
            "UPDATE telemetry_media_jobs SET status='ambiguous' WHERE job_id=?1",
            [&alert.job_id],
        )?;
        if updated == 0 {
            tx.execute(
                "INSERT INTO workspaces (id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                 VALUES (?1, 'video', 'pool://media-inbox', 'Media alerts', ?2, ?2) ON CONFLICT(id) DO NOTHING",
                (MEDIA_INBOX, alert.created_at_ms),
            )?;
            tx.execute(
                "INSERT INTO telemetry_media_jobs
                 (job_id, workspace_id, studio_id, pack, operation, pool_id, endpoint_id, driver_id, status, created_at_ms)
                 VALUES (?1, ?2, 'video', 'unknown', 'unknown', ?3, ?4, ?5, 'ambiguous', ?6)",
                params![
                    alert.job_id,
                    MEDIA_INBOX,
                    alert.pool_id,
                    alert.endpoint_id,
                    driver,
                    alert.created_at_ms
                ],
            )?;
        }
        insert_alert(tx, alert)?;
        Ok(true)
    })?;
    if inserted {
        db.notify_attention_wakeup();
    }
    Ok(())
}

pub(crate) fn initialize_ambiguities(db: &OsDb) -> Result<(), PoolError> {
    let inserted = write(db, |tx| {
        // Build the set of open job IDs once per statement. Both inserts share
        // the writer transaction, so an orphan cannot be acknowledged between them.
        const ORPHANS: &str = "WITH orphans AS (
            SELECT m.*, m.rowid AS ledger_row FROM telemetry_media_jobs m
            WHERE status='ambiguous' AND m.job_id NOT IN (
                SELECT json_extract(payload_json,'$.job_id') FROM attention_queue
                WHERE kind='ambiguous_alert' AND status <> 'resolved'
                AND json_extract(payload_json,'$.job_id') IS NOT NULL))";
        tx.execute(
            &format!(
                "{ORPHANS}
            INSERT INTO threads (id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
            SELECT 'os-pool:media-inbox:' || workspace_id, workspace_id, studio_id, 'ceo', 'Media alerts',
                ?1, 'idle', created_at_ms, created_at_ms FROM orphans WHERE thread_id IS NULL ORDER BY ledger_row
            ON CONFLICT(id) DO NOTHING"
            ),
            [MEDIA_INBOX_TRACK_JSON],
        )?;
        Ok(tx.execute(
            &format!(
                "{ORPHANS}
            INSERT INTO attention_queue (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
            SELECT 'ambiguous-' || lower(hex(randomblob(16))), studio_id, workspace_id,
                coalesce(thread_id, 'os-pool:media-inbox:' || workspace_id), 'ambiguous_alert', 3,
                'Media job ' || job_id || ': Unresolved upstream media job',
                json_object('job_id',job_id,'pool_id',pool_id,'endpoint_id',endpoint_id,'detail','Unresolved upstream media job'),
                'pending', created_at_ms FROM orphans ORDER BY ledger_row"
            ),
            [],
        )?)
    })?;
    if inserted > 0 {
        db.notify_attention_wakeup();
    }
    Ok(())
}

pub(crate) fn open_ambiguities(db: &OsDb) -> Result<Vec<AmbiguousAlert>, PoolError> {
    db.with_conn(|conn| {
        let mut statement = conn.prepare(
            "SELECT a.id, json_extract(a.payload_json, '$.job_id'),
                    COALESCE(json_extract(a.payload_json, '$.pool_id'), m.pool_id),
                    COALESCE(json_extract(a.payload_json, '$.endpoint_id'), m.endpoint_id),
                    COALESCE(json_extract(a.payload_json, '$.detail'), a.summary), a.created_at_ms
               FROM attention_queue a LEFT JOIN telemetry_media_jobs m
                 ON m.job_id = json_extract(a.payload_json, '$.job_id')
              WHERE a.kind = 'ambiguous_alert' AND a.status <> 'resolved'
                AND json_extract(a.payload_json, '$.job_id') IS NOT NULL",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(AmbiguousAlert {
                alert_id: row.get(0)?,
                job_id: row.get(1)?,
                pool_id: row.get(2)?,
                endpoint_id: row.get(3)?,
                detail: row.get(4)?,
                created_at_ms: row.get(5)?,
                resolved: false,
                resolved_at_ms: None,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    })
    .map_err(storage)
}

fn placeholders(count: usize) -> String {
    std::iter::repeat_n("?", count)
        .collect::<Vec<_>>()
        .join(",")
}

pub(crate) fn resolution_times(
    db: &OsDb,
    ids: &[&str],
) -> Result<HashMap<String, Option<i64>>, PoolError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    db.with_conn(|conn| {
        let mut stamps = HashMap::new();
        for chunk in ids.chunks(ALERT_BATCH) {
            let sql = format!(
                "SELECT id, resolved_at_ms FROM attention_queue
                WHERE kind='ambiguous_alert' AND status='resolved' AND id IN ({})",
                placeholders(chunk.len())
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            for row in stmt.query_map(params_from_iter(chunk), |r| Ok((r.get(0)?, r.get(1)?)))? {
                let (id, at) = row?;
                stamps.insert(id, at);
            }
        }
        Ok(stamps)
    })
    .map_err(storage)
}

pub(crate) fn resolve_ambiguities(db: &OsDb, ids: &[String], now: i64) -> Result<(), PoolError> {
    write(db, |tx| {
        for chunk in ids.chunks(ALERT_BATCH) {
            let sql = format!(
                "UPDATE attention_queue SET status='resolved', resolved_at_ms=?
                WHERE kind='ambiguous_alert' AND status <> 'resolved' AND id IN ({})",
                placeholders(chunk.len())
            );
            let now_param: &dyn ToSql = &now;
            let values = std::iter::once(now_param).chain(chunk.iter().map(|id| {
                let param: &dyn ToSql = id;
                param
            }));
            tx.prepare_cached(&sql)?.execute(params_from_iter(values))?;
        }
        Ok(())
    })
}
