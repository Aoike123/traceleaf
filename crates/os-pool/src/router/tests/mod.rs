use std::collections::HashSet;
use std::time::Duration;

use super::*;
use crate::util::now_ms;
use crate::{
    CliAuthMode, CliBackend, CliProtocol, EndpointKind, EndpointKindFilter, EndpointOutcome,
    LlmProtocol, PoolAcquireRequest, QuotaWindowKind, RoutingStrategy,
};
use os_core::vault::FileCredentialVault;
use tokio_util::sync::CancellationToken;

fn token() -> CancellationToken {
    CancellationToken::new()
}

fn endpoint(id: &str, pool_id: &str, max_concurrency: u32) -> PoolEndpoint {
    PoolEndpoint {
        id: id.to_string(),
        pool_id: pool_id.to_string(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: format!("https://{id}.invalid"),
        },
        credential_ref: format!("vault:{id}"),
        models: vec!["gpt-4o".to_string()],
        weight: 100,
        max_concurrency,
        enabled: true,
    }
}

fn request(pool_id: &str, strategy: RoutingStrategy) -> PoolAcquireRequest {
    PoolAcquireRequest {
        pool_id: pool_id.to_string(),
        required_kind: None,
        model: None,
        thread_id: None,
        require_vision: false,
        strategy,
        exclude_endpoint_ids: HashSet::new(),
    }
}

fn host_auth_endpoint() -> PoolEndpoint {
    let mut cli = endpoint("cli-driver", "pool", 1);
    cli.credential_ref.clear();
    cli.endpoint_kind = EndpointKind::CliDriver {
        driver_id: "test-cli".into(),
        protocol: CliProtocol::Acp,
        command: "test-cli".into(),
        args: Vec::new(),
        auth_mode: CliAuthMode::HostAuth,
        isolated_home: None,
        account_id: None,
        api_key_env: None,
        base_url: None,
        api_protocol: None,
        extra_env: Default::default(),
        sandbox_args: Vec::new(),
    };
    cli
}

mod adaptive_resolution;
mod dispatch_and_generation;
mod dispatch_slots_and_guards;
mod publish_and_recovery;
mod routing_and_health;
mod sticky_and_adaptive;
mod strategies_and_breaker;
