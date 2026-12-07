use std::{path::Path, sync::Arc};

use os_core::{OsError, time::now_ms};
use os_db::{AttentionItem as DbAttentionItem, OsDb};
use os_governance::AttentionItem;
use os_pool::{
    CodexAccountRegistry, ManagedPoolRouter, PoolEndpoint, QuotaGuardRegistry, ResolvedCliDriver,
};
use os_runtime::{DelegationResolveReq, DelegationResolver, DelegationTarget, RuntimeError};
use os_studio_sdk::StudioError;
use os_telemetry::{
    LlmCallTelemetry, MediaJobTelemetry, QuotaWindow, SqliteTelemetryStore, TelemetryStore,
};
use studio_code::attention::AttentionPort;

use crate::{config_resolver::resolve_delegation_plan, error::AppError};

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
    pub(crate) pool_router: Arc<ManagedPoolRouter>,
    pub(crate) quota_guards: Arc<QuotaGuardRegistry>,
}

#[async_trait::async_trait]
impl DelegationResolver for AppDelegationResolver {
    async fn resolve(&self, req: &DelegationResolveReq) -> Result<DelegationTarget, RuntimeError> {
        let db = self.db.clone();
        let pool_router = self.pool_router.clone();
        let quota_guards = self.quota_guards.clone();
        let req_clone = req.clone();
        tokio::task::spawn_blocking(move || {
            Self::resolve_delegation_sync(&db, &pool_router, &quota_guards, &req_clone)
        })
        .await
        .map_err(|e| RuntimeError::Internal(format!("delegation task failed: {e}")))?
    }
}

impl AppDelegationResolver {
    pub(crate) fn resolve_delegation_sync(
        db: &OsDb,
        pool_router: &ManagedPoolRouter,
        quota_guards: &QuotaGuardRegistry,
        req: &DelegationResolveReq,
    ) -> Result<DelegationTarget, RuntimeError> {
        if req.studio_id.trim().is_empty()
            || req.workspace_id.trim().is_empty()
            || req.role_id.trim().is_empty()
        {
            return Err(RuntimeError::Internal(
                "delegation request requires non-empty studio_id, workspace_id, and role_id".into(),
            ));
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
        if let Some(ref requested_emp) = req.employee_id {
            let trimmed = requested_emp.trim();
            if !trimmed.is_empty() {
                let emp = db
                    .employee(trimmed)
                    .map_err(|e| RuntimeError::Internal(e.to_string()))?
                    .ok_or_else(|| {
                        RuntimeError::Internal(format!("employee `{trimmed}` not found"))
                    })?;
                if emp.view_kind != req.studio_id
                    || emp
                        .workspace_id
                        .as_deref()
                        .is_some_and(|w| w != req.workspace_id)
                    || emp.role_id != req.role_id
                {
                    return Err(RuntimeError::Internal(format!(
                        "delegation target employee `{trimmed}` does not match (studio={}, workspace={}, role={})",
                        req.studio_id, req.workspace_id, req.role_id
                    )));
                }
            }
        }

        let plan = resolve_delegation_plan(db, Some(pool_router), Some(quota_guards), req)?;
        if let Some(ref resolved_emp) = plan.employee_id {
            let emp = db
                .employee(resolved_emp)
                .map_err(|e| RuntimeError::Internal(e.to_string()))?
                .ok_or_else(|| {
                    RuntimeError::Internal(format!("employee `{resolved_emp}` not found"))
                })?;
            if emp.view_kind != req.studio_id
                || emp
                    .workspace_id
                    .as_deref()
                    .is_some_and(|w| w != req.workspace_id)
                || emp.role_id != req.role_id
            {
                return Err(RuntimeError::Internal(format!(
                    "resolved employee `{resolved_emp}` does not match (studio={}, workspace={}, role={})",
                    req.studio_id, req.workspace_id, req.role_id
                )));
            }
        }

        Ok(DelegationTarget {
            studio_id: req.studio_id.clone(),
            workspace_id: req.workspace_id.clone(),
            role_id: req.role_id.clone(),
            employee_id: plan.employee_id,
            track: plan.track,
        })
    }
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
