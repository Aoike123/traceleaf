//! Protocol driver trait for external agent CLIs (ACP, Codex app-server, DSH).

use super::CliError;
use crate::{DeltaChannel, wire};
use os_pool::{CliProtocol, ResolvedCliDriver};
use serde_json::Value;
use std::{path::Path, sync::Arc};

pub struct DriverSessionConfig<'a> {
    pub driver: &'a ResolvedCliDriver,
    pub cwd: &'a Path,
    pub model: Option<&'a str>,
    pub gate_url: &'a str,
    pub session_token: &'a str,
    pub endpoint: &'a str,
}

#[derive(Default)]
pub struct DriverState {
    pub session_id: String,
    pub turn_id: String,
    pub prompt_id: u64,
    pub next_id: u64,
}

impl DriverState {
    pub fn new() -> Self {
        Self {
            next_id: 4,
            ..Default::default()
        }
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

pub enum DriverAction {
    Send(Value),
    SessionReady {
        session_id: String,
        selected_model: Option<String>,
    },
    TurnStarted,
    Delta {
        channel: DeltaChannel,
        text: String,
    },
    Usage {
        key: String,
        usage: wire::Usage,
    },
    TurnCompleted,
    SteerReply {
        request_id: u64,
        ok: bool,
    },
    VerifyReply {
        ok: bool,
    },
    Error(CliError),
}

pub trait CliProtocolDriver: Send + Sync {
    fn initialize_frame(&self) -> Option<Value>;

    fn format_image(&self, mime: &str, base64: &str) -> Value;

    fn prompt_frame(
        &self,
        id: u64,
        session_id: &str,
        text: &str,
        images: &[Value],
        effort: Option<&str>,
    ) -> Value;

    fn steer_frame(&self, id: u64, session_id: &str, turn_id: &str, text: &str) -> Option<Value>;

    fn cancel_frame(&self, id: u64, session_id: &str, turn_id: &str) -> Option<Value>;

    fn handle_frame(
        &self,
        msg: &Value,
        cfg: &DriverSessionConfig<'_>,
        state: &mut DriverState,
        steering_ids: &std::collections::BTreeMap<u64, String>,
        verify_id: Option<u64>,
    ) -> Vec<DriverAction>;

    /// True when the CLI exits after a single prompt (requires re-launch with `--session-id` for follow-ups).
    fn single_shot(&self) -> bool {
        false
    }
}

pub(super) fn rpc(id: u64, method: &str, params: Value) -> Value {
    serde_json::json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

pub type CliFrameDriver = dyn CliProtocolDriver;

#[derive(Clone)]
pub struct CliDriverRegistry {
    drivers: Vec<(CliProtocol, Arc<CliFrameDriver>)>,
    driver_overrides: Vec<(String, Arc<CliFrameDriver>)>,
}

impl Default for CliDriverRegistry {
    fn default() -> Self {
        Self {
            drivers: vec![
                (
                    CliProtocol::CodexAppServer,
                    Arc::new(super::codex::CodexAppServerDriver),
                ),
                (CliProtocol::Acp, Arc::new(super::acp::AcpDriver)),
                (CliProtocol::DshRpc, Arc::new(super::dsh::DshRpcDriver)),
                (
                    CliProtocol::DshHeadlessJson,
                    Arc::new(super::dsh::DshHeadlessDriver),
                ),
            ],
            driver_overrides: Vec::new(),
        }
    }
}

impl CliDriverRegistry {
    /// Install the frame driver used for this protocol by subsequent sessions.
    pub fn register(&mut self, protocol: CliProtocol, driver: Arc<CliFrameDriver>) {
        if let Some((_, slot)) = self.drivers.iter_mut().find(|(p, _)| *p == protocol) {
            *slot = driver;
        } else {
            self.drivers.push((protocol, driver));
        }
    }

    /// Install a frame driver keyed by explicit `driver_id` (superseding protocol defaults).
    pub fn register_for_driver_id(
        &mut self,
        driver_id: impl Into<String>,
        driver: Arc<CliFrameDriver>,
    ) {
        let id = driver_id.into();
        if let Some((_, slot)) = self.driver_overrides.iter_mut().find(|(d, _)| *d == id) {
            *slot = driver;
        } else {
            self.driver_overrides.push((id, driver));
        }
    }

    #[must_use]
    pub fn get(&self, protocol: &CliProtocol) -> Option<&CliFrameDriver> {
        self.drivers
            .iter()
            .find(|(p, _)| p == protocol)
            .map(|(_, d)| d.as_ref())
    }

    /// Resolve a frame driver for `(protocol, driver_id)`, preferring explicit driver overrides.
    #[must_use]
    pub fn resolve(&self, protocol: &CliProtocol, driver_id: &str) -> Option<&CliFrameDriver> {
        self.driver_overrides
            .iter()
            .find(|(id, _)| id == driver_id)
            .map(|(_, d)| d.as_ref())
            .or_else(|| self.get(protocol))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_supplies_each_protocol_and_allows_replacement() {
        let mut drivers = CliDriverRegistry::default();
        for protocol in [
            CliProtocol::CodexAppServer,
            CliProtocol::Acp,
            CliProtocol::DshRpc,
            CliProtocol::DshHeadlessJson,
        ] {
            assert!(drivers.get(&protocol).is_some());
        }
        assert!(!drivers.get(&CliProtocol::Acp).unwrap().single_shot());
        drivers.register(
            CliProtocol::Acp,
            Arc::new(super::super::dsh::DshHeadlessDriver),
        );
        assert!(drivers.get(&CliProtocol::Acp).unwrap().single_shot());
    }
}
