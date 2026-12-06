//! Explicit compatibility transport for the legacy control worker and RPC mocks.
//! A Node transport starts on its first RPC and multiplexes frames until shutdown.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::protocol::{
    CodecError, JsonRpcId, JsonRpcRequest, JsonRpcResponse, decode_response_line, encode_line,
};

/// Default per-call timeout.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// Default worker boot timeout.
pub const DEFAULT_SPAWN_TIMEOUT: Duration = Duration::from_secs(30);

/// Transport-level failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportError {
    /// The child process could not be spawned or died.
    Worker(String),
    /// The worker did not answer within the deadline.
    Timeout(String),
    /// A frame could not be encoded / decoded.
    Codec(CodecError),
    /// The worker answered with a JSON-RPC error object.
    Rpc {
        /// Error code.
        code: i32,
        /// Error message.
        message: String,
    },
    /// The worker answered, but with a different id than requested.
    IdMismatch {
        /// Id we sent.
        expected: String,
        /// Id we got back.
        actual: String,
    },
    /// The worker is not attached (e.g. no `node` binary configured).
    NotAttached(String),
    /// No transport is installed at all (mock mode).
    NoTransport,
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Worker(m) => write!(f, "video worker failed: {m}"),
            Self::Timeout(m) => write!(f, "video worker timed out: {m}"),
            Self::Codec(e) => write!(f, "video worker codec error: {e}"),
            Self::Rpc { code, message } => write!(f, "video worker rpc error {code}: {message}"),
            Self::IdMismatch { expected, actual } => {
                write!(
                    f,
                    "video worker id mismatch: expected {expected}, got {actual}"
                )
            }
            Self::NotAttached(m) => write!(f, "video worker not attached: {m}"),
            Self::NoTransport => write!(f, "no video worker transport installed"),
        }
    }
}

impl std::error::Error for TransportError {}

impl From<CodecError> for TransportError {
    fn from(err: CodecError) -> Self {
        Self::Codec(err)
    }
}

/// One JSON-RPC round-trip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcCall {
    /// Method name (bridge-side alias or canonical worker method).
    pub method: String,
    /// Object params.
    pub params: Value,
    /// Per-call timeout override.
    pub timeout: Option<Duration>,
}

impl RpcCall {
    /// Builds a call with the default timeout.
    pub fn new(method: impl Into<String>, params: Value) -> Self {
        Self {
            method: method.into(),
            params,
            timeout: None,
        }
    }

    /// Overrides the timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }
}

/// Object-safe worker transport.
#[async_trait]
pub trait WorkerTransport: Send + Sync {
    /// Stable transport id (`node-stdio`, `mock`, ...).
    fn id(&self) -> &'static str;

    /// Performs one JSON-RPC round-trip and returns the `result` payload.
    async fn call(&self, call: RpcCall) -> Result<Value, TransportError>;

    /// Best-effort shutdown (closes stdin, waits for the child to exit).
    async fn shutdown(&self) -> Result<(), TransportError> {
        Ok(())
    }
}

/// Transport that fails every call with a fixed reason.
///
/// Used when no `node` binary is configured, so the failure is explicit rather
/// than a silent empty result.
#[derive(Clone, Debug)]
pub struct UnavailableTransport {
    reason: String,
}

impl UnavailableTransport {
    /// Creates an unavailable transport with a human readable reason.
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

#[async_trait]
impl WorkerTransport for UnavailableTransport {
    fn id(&self) -> &'static str {
        "unavailable"
    }

    async fn call(&self, _call: RpcCall) -> Result<Value, TransportError> {
        Err(TransportError::NotAttached(self.reason.clone()))
    }
}

/// Scripted, in-memory transport for unit tests and offline UI development.
#[derive(Clone, Default)]
pub struct MockTransport {
    responses: Arc<StdMutex<HashMap<String, Value>>>,
    errors: Arc<StdMutex<HashMap<String, (i32, String)>>>,
    calls: Arc<Mutex<Vec<RpcCall>>>,
}

impl std::fmt::Debug for MockTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockTransport")
            .field(
                "methods",
                &self.responses.try_lock().map(|g| g.len()).unwrap_or(0),
            )
            .finish()
    }
}

impl MockTransport {
    /// Creates an empty mock.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a `result` payload for `method`.
    pub fn with_result(self, method: impl Into<String>, result: Value) -> Self {
        self.responses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(method.into(), result);
        self
    }

    /// Registers a JSON-RPC error for `method`.
    pub fn with_error(
        self,
        method: impl Into<String>,
        code: i32,
        message: impl Into<String>,
    ) -> Self {
        self.errors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(method.into(), (code, message.into()));
        self
    }

    /// Every call recorded so far.
    pub async fn recorded_calls(&self) -> Vec<RpcCall> {
        self.calls.lock().await.clone()
    }

    /// Number of recorded calls.
    pub async fn call_count(&self) -> usize {
        self.calls.lock().await.len()
    }
}

