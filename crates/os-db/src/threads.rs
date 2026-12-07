//! Trace and fork immutable thread ancestry inside a single SQLite snapshot.

use crate::{DbError, OsDb, Thread, ThreadNode};
use rusqlite::{Connection, params};
use std::collections::HashMap;
use std::io::{Error, ErrorKind};

fn invalid_tree(reason: &'static str) -> DbError {
    Error::new(ErrorKind::InvalidData, reason).into()
}

// UNION visits each ID once, including on corrupt cycles. Only ancestors of
// the requested leaf are fetched, regardless of how many sibling branches exist.
const ANCESTORS: &str = "WITH RECURSIVE ancestry(id) AS (
    VALUES (?1) UNION SELECT n.parent_node_id FROM ancestry a
    JOIN thread_nodes n ON n.id=a.id WHERE n.parent_node_id IS NOT NULL
)";

fn ancestry(conn: &Connection, leaf: &str) -> Result<Vec<ThreadNode>, DbError> {
    let sql = format!("{ANCESTORS} SELECT n.* FROM ancestry a JOIN thread_nodes n ON n.id=a.id");
    let mut stmt = conn.prepare_cached(&sql)?;
    let mut by_id = HashMap::new();
    for row in stmt.query_map([leaf], ThreadNode::read)? {
        let node = row?;
        by_id.insert(node.id.clone(), Some(node));
    }
    let mut chain: Vec<ThreadNode> = Vec::with_capacity(by_id.len());
    let mut next = Some(leaf);
    while let Some(id) = next {
        let node = by_id
            .get_mut(id)
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?
            .take()
            .ok_or_else(|| invalid_tree("cycle in thread ancestry"))?;
        if chain.first().is_some_and(|n| n.thread_id != node.thread_id) {
            return Err(invalid_tree("parent node belongs to another thread"));
        }
        chain.push(node);
        next = chain.last().and_then(|n| n.parent_node_id.as_deref());
    }
    chain.reverse();
    Ok(chain)
}

impl OsDb {
    lookup!(thread, Thread, id: &str);
    pub fn insert_thread(&self, thread: &Thread) -> Result<(), DbError> {
        if thread.active_leaf_id.is_some() {
            return Err(invalid_tree("a new thread must start without a leaf"));
        }
        self.with_conn(|conn| {
            thread.write(conn, "")?;
            Ok(())
        })
    }

    lookup!(thread_node, ThreadNode, id: &str);

    /// Append at the selected parent (including an earlier branch point) and select the new leaf.
    pub fn insert_thread_node(&self, node: &ThreadNode) -> Result<(), DbError> {
        self.write_transaction(|tx| {
            if let Some(parent) = &node.parent_node_id {
                tx.query_row("SELECT 1 FROM thread_nodes WHERE id=?1 AND thread_id=?2",
                    params![parent, node.thread_id], |_| Ok(()))?;
            }
            node.write(tx, "")?;
            tx.execute("UPDATE threads SET active_leaf_id=?1, updated_at_ms=max(updated_at_ms,?2) WHERE id=?3",
                params![node.id, node.created_at_ms, node.thread_id])?;
            Ok(())
        })
    }

    /// Return root through leaf, or an error for a missing node, broken link or cycle.
    pub fn trace_ancestry(&self, node_id: &str) -> Result<Vec<ThreadNode>, DbError> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let chain = ancestry(&tx, node_id)?;
            tx.commit()?;
            Ok(chain)
        })
    }

    pub fn list_thread_nodes(&self, thread_id: &str) -> Result<Vec<ThreadNode>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT * FROM thread_nodes WHERE thread_id=?1 ORDER BY turn_seq, created_at_ms, id",
            )?;
            Ok(stmt
                .query_map([thread_id], ThreadNode::read)?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn list_branch_leaves(&self, thread_id: &str) -> Result<Vec<ThreadNode>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT n.* FROM thread_nodes n WHERE n.thread_id=?1
                AND NOT EXISTS (SELECT 1 FROM thread_nodes c WHERE c.thread_id=n.thread_id AND c.parent_node_id=n.id)
                ORDER BY n.turn_seq, n.created_at_ms, n.id")?;
            Ok(stmt.query_map([thread_id], ThreadNode::read)?.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Move `threads.active_leaf_id` to an existing node in `thread_id` with valid ancestry.
    pub fn switch_branch(&self, thread_id: &str, leaf_node_id: &str) -> Result<Thread, DbError> {
        self.write_transaction(|tx| {
            let _ = tx.query_row(
                "SELECT * FROM threads WHERE id=?1",
                [thread_id],
                Thread::read,
            )?;
            let chain = ancestry(tx, leaf_node_id)?;
            if chain.first().is_none_or(|n| n.thread_id != thread_id) {
                return Err(invalid_tree("leaf node belongs to another thread"));
            }
            tx.execute(
                "UPDATE threads SET active_leaf_id=?1 WHERE id=?2",
                params![leaf_node_id, thread_id],
            )?;
            Ok(tx.query_row(
                "SELECT * FROM threads WHERE id=?1",
                [thread_id],
                Thread::read,
            )?)
        })
    }

    /// Copy only the chosen ancestry into an independent child thread, with new node IDs.
    pub fn fork_thread(
        &self,
        source_thread_id: &str,
        from_node_id: &str,
        new_thread_id: &str,
        title: Option<&str>,
        now_ms: i64,
    ) -> Result<Thread, DbError> {
        self.write_transaction(|tx| {
            let mut child = tx.query_row(
                "SELECT * FROM threads WHERE id=?1",
                [source_thread_id],
                Thread::read,
            )?;
            let chain = ancestry(tx, from_node_id)?;
            if chain
                .first()
                .is_none_or(|n| n.thread_id != source_thread_id)
            {
                return Err(invalid_tree("fork point belongs to another thread"));
            }
            child.id = new_thread_id.to_owned();
            child.parent_thread_id = Some(source_thread_id.to_owned());
            if let Some(title) = title {
                child.title = title.to_owned();
            }
            child.active_leaf_id = None;
            child.ext_session_id = None;
            child.isolation_ref = None;
            child.archived = false;
            child.created_at_ms = now_ms;
            child.updated_at_ms = now_ms;
            child.write(tx, "")?;
            let leaf_id: String = tx.query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))?;
            // Materialize each new ID once so children point to the same copies.
            // Foreign keys are checked after the entire INSERT, inside the caller's transaction.
            let sql = format!("{ANCESTORS}, copies AS MATERIALIZED (
                SELECT id, CASE WHEN id=?1 THEN ?3 ELSE lower(hex(randomblob(16))) END AS new_id FROM ancestry
            )
            INSERT INTO thread_nodes(id, thread_id, parent_node_id, turn_seq, kind, payload_json, created_at_ms)
            SELECT c.new_id, ?2, p.new_id, n.turn_seq, n.kind, n.payload_json, n.created_at_ms
            FROM copies c JOIN thread_nodes n ON n.id=c.id LEFT JOIN copies p ON p.id=n.parent_node_id");
            tx.execute(&sql, params![from_node_id, new_thread_id, leaf_id])?;
            child.active_leaf_id = Some(leaf_id);
            tx.execute(
                "UPDATE threads SET active_leaf_id=?2 WHERE id=?1",
                params![child.id, child.active_leaf_id],
            )?;
            Ok(child)
        })
    }
}
