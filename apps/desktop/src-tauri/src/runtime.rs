use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use os_core::OsError;
use os_db::OsDb;
use os_governance::{AttentionItem, SqliteLeaseManager, SqliteRoleRouteTable};
use os_pool::{
    CliAuthMode, CliBackend, CodexAccount, CodexAccountRegistry, EndpointKind, ManagedPoolRouter,
    PoolEndpoint, PoolEndpointStore,
};
use os_runtime::cli_orchestrator::{CliOrchestrator, ProcessCliLauncher};
use os_runtime::native_loop::{ByteEstimator, NativeLoopDriver};
use os_runtime::wire::{ReqwestWireTransport, WireTransport};
use os_runtime::{
    AgentRuntimeImpl, DelegationPolicy, DelegationResolveReq, DelegationResolver, DelegationTarget,
    DeltaChannel, ExecutionTrack, RuntimeConfig, RuntimeError, RuntimeEvent, TurnFinishStatus,
};
use os_studio_sdk::{StudioError, StudioPlugin};
use os_telemetry::{
    LlmCallTelemetry, MediaJobTelemetry, QuotaWindow, SqliteTelemetryStore, TelemetryStore,
};
use rusqlite::params;
use serde_json::json;
use studio_code::{CodeStudio, attention::AttentionPort};
use studio_video_bridge::VideoStudioBridge;
use tokio::sync::{Mutex, broadcast};

use crate::commands::SendTurnResult;
use crate::leases::StudioLeases;
use crate::state::AppState;

pub(crate) fn cli_accounts(endpoints: &[PoolEndpoint]) -> Arc<CodexAccountRegistry> {
    let accounts = CodexAccountRegistry::new();
    for ep in endpoints.iter().filter(|ep| ep.enabled) {
        match &ep.endpoint_kind {
            EndpointKind::CliOAuth {
                account_id,
                isolated_home,
                ..
            } => {
                if !accounts.contains(account_id) {
                    let account = CodexAccount::new(account_id, isolated_home)
                        .with_credential_ref(&ep.credential_ref);
                    if let Err(e) = accounts.register_account(account) {
                        eprintln!("CLI account {account_id} unavailable: {e}");
                    }
                }
            }
            EndpointKind::CliDriver {
                auth_mode: CliAuthMode::IsolatedHome,
                isolated_home: Some(isolated_home),
                account_id,
                ..
            } => {
                let acct_id = account_id.as_deref().unwrap_or(&ep.id);
                if !accounts.contains(acct_id) {
                    let account = CodexAccount::new(acct_id, isolated_home)
                        .with_credential_ref(&ep.credential_ref);
                    if let Err(e) = accounts.register_account(account) {
                        eprintln!("CLI account {acct_id} unavailable: {e}");
                    }
                }
            }
            _ => {}
        }
    }
    Arc::new(accounts)
}

struct DesktopDelegationResolver {
    db: OsDb,
}

