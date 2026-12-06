use crate::{DbError, OsDb, Thread, ThreadNode};
use rusqlite::{Connection, params};
use std::collections::HashSet;
use std::io::{Error, ErrorKind};

fn invalid_tree(reason: &'static str) -> DbError {
    Error::new(ErrorKind::InvalidData, reason).into()
}

// Call inside a transaction so the entire chain comes from one snapshot.
fn ancestry(conn: &Connection, leaf: &str) -> Result<Vec<ThreadNode>, DbError> {
    let mut select = conn.prepare_cached("SELECT * FROM thread_nodes WHERE id=?1")?;
    let mut seen = HashSet::new();
    let mut nodes: Vec<ThreadNode> = Vec::new();
    let mut next = Some(leaf.to_owned());
    while let Some(id) = next {
        if !seen.insert(id.clone()) {
            return Err(invalid_tree("cycle in thread ancestry"));
        }
        let node = select.query_row([id], ThreadNode::read)?;
        if nodes.first().is_some_and(|n| n.thread_id != node.thread_id) {
            return Err(invalid_tree("parent node belongs to another thread"));
        }
        next = node.parent_node_id.clone();
        nodes.push(node);
    }
    nodes.reverse();
    Ok(nodes)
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

    pub fn list_branch_leaves(&self, thread_id: &str) -> Result<Vec<ThreadNode>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT n.* FROM thread_nodes n WHERE n.thread_id=?1
                AND NOT EXISTS (SELECT 1 FROM thread_nodes c WHERE c.thread_id=n.thread_id AND c.parent_node_id=n.id)
                ORDER BY n.turn_seq, n.created_at_ms, n.id")?;
            Ok(stmt.query_map([thread_id], ThreadNode::read)?.collect::<rusqlite::Result<_>>()?)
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
            for mut node in chain {
                node.id = tx.query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0))?;
                node.parent_node_id = child.active_leaf_id.take();
                node.thread_id.clone_from(&child.id);
                node.write(tx, "")?;
                child.active_leaf_id = Some(node.id);
            }
            tx.execute(
                "UPDATE threads SET active_leaf_id=?2 WHERE id=?1",
                params![child.id, child.active_leaf_id],
            )?;
            Ok(child)
        })
    }
}