#[async_trait]
impl WorkerTransport for MockTransport {
    fn id(&self) -> &'static str {
        "mock"
    }

    async fn call(&self, call: RpcCall) -> Result<Value, TransportError> {
        self.calls.lock().await.push(call.clone());
        if let Some((code, message)) = self
            .errors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&call.method)
            .cloned()
        {
            return Err(TransportError::Rpc { code, message });
        }
        match self
            .responses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&call.method)
            .cloned()
        {
            Some(value) => Ok(value),
            None => Err(TransportError::Rpc {
                code: crate::protocol::RPC_ERR_METHOD_NOT_FOUND,
                message: format!(
                    "mock transport has no scripted response for `{}`",
                    call.method
                ),
            }),
        }
    }
}

/// Configuration for the Node child process.
#[derive(Clone, Debug)]
pub struct NodeWorkerConfig {
    /// `node` executable (name or absolute path).
    pub node_bin: String,
    /// Worker entry point (e.g. `workers/video-node/src/index.ts`).
    pub worker_entry: String,
    /// Working directory for the child.
    pub cwd: PathBuf,
    /// Extra argv passed before the entry point (e.g. `--experimental-strip-types`).
    pub node_args: Vec<String>,
    /// Extra environment variables.
    pub env: Vec<(String, String)>,
    /// Boot timeout.
    pub spawn_timeout: Duration,
    /// Default per-call timeout.
    pub call_timeout: Duration,
}

impl NodeWorkerConfig {
    /// Builds a config rooted at `cwd`.
    pub fn new(
        node_bin: impl Into<String>,
        worker_entry: impl Into<String>,
        cwd: impl Into<PathBuf>,
    ) -> Self {
        Self {
            node_bin: node_bin.into(),
            worker_entry: worker_entry.into(),
            cwd: cwd.into(),
            node_args: Vec::new(),
            env: Vec::new(),
            spawn_timeout: DEFAULT_SPAWN_TIMEOUT,
            call_timeout: DEFAULT_CALL_TIMEOUT,
        }
    }

    /// Adds node flags.
    pub fn with_node_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.node_args = args.into_iter().map(Into::into).collect();
        self
    }

    /// Adds environment entries.
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }
}

type Reply = Result<Value, TransportError>;
type Pending = Arc<StdMutex<HashMap<JsonRpcId, oneshot::Sender<Reply>>>>;

struct PendingCall {
    id: JsonRpcId,
    pending: Pending,
}

impl Drop for PendingCall {
    fn drop(&mut self) {
        self.pending.lock().unwrap().remove(&self.id);
    }
}

struct NodeChild {
    frames: mpsc::Sender<(JsonRpcId, String)>,
    pending: Pending,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

/// Lazily-spawned Node 24 control worker over NDJSON stdio.
pub struct NodeWorkerTransport {
    config: NodeWorkerConfig,
    child: Mutex<Option<NodeChild>>,
    next_id: AtomicI64,
}

impl std::fmt::Debug for NodeWorkerTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeWorkerTransport")
            .field("node_bin", &self.config.node_bin)
            .field("worker_entry", &self.config.worker_entry)
            .field("cwd", &self.config.cwd)
            .finish()
    }
}

impl NodeWorkerTransport {
    /// Creates a transport; the child is spawned on the first call.
    pub fn new(config: NodeWorkerConfig) -> Self {
        Self {
            config,
            child: Mutex::new(None),
            next_id: AtomicI64::new(1),
        }
    }

    /// Read-only access to the configuration.
    pub fn config(&self) -> &NodeWorkerConfig {
        &self.config
    }

    fn next_id(&self) -> i64 {
        self.next_id.fetch_add(1, Ordering::SeqCst)
    }