#[async_trait::async_trait]
impl DelegationResolver for DesktopDelegationResolver {
    async fn resolve(&self, req: &DelegationResolveReq) -> Result<DelegationTarget, RuntimeError> {
        let pool_candidates = if let Some(pool_id) = &req.pool_id {
            vec![pool_id.clone()]
        } else {
            let route = SqliteRoleRouteTable::new(self.db.clone())
                .get(&req.role_id, &req.studio_id)
                .map_err(|e| RuntimeError::Internal(e.to_string()))?
                .ok_or_else(|| {
                    RuntimeError::Internal(format!(
                        "no role_route configured for role `{}` in studio `{}`",
                        req.role_id, req.studio_id
                    ))
                })?;
            let mut pools = vec![route.primary_pool_id];
            pools.extend(route.fallback_pool_ids);
            pools
        };

        for pool_id in &pool_candidates {
            let mut endpoints = PoolEndpointStore::load_pool(&self.db, pool_id)
                .map_err(|e| RuntimeError::Internal(e.to_string()))?;
            endpoints.retain(|ep| ep.enabled);
            endpoints.sort_by(|a, b| b.weight.cmp(&a.weight).then_with(|| a.id.cmp(&b.id)));
            if let Some(ep) = endpoints.first() {
                if let Some(driver) = ep.endpoint_kind.resolve_cli_driver() {
                    return Ok(DelegationTarget {
                        studio_id: req.studio_id.clone(),
                        workspace_id: req.workspace_id.clone(),
                        role_id: req.role_id.clone(),
                        track: ExecutionTrack::ExternalCli {
                            backend: CliBackend::from_driver_id(&driver.driver_id),
                            pool_id: pool_id.clone(),
                            model: req.model.clone().or_else(|| ep.models.first().cloned()),
                            reasoning_effort: req.reasoning_effort.clone(),
                        },
                    });
                }
                if matches!(ep.endpoint_kind, EndpointKind::LlmApi { .. }) {
                    return Ok(DelegationTarget {
                        studio_id: req.studio_id.clone(),
                        workspace_id: req.workspace_id.clone(),
                        role_id: req.role_id.clone(),
                        track: ExecutionTrack::Native {
                            pool_id: pool_id.clone(),
                            model: req
                                .model
                                .clone()
                                .or_else(|| ep.models.first().cloned())
                                .unwrap_or_else(|| "gpt-5.4".to_string()),
                            reasoning_effort: req.reasoning_effort.clone(),
                        },
                    });
                }
            }
        }

        Err(RuntimeError::Internal(format!(
            "no enabled endpoint found for role `{}` (pools: {})",
            req.role_id,
            pool_candidates.join(", ")
        )))
    }
}

// The kernel allocates fresh thread IDs and keeps its transcript in memory.
// A fork or reopened desktop thread keeps its durable ID across kernel sessions.
fn desktop_thread(db: &OsDb, id: &str) -> Result<String, OsError> {
    Ok(db
        .thread(id)?
        .filter(|t| t.archived && t.status == "runtime_session")
        .and_then(|t| t.parent_thread_id)
        .unwrap_or_else(|| id.to_owned()))
}

pub(crate) struct CodeAttention(pub OsDb);
impl AttentionPort for CodeAttention {
    fn enqueue(&self, item: AttentionItem) -> Result<(), StudioError> {
        let thread_id = desktop_thread(&self.0, &item.thread_id)
            .map_err(|e| StudioError::Message(e.to_string()))?;
        self.0
            .insert_attention(&os_db::AttentionItem {
                id: item.id,
                studio_id: item.studio_id,
                workspace_id: item.workspace_id,
                thread_id,
                kind: item.kind.as_db_str().into(),
                priority: item.priority.into(),
                summary: item.summary,
                payload_json: item.payload_json.to_string(),
                status: item.status,
                created_at_ms: item.created_at_ms,
                resolved_at_ms: None,
            })
            .map_err(|e| StudioError::Message(e.to_string()))
    }
}

struct DesktopTelemetry(SqliteTelemetryStore);
#[async_trait::async_trait]
impl TelemetryStore for DesktopTelemetry {
    async fn record_llm_call(&self, mut call: LlmCallTelemetry) -> Result<(), OsError> {
        call.thread_id = desktop_thread(self.0.db(), &call.thread_id)?;
        self.0.record_llm_call(call).await
    }
    async fn record_media_job(&self, mut job: MediaJobTelemetry) -> Result<(), OsError> {
        job.thread_id = job
            .thread_id
            .as_deref()
            .map(|id| desktop_thread(self.0.db(), id))
            .transpose()?;
        self.0.record_media_job(job).await
    }
    async fn record_quota_observation(&self, window: QuotaWindow, at: i64) -> Result<(), OsError> {
        self.0.record_quota_observation(window, at).await
    }
}

#[derive(Clone)]
pub(crate) struct ThreadSession {
    pub runtime: Arc<AgentRuntimeImpl>,
    pub runtime_id: String,
    pub workspace_id: String,
    pub root: PathBuf,
}

