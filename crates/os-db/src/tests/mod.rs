use super::*;

use std::sync::Barrier;

use std::sync::atomic::{AtomicU64, Ordering};

mod org_and_migration;

mod playbooks_and_mcn;

fn seed(db: &OsDb) -> Result<(), DbError> {
    db.insert_workspace(&Workspace {
        id: "w".into(),
        studio_id: "s".into(),
        root_path: "/project".into(),
        display_name: "Project".into(),
        fingerprint: Some("fp".into()),
        created_at_ms: 1,
        last_opened_ms: 2,
    })?;
    for id in ["a", "b"] {
        db.insert_thread(&Thread {
            id: id.into(),
            workspace_id: "w".into(),
            studio_id: "s".into(),
            parent_thread_id: None,
            role_id: "writer".into(),
            title: id.into(),
            active_leaf_id: None,
            track_json: "{}".into(),
            ext_session_id: Some("session".into()),
            isolation_ref: None,
            status: "active".into(),
            archived: false,
            created_at_ms: 3,
            updated_at_ms: 3,
            combo_hub_id: None,
            usage_priority_json: r#"{"mode":"matrix"}"#.into(),
            pinned_pool_id: None,
            employee_id: None,
            usage_priority_explicit: false,
        })?;
    }
    Ok(())
}

fn database() -> Result<OsDb, DbError> {
    let db = OsDb::open_in_memory()?;
    seed(&db)?;
    Ok(db)
}

fn node(id: &str, parent: Option<&str>, seq: i64) -> ThreadNode {
    ThreadNode {
        id: id.into(),
        thread_id: "a".into(),
        parent_node_id: parent.map(str::to_owned),
        turn_seq: seq,
        kind: "message".into(),
        payload_json: format!("\"{id}\""),
        created_at_ms: 10 + seq,
    }
}

fn call() -> LlmCall {
    LlmCall {
        id: "call".into(),
        dedupe_key: "response".into(),
        workspace_id: "w".into(),
        studio_id: "s".into(),
        thread_id: "a".into(),
        parent_thread_id: None,
        deliverable_id: None,
        workflow_phase: None,
        purpose: "test".into(),
        track_kind: "native".into(),
        pool_id: "p".into(),
        endpoint_id: "e".into(),
        model: "m".into(),
        input_tokens: 100,
        cache_read_tokens: 12,
        cache_write_tokens: 3,
        output_tokens: 25,
        reasoning_tokens: 7,
        ttft_ms: Some(1),
        stream_duration_ms: None,
        stream_tok_per_sec: None,
        context_json: Some("{}".into()),
        cost_usd: None,
        cost_source: "local".into(),
        created_at_ms: 15,
    }
}

fn attention(id: &str, priority: i64, created_at_ms: i64) -> AttentionItem {
    AttentionItem {
        id: id.into(),
        studio_id: "s".into(),
        workspace_id: "w".into(),
        thread_id: Some("a".into()),
        kind: "approval".into(),
        priority,
        summary: "Approve".into(),
        payload_json: "{}".into(),
        status: "pending".into(),
        created_at_ms,
        resolved_at_ms: None,
    }
}

fn lease(holder: &str, now: i64) -> ResourceLease {
    ResourceLease {
        lease_key: "renderer".into(),
        holder_thread: holder.into(),
        studio_id: "s".into(),
        acquired_at_ms: now,
        heartbeat_at_ms: now,
        expires_at_ms: now + 30,
    }
}

struct TempDb(std::path::PathBuf);

impl TempDb {
    fn new() -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "meridian-db-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

mod migrations_and_threads;

mod attention_and_leases;

mod catalog_transactions_and_security;