    fn spawn_child(&self) -> Result<NodeChild, TransportError> {
        if !self.config.cwd.is_dir() {
            return Err(TransportError::NotAttached(format!(
                "worker cwd does not exist: {}",
                self.config.cwd.display()
            )));
        }

        let mut cmd = Command::new(&self.config.node_bin);
        cmd.args(&self.config.node_args)
            .arg(&self.config.worker_entry)
            .current_dir(&self.config.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        for (key, value) in &self.config.env {
            cmd.env(key, value);
        }
        // Keep the worker non-interactive and deterministic.
        cmd.env("NODE_NO_WARNINGS", "1");
        cmd.env("CI", "1");

        let mut child = cmd.spawn().map_err(|e| {
            TransportError::NotAttached(format!("cannot spawn `{}`: {e}", self.config.node_bin))
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| TransportError::Worker("worker stdin pipe unavailable".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| TransportError::Worker("worker stdout pipe unavailable".to_string()))?;

        let (frames, requests) = mpsc::channel(64);
        let (stop, stopped) = oneshot::channel();
        let pending = Pending::default();
        let task = tokio::spawn(Self::run_child(
            child,
            stdin,
            stdout,
            requests,
            pending.clone(),
            stopped,
            self.config.spawn_timeout,
        ));
        Ok(NodeChild {
            frames,
            pending,
            stop,
            task,
        })
    }

    async fn read_responses(stdout: ChildStdout, pending: &Pending) -> Result<(), TransportError> {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            let bytes = reader
                .read_line(&mut line)
                .await
                .map_err(|e| TransportError::Worker(format!("stdout read failed: {e}")))?;
            if bytes == 0 {
                return Err(TransportError::Worker("worker closed stdout".into()));
            }
            if !line.ends_with('\n') {
                return Err(
                    CodecError::MalformedResponse("unterminated response frame".into()).into(),
                );
            }
            if line.trim().is_empty() {
                continue;
            }
            let response = decode_response_line(&line)?;
            if response.id().is_null() {
                return Err(CodecError::MalformedResponse(
                    "worker response has no request id".into(),
                )
                .into());
            }
            if let Some(reply) = pending.lock().unwrap().remove(response.id()) {
                let result = match response {
                    JsonRpcResponse::Success { result, .. } => Ok(result),
                    JsonRpcResponse::Failure { error, .. } => Err(TransportError::Rpc {
                        code: error.code,
                        message: error.message,
                    }),
                };
                let _ = reply.send(result);
            }
        }
    }

    async fn write_frames(
        mut stdin: ChildStdin,
        requests: &mut mpsc::Receiver<(JsonRpcId, String)>,
        pending: &Pending,
    ) -> Result<(), TransportError> {
        while let Some((id, frame)) = requests.recv().await {
            if pending.lock().unwrap().contains_key(&id) {
                stdin
                    .write_all(frame.as_bytes())
                    .await
                    .map_err(|e| TransportError::Worker(format!("stdin write failed: {e}")))?;
                stdin
                    .flush()
                    .await
                    .map_err(|e| TransportError::Worker(format!("stdin flush failed: {e}")))?;
            }
        }
        Ok(())
    }

    async fn run_child(
        mut child: Child,
        stdin: ChildStdin,
        stdout: ChildStdout,
        mut requests: mpsc::Receiver<(JsonRpcId, String)>,
        pending: Pending,
        stopped: oneshot::Receiver<()>,
        shutdown_timeout: Duration,
    ) {
        // A caller can abandon its receiver, but only this task owns the pipes.
        // An NDJSON frame already being written always finishes on this child.
        let result = tokio::select! {
            result = Self::read_responses(stdout, &pending) => result,
            result = Self::write_frames(stdin, &mut requests, &pending) => result,
            _ = stopped => Ok(()),
        };
        // Mark this generation closed before waking waiters. Their next call
        // can spawn a new child even while the old one is being reaped.
        requests.close();
        if result.is_err() {
            let _ = child.start_kill();
        }
        let reason = result
            .err()
            .unwrap_or_else(|| TransportError::Worker("worker shut down".into()));
        for (_, reply) in pending.lock().unwrap().drain() {
            let _ = reply.send(Err(reason.clone()));
        }
        if tokio::time::timeout(shutdown_timeout, child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
        }
    }
}

#[async_trait]
impl WorkerTransport for NodeWorkerTransport {
    fn id(&self) -> &'static str {
        "node-stdio"
    }

    async fn call(&self, call: RpcCall) -> Result<Value, TransportError> {
        let id = JsonRpcId::Number(self.next_id());
        let request = JsonRpcRequest::new(id.clone(), call.method.clone(), call.params);
        let frame = encode_line(&request)?;
        let timeout = call.timeout.unwrap_or(self.config.call_timeout);
        let (frames, pending) = {
            let mut slot = self.child.lock().await;
            let child = match slot.as_ref() {
                Some(child) if !child.frames.is_closed() => child,
                _ => slot.insert(self.spawn_child()?),
            };
            (child.frames.clone(), child.pending.clone())
        };
        let (reply, receiver) = oneshot::channel();
        pending.lock().unwrap().insert(id.clone(), reply);
        let _registration = PendingCall {
            id: id.clone(),
            pending,
        };
        tokio::time::timeout(timeout, async {
            frames
                .send((id, frame))
                .await
                .map_err(|_| TransportError::Worker("worker input closed".into()))?;
            receiver
                .await
                .map_err(|_| TransportError::Worker("worker stopped before answering".into()))?
        })
        .await
        .map_err(|_| {
            TransportError::Timeout(format!(
                "no answer for `{}` within {timeout:?}",
                call.method
            ))
        })?
    }

    async fn shutdown(&self) -> Result<(), TransportError> {
        let child = self.child.lock().await.take();
        if let Some(child) = child {
            let _ = child.stop.send(());
            child
                .task
                .await
                .map_err(|e| TransportError::Worker(e.to_string()))?;
        }
        Ok(())
    }
}

/// Convenience: builds a transport from an entry path, defaulting `cwd` to its parent.
pub fn transport_for_entry(node_bin: &str, worker_entry: &str) -> NodeWorkerTransport {
    let entry = Path::new(worker_entry);
    let cwd = entry
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    NodeWorkerTransport::new(NodeWorkerConfig::new(node_bin, worker_entry, cwd))
}

#[cfg(test)]
mod tests;