#[derive(Clone)]
pub(crate) struct RuntimeServices {
    db: OsDb,
    pool: Arc<ManagedPoolRouter>,
    pub(crate) accounts: Arc<CodexAccountRegistry>,
    pub leases: Arc<StudioLeases>,
    studios: HashMap<String, Arc<dyn StudioPlugin>>,
    pub(super) transport: Arc<dyn WireTransport>,
    telemetry: Arc<DesktopTelemetry>,
    pub events: broadcast::Sender<RuntimeEvent>,
    pub submitted: Arc<Mutex<HashMap<String, SendTurnResult>>>,
}

impl RuntimeServices {
    pub fn new(
        db: OsDb,
        pool: Arc<ManagedPoolRouter>,
        accounts: Arc<CodexAccountRegistry>,
        leases: Arc<SqliteLeaseManager>,
        code: Arc<CodeStudio>,
        video: Arc<VideoStudioBridge>,
    ) -> Result<Self, OsError> {
        let mut studios: HashMap<String, Arc<dyn StudioPlugin>> = HashMap::new();
        studios.insert("code".into(), code);
        studios.insert("video".into(), video);
        Ok(Self {
            telemetry: Arc::new(DesktopTelemetry(SqliteTelemetryStore::new(db.clone()))),
            transport: Arc::new(
                ReqwestWireTransport::new().map_err(|e| OsError::Internal(e.to_string()))?,
            ),
            db,
            pool,
            accounts,
            leases: Arc::new(StudioLeases::new(leases)),
            studios,
            events: broadcast::channel(1024).0,
            submitted: Default::default(),
        })
    }

    pub fn build(&self, workspaces: HashMap<String, PathBuf>) -> Arc<AgentRuntimeImpl> {
        let runtime = Arc::new(AgentRuntimeImpl::new(
            RuntimeConfig {
                workspaces,
                studios: self.studios.clone(),
                delegation_resolver: Some(Arc::new(DesktopDelegationResolver {
                    db: self.db.clone(),
                })),
                delegation_policy: DelegationPolicy::default(),
                ..Default::default()
            },
            NativeLoopDriver {
                pool: self.pool.clone(),
                transport: self.transport.clone(),
                telemetry: self.telemetry.clone(),
                estimator: Arc::new(ByteEstimator {
                    context_window: 128_000,
                }),
                max_steps: 32,
            },
            CliOrchestrator {
                pool: self.pool.clone(),
                launcher: Arc::new(ProcessCliLauncher),
                leases: self.leases.clone(),
                accounts: self.accounts.clone(),
                max_steps: 32,
                max_verify_steer_retries: 2,
            },
            self.db.clone(),
        ));
        let events = runtime.subscribe();
        let host = self.clone();
        tauri::async_runtime::spawn(async move { host.relay(events).await });
        runtime
    }

    async fn relay(self, mut source: broadcast::Receiver<RuntimeEvent>) {
        let mut active = HashMap::<String, (SendTurnResult, String)>::new();
        loop {
            let mut event = match source.recv().await {
                Ok(event) => event,
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    eprintln!("Missed {n} runtime events");
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => break,
            };
            if let Some(id) = event_turn(&event).map(str::to_owned) {
                // A receiver that missed TurnStarted can still correlate the
                // next delta or completion with the submitted turn.
                if !active.contains_key(&id)
                    && let Some(receipt) = self.submitted.lock().await.remove(&id)
                {
                    active.insert(id.clone(), (receipt, String::new()));
                }
                if let Some((receipt, text)) = active.get_mut(&id) {
                    event_thread(&mut event).clone_from(&receipt.thread_id);
                    match &mut event {
                        RuntimeEvent::TurnStarted { parent_node_id, .. }
                            if parent_node_id.is_none() =>
                        {
                            if let RuntimeEvent::TurnStarted {
                                parent_node_id: previous,
                                ..
                            } = &receipt.event
                            {
                                parent_node_id.clone_from(previous);
                            }
                        }
                        RuntimeEvent::StreamDelta {
                            channel: DeltaChannel::Text,
                            text: delta,
                            ..
                        } => text.push_str(delta),
                        RuntimeEvent::TurnCompleted {
                            node_id, status, ..
                        } => {
                            if let Err(e) = self.persist_completion(receipt, node_id, text, status)
                            {
                                eprintln!("Saving completed turn {id} failed: {e}");
                            }
                            active.remove(&id);
                        }
                        _ => {}
                    }
                }
            } else {
                let thread_id = event_thread(&mut event);
                match desktop_thread(&self.db, thread_id) {
                    Ok(public_id) => *thread_id = public_id,
                    Err(e) => eprintln!("Reading runtime event thread failed: {e}"),
                }
            }
            let _ = self.events.send(event);
        }
    }

