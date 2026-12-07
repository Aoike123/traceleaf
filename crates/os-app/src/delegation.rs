use std::{path::Path, sync::Arc};

use os_core::{OsError, time::now_ms};
use os_db::{AttentionItem as DbAttentionItem, OsDb};
use os_governance::{AttentionItem, RoleRoute, SqliteRoleRouteTable, check_account_budget};
use os_pool::{
    CodexAccountRegistry, EndpointKind, PoolEndpoint, PoolEndpointStore, ResolvedCliDriver,
};
use os_runtime::{
    DelegationResolveReq, DelegationResolver, DelegationTarget, ExecutionTrack, RuntimeError,
};
use os_studio_sdk::StudioError;
use os_telemetry::{
    LlmCallTelemetry, MediaJobTelemetry, QuotaWindow, SqliteTelemetryStore, TelemetryStore,
};
use studio_code::attention::AttentionPort;

use crate::error::AppError;

pub(crate) fn safe_endpoint_dir_segment(raw: &str) -> String {
    let safe: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if safe.is_empty() {
        "default".into()
    } else {
        safe
    }
}

pub(crate) fn sync_cli_account(
    registry: &CodexAccountRegistry,
    endpoint: &PoolEndpoint,
    data_dir: &Path,
) -> Result<(), AppError> {
    let Some(ResolvedCliDriver {
        account_id: Some(account_id),
        isolated_home,
        ..
    }) = endpoint.endpoint_kind.resolve_cli_driver()
    else {
        return Ok(());
    };
    if registry.contains(&account_id) {
        return Ok(());
    }
    let home = isolated_home.unwrap_or_else(|| {
        data_dir
            .join("cli-homes")
            .join(safe_endpoint_dir_segment(&endpoint.id))
    });
    registry
        .import_account(&account_id, home, &endpoint.credential_ref)
        .map(|_| ())
        .map_err(|err| match err {
            os_pool::RegistryError::DuplicateAccount(_)
            | os_pool::RegistryError::DuplicateHome(_) => AppError::Conflict(err.to_string()),
            os_pool::RegistryError::InvalidAccountId(_) => {
                AppError::InvalidArgument(err.to_string())
            }
            os_pool::RegistryError::NotFound(_) => AppError::NotFound(err.to_string()),
            os_pool::RegistryError::Io(_) => AppError::Runtime(err.to_string()),
        })
}

pub(crate) fn cli_accounts(
    endpoints: &[PoolEndpoint],
    data_dir: &Path,
) -> (Arc<CodexAccountRegistry>, Vec<String>) {
    let registry = Arc::new(CodexAccountRegistry::new());
    let mut errors = Vec::new();
    for endpoint in endpoints {
        if let Err(err) = sync_cli_account(&registry, endpoint, data_dir) {
            errors.push(format!("endpoint `{}`: {err}", endpoint.id));
        }
    }
    (registry, errors)
}

pub(crate) struct AppDelegationResolver {
    pub(crate) db: OsDb,
}

#[async_trait::async_trait]
impl DelegationResolver for AppDelegationResolver {
    async fn resolve(&self, req: &DelegationResolveReq) -> Result<DelegationTarget, RuntimeError> {
        let db = self.db.clone();
        let req_clone = req.clone();
        tokio::task::spawn_blocking(move || resolve_delegation_sync(&db, &req_clone))
            .await
            .map_err(|e| RuntimeError::Internal(format!("delegation task failed: {e}")))?
    }
}

