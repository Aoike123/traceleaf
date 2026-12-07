//! Protocol driver trait for external agent CLIs (ACP, Codex app-server, DSH).

use super::CliError;
use crate::{DeltaChannel, wire};
use os_pool::{CliProtocol, ResolvedCliDriver};
use serde_json::Value;
use std::path::Path;

pub(super) struct DriverSessionConfig<'a> {
    pub driver: &'a ResolvedCliDriver,
    pub cwd: &'a Path,
    pub model: Option<&'a str>,
    pub gate_url: &'a str,
    pub session_token: &'a str,
    pub endpoint: &'a str,
}

#[derive(Default)]
pub(super) struct DriverState {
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

pub(super) enum DriverAction {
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

pub(super) trait CliProtocolDriver: Send + Sync {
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

pub(super) fn driver_for(protocol: &CliProtocol) -> Box<dyn CliProtocolDriver> {
    match protocol {
        CliProtocol::Acp => Box::new(super::acp::AcpDriver),
        CliProtocol::CodexAppServer => Box::new(super::codex::CodexAppServerDriver),
        CliProtocol::DshHeadlessJson => Box::new(super::dsh::DshHeadlessDriver),
        CliProtocol::DshRpc => Box::new(super::dsh::DshRpcDriver),
    }
}