    fn persist_completion(
        &self,
        turn: &SendTurnResult,
        node: &str,
        text: &str,
        status: &TurnFinishStatus,
    ) -> Result<(), os_db::DbError> {
        let payload = json!({"role":"assistant", "text":text, "status":status}).to_string();
        let thread_status = match status {
            TurnFinishStatus::Completed => "done",
            TurnFinishStatus::Failed => "error",
            TurnFinishStatus::Cancelled => "idle",
        };
        self.db.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let now = os_governance::now_ms();
            tx.execute("INSERT INTO thread_nodes(id,thread_id,parent_node_id,turn_seq,kind,payload_json,created_at_ms)
                VALUES (?1,?2,?3,?4,'message',?5,?6)",
                params![node, turn.thread_id, turn.user_node_id, turn.turn_seq, payload, now])?;
            // A followup can already be queued below this user message.
            tx.execute("UPDATE thread_nodes SET parent_node_id=?1 WHERE thread_id=?2 AND parent_node_id=?3 AND id<>?1",
                params![node, turn.thread_id, turn.user_node_id])?;
            tx.execute("UPDATE threads SET status=CASE WHEN active_leaf_id=?2 THEN ?5 ELSE status END,
                active_leaf_id=CASE WHEN active_leaf_id=?2 THEN ?3 ELSE active_leaf_id END, updated_at_ms=?4 WHERE id=?1",
                params![turn.thread_id, turn.user_node_id, node, now, thread_status])?;
            tx.commit()?;
            Ok(())
        })
    }
}

fn event_turn(event: &RuntimeEvent) -> Option<&str> {
    match event {
        RuntimeEvent::TurnStarted { turn_id, .. }
        | RuntimeEvent::ContextSnapshot { turn_id, .. }
        | RuntimeEvent::StreamDelta { turn_id, .. }
        | RuntimeEvent::ToolCallStarted { turn_id, .. }
        | RuntimeEvent::ToolCallFinished { turn_id, .. }
        | RuntimeEvent::TurnCompleted { turn_id, .. } => Some(turn_id),
        _ => None,
    }
}

fn event_thread(event: &mut RuntimeEvent) -> &mut String {
    match event {
        RuntimeEvent::UsageRecorded { call } => &mut call.thread_id,
        RuntimeEvent::TurnStarted { thread_id, .. }
        | RuntimeEvent::ContextSnapshot { thread_id, .. }
        | RuntimeEvent::StreamDelta { thread_id, .. }
        | RuntimeEvent::ToolCallStarted { thread_id, .. }
        | RuntimeEvent::ToolCallFinished { thread_id, .. }
        | RuntimeEvent::ApprovalRequested { thread_id, .. }
        | RuntimeEvent::AskUserRequested { thread_id, .. }
        | RuntimeEvent::PoolFailover { thread_id, .. }
        | RuntimeEvent::TurnCompleted { thread_id, .. } => thread_id,
    }
}

impl AppState {
    pub(crate) fn workspace_runtime(
        &self,
        id: &str,
        root: &Path,
        sessions: &HashMap<String, ThreadSession>,
    ) -> Arc<AgentRuntimeImpl> {
        if self.runtime_roots.get(id).is_some_and(|p| p == root) {
            return self.runtime.clone();
        }
        // RuntimeConfig is immutable. Workspaces registered or relinked after
        // startup use the same services without disturbing other active turns.
        if let Some(session) = sessions
            .values()
            .find(|s| s.workspace_id == id && s.root == root)
        {
            return session.runtime.clone();
        }
        self.runtime_services
            .build(HashMap::from([(id.to_owned(), root.to_owned())]))
    }
}