fn resolve_delegation_sync(
    db: &OsDb,
    req: &DelegationResolveReq,
) -> Result<DelegationTarget, RuntimeError> {
    let table = SqliteRoleRouteTable::new(db.clone());
    let pool_id = if let Some(pool) = &req.pool_id {
        pool.clone()
    } else if let Some(RoleRoute {
        primary_pool_id, ..
    }) = table
        .get(&req.role_id, &req.studio_id)
        .map_err(|e| RuntimeError::Internal(e.to_string()))?
    {
        primary_pool_id
    } else {
        "api".into()
    };

    let endpoint = PoolEndpointStore::load_pool(db, &pool_id)
        .map_err(|e| RuntimeError::Internal(e.to_string()))?
        .into_iter()
        .find(|e| e.enabled)
        .ok_or_else(|| {
            RuntimeError::Internal(format!("no enabled endpoint in pool `{pool_id}`"))
        })?;

    if let Some(ResolvedCliDriver {
        account_id: Some(account_id),
        ..
    }) = endpoint.endpoint_kind.resolve_cli_driver()
    {
        match check_account_budget(db, &account_id) {
            Ok(()) | Err(OsError::NotFound(_)) => {}
            Err(e) => return Err(RuntimeError::Internal(e.to_string())),
        }
    }

    let workspace = db
        .workspace(&req.workspace_id)
        .map_err(|e| RuntimeError::Internal(e.to_string()))?
        .ok_or_else(|| {
            RuntimeError::Internal(format!("workspace `{}` not found", req.workspace_id))
        })?;
    if workspace.studio_id != req.studio_id {
        return Err(RuntimeError::Internal(
            "delegation target workspace belongs to a different studio".into(),
        ));
    }

    let track = match endpoint.endpoint_kind {
        EndpointKind::LlmApi { .. } => ExecutionTrack::Native {
            pool_id,
            model: req
                .model
                .clone()
                .or_else(|| endpoint.models.first().cloned())
                .unwrap_or_else(|| "gpt-5.4".into()),
            reasoning_effort: req.reasoning_effort.clone(),
        },
        EndpointKind::CliOAuth { backend, .. } => ExecutionTrack::ExternalCli {
            backend,
            pool_id,
            model: req.model.clone(),
            reasoning_effort: req.reasoning_effort.clone(),
        },
        EndpointKind::CliDriver { driver_id, .. } => ExecutionTrack::ExternalCli {
            backend: os_pool::CliBackend::from_driver_id(&driver_id),
            pool_id,
            model: req.model.clone(),
            reasoning_effort: req.reasoning_effort.clone(),
        },
        EndpointKind::MediaDriver { .. } => {
            return Err(RuntimeError::Internal(
                "delegation requires an LLM or CLI endpoint".into(),
            ));
        }
    };

    Ok(DelegationTarget {
        studio_id: req.studio_id.clone(),
        workspace_id: req.workspace_id.clone(),
        role_id: req.role_id.clone(),
        track,
    })
}

pub(crate) struct CodeAttention {
    pub(crate) db: OsDb,
}

impl AttentionPort for CodeAttention {
    fn enqueue(&self, item: AttentionItem) -> Result<(), StudioError> {
        let payload_json = serde_json::to_string(&item.payload_json)
            .map_err(|e| StudioError::Message(e.to_string()))?;
        let status = if item.status.trim().is_empty() {
            "pending".into()
        } else {
            item.status.trim().to_ascii_lowercase()
        };
        let row = DbAttentionItem {
            id: item.id,
            studio_id: item.studio_id,
            workspace_id: item.workspace_id,
            thread_id: item.thread_id,
            kind: item.kind.as_db_str().into(),
            priority: i64::from(item.priority),
            summary: item.summary,
            payload_json,
            status,
            created_at_ms: if item.created_at_ms > 0 {
                item.created_at_ms
            } else {
                now_ms()
            },
            resolved_at_ms: None,
        };
        self.db
            .insert_attention(&row)
            .map_err(|e| StudioError::Message(e.to_string()))?;
        self.db.notify_attention_wakeup();
        Ok(())
    }
}

pub(crate) struct AppTelemetry {
    pub(crate) store: SqliteTelemetryStore,
}

#[async_trait::async_trait]
impl TelemetryStore for AppTelemetry {
    async fn record_llm_call(&self, call: LlmCallTelemetry) -> Result<(), OsError> {
        self.store.record_llm_call(call).await
    }

    async fn record_media_job(&self, job: MediaJobTelemetry) -> Result<(), OsError> {
        self.store.record_media_job(job).await
    }

    async fn record_quota_observation(
        &self,
        window: QuotaWindow,
        observed_at_ms: i64,
    ) -> Result<(), OsError> {
        self.store
            .record_quota_observation(window, observed_at_ms)
            .await
    }
}
