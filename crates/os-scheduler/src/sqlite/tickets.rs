use os_db::OsDb;
use os_db::rusqlite::{self, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{invalid_column, rows};
use crate::{Department, DeptTicket, TicketError, TicketPriority, TicketState, TicketStore};

#[derive(Clone)]
pub struct SqliteTicketStore {
    db: OsDb,
}

impl SqliteTicketStore {
    pub fn new(db: OsDb) -> Self {
        Self { db }
    }
}

impl From<os_db::DbError> for TicketError {
    fn from(error: os_db::DbError) -> Self {
        match error {
            os_db::DbError::Conflict(message) => Self::Conflict(message),
            other => Self::Store(other.to_string()),
        }
    }
}

// Leave structured handoffs at the top level for existing DAO readers. Only
// scalars and payloads already using our reserved key need an envelope.
#[derive(Serialize, Deserialize)]
struct TicketMetadata {
    method_id: Option<String>,
    deliverable_id: Option<String>,
    claimed_by: Option<String>,
    reason: Option<String>,
    rework_count: u32,
    deadline_ms: i64,
    wrapped: bool,
}

const META: &str = "_meridian_ticket_v1";

pub(super) fn read_ticket(row: &Row<'_>) -> rusqlite::Result<DeptTicket> {
    let mut payload: Value = serde_json::from_str(&row.get::<_, String>("payload_json")?)
        .map_err(|e| invalid_column(row, "payload_json", e))?;
    let meta: TicketMetadata = if let Some(object) = payload.as_object_mut()
        && object.get(META).is_some_and(|v| v["wrapped"].is_boolean())
        && let Some(fields) = object.remove(META)
    {
        let meta: TicketMetadata =
            serde_json::from_value(fields).map_err(|e| invalid_column(row, "payload_json", e))?;
        if meta.wrapped {
            payload = payload["payload"].take();
        }
        meta
    } else {
        TicketMetadata {
            method_id: payload["method_id"].as_str().map(str::to_owned),
            deliverable_id: payload["deliverable_id"].as_str().map(str::to_owned),
            claimed_by: payload["claimed_by"].as_str().map(str::to_owned),
            reason: payload["reason"].as_str().map(str::to_owned),
            rework_count: payload["rework_count"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0),
            deadline_ms: payload["deadline_ms"].as_i64().unwrap_or(i64::MAX),
            wrapped: false,
        }
    };
    let dept = |column| {
        let raw: String = row.get(column)?;
        Department::from_db_str(&raw).ok_or_else(|| invalid_column(row, column, raw))
    };
    let status: String = row.get("status")?;
    let priority: i64 = row.get("priority")?;
    Ok(DeptTicket {
        id: row.get("ticket_id")?,
        from_dept: dept("source_dept")?,
        to_dept: dept("target_dept")?,
        account_id: row.get("account_id")?,
        assigned_thread_id: row.get("assigned_thread_id")?,
        title: row.get("title")?,
        state: TicketState::from_db_str(&status)
            .ok_or_else(|| invalid_column(row, "status", status))?,
        // 0002 accepts arbitrary integer priorities and defaults to zero.
        priority: match priority {
            0 | 2 => TicketPriority::Normal,
            ..=1 => TicketPriority::Low,
            3 => TicketPriority::High,
            _ => TicketPriority::Urgent,
        },
        payload_json: payload,
        method_id: meta.method_id,
        deliverable_id: meta.deliverable_id,
        claimed_by: meta.claimed_by,
        reason: meta.reason,
        rework_count: meta.rework_count,
        deadline_ms: meta.deadline_ms,
        created_at_ms: row.get("created_at")?,
        updated_at_ms: row.get("updated_at")?,
    })
}

fn stored_payload(t: &DeptTicket) -> String {
    let wrapped = !t.payload_json.is_object() || t.payload_json.get(META).is_some();
    let mut payload = if wrapped {
        json!({"payload": t.payload_json})
    } else {
        t.payload_json.clone()
    };
    payload[META] = json!(TicketMetadata {
        method_id: t.method_id.clone(),
        deliverable_id: t.deliverable_id.clone(),
        claimed_by: t.claimed_by.clone(),
        reason: t.reason.clone(),
        rework_count: t.rework_count,
        deadline_ms: t.deadline_ms,
        wrapped,
    });
    payload.to_string()
}

fn ticket_row(t: &DeptTicket) -> os_db::DeptTicket {
    os_db::DeptTicket {
        ticket_id: t.id.clone(),
        source_dept: t.from_dept.as_str().into(),
        target_dept: t.to_dept.as_str().into(),
        account_id: t.account_id.clone(),
        title: t.title.clone(),
        payload_json: stored_payload(t),
        priority: i64::from(t.priority.as_i32()),
        status: t.state.as_str().into(),
        assigned_thread_id: t.assigned_thread_id.clone(),
        created_at: t.created_at_ms,
        updated_at: t.updated_at_ms,
    }
}

impl TicketStore for SqliteTicketStore {
    fn insert(&self, ticket: DeptTicket) -> Result<(), TicketError> {
        if ticket.id.trim().is_empty() {
            return Err(TicketError::MissingField("id"));
        }
        if ticket.title.trim().is_empty() {
            return Err(TicketError::MissingField("title"));
        }
        match self.db.save_dept_ticket(&ticket_row(&ticket), None) {
            Ok(_) => Ok(()),
            Err(os_db::DbError::Conflict(_)) => Err(TicketError::DuplicateTicket(ticket.id)),
            Err(error) => Err(error.into()),
        }
    }

    fn get(&self, id: &str) -> Result<Option<DeptTicket>, TicketError> {
        Ok(self.db.with_conn(|c| {
            Ok(c.query_row(
                "SELECT * FROM dept_tickets WHERE ticket_id=?1",
                [id],
                read_ticket,
            )
            .optional()?)
        })?)
    }

    fn update(
        &self,
        observed: &DeptTicket,
        mut ticket: DeptTicket,
    ) -> Result<DeptTicket, TicketError> {
        let row = self
            .db
            .dept_ticket(&ticket.id)?
            .ok_or_else(|| TicketError::NotFound(ticket.id.clone()))?;
        // Retain the exact status spelling for legacy rows such as "queued".
        if observed.id != ticket.id || TicketState::from_db_str(&row.status) != Some(observed.state)
        {
            return Err(TicketError::Conflict(ticket.id));
        }
        ticket.updated_at_ms = self.db.save_dept_ticket(
            &ticket_row(&ticket),
            Some((&row.status, observed.updated_at_ms)),
        )?;
        Ok(ticket)
    }

    fn list_for_dept(
        &self,
        dept: Department,
        states: &[TicketState],
    ) -> Result<Vec<DeptTicket>, TicketError> {
        let mut tickets = self.db.with_conn(|c| Ok(rows(c,
            "SELECT * FROM dept_tickets WHERE target_dept=?1 ORDER BY priority DESC, created_at, ticket_id",
            [dept.as_str()], read_ticket)?))?;
        tickets.retain(|t| states.is_empty() || states.contains(&t.state));
        Ok(tickets)
    }

    fn list_all(&self) -> Result<Vec<DeptTicket>, TicketError> {
        Ok(self.db.with_conn(|c| {
            Ok(rows(
                c,
                "SELECT * FROM dept_tickets ORDER BY created_at, ticket_id",
                [],
                read_ticket,
            )?)
        })?)
    }

    fn claim_next(
        &self,
        dept: Department,
        worker_id: &str,
        now_ms: i64,
    ) -> Result<Option<DeptTicket>, TicketError> {
        if worker_id.trim().is_empty() {
            return Err(TicketError::MissingField("claimed_by"));
        }
        self.db.with_conn(|conn| {
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            let open = rows(
                &tx,
                "SELECT * FROM dept_tickets WHERE target_dept=?1 AND status IN ('open','queued')",
                [dept.as_str()],
                read_ticket,
            )?;
            let Some(mut ticket) = open.into_iter().min_by(|a, b| a.cmp_sla(b, now_ms)) else {
                return Ok(Ok(None));
            };
            let observed = ticket.updated_at_ms;
            if let Err(error) = ticket.claim(worker_id, now_ms) {
                return Ok(Err(error));
            }
            let claimed = tx.execute(
                "UPDATE dept_tickets SET status=?2, payload_json=?3, updated_at=?4
                 WHERE ticket_id=?1 AND status IN ('open','queued') AND updated_at=?5",
                params![
                    ticket.id,
                    ticket.state.as_str(),
                    stored_payload(&ticket),
                    ticket.updated_at_ms,
                    observed
                ],
            )?;
            if claimed != 1 {
                return Ok(Err(TicketError::Conflict(ticket.id)));
            }
            tx.commit()?;
            Ok(Ok(Some(ticket)))
        })?
    }
}
