//! Isolated / host-auth CLI environments, scoped policy files and child process lifetime.

use crate::{RuntimeError, SubagentPolicy, TurnGuardrails, error, id};
use async_trait::async_trait;
use futures_util::{StreamExt, TryStreamExt, stream};
use os_core::path_guard::{
    assert_within_root, create_workspace_file, is_within, resolve_real_root,
};
use os_core::process::{AsyncProcessTree, DEFAULT_MAX_LINE_BYTES, read_bounded_line};
use os_pool::{
    CliAuthMode, CliBackend, CliProtocol, CodexAccountRegistry, LlmProtocol, ResolvedCliDriver,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStderr, ChildStdin, Command},
};
use zeroize::Zeroizing;

#[derive(Clone)]
pub struct CliLaunch {
    #[cfg(test)]
    pub(crate) test_client: crate::mcp_http::TestClient,
    pub backend: CliBackend,
    pub driver: ResolvedCliDriver,
    pub home: PathBuf,
    pub account_id: String,
    pub accounts: Arc<CodexAccountRegistry>,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub gate_url: String,
    pub session_token: String,
    pub api_secret: Option<Zeroizing<String>>,
    pub resume_session_id: Option<String>,
    pub guardrails: TurnGuardrails,
}

impl CliLaunch {
    #[must_use]
    pub fn codex_args(&self) -> Vec<String> {
        let mut args = self.driver.args.clone();
        if args.is_empty() {
            args.push("app-server".into());
        }
        args.extend_from_slice(&self.driver.sandbox_args);
        let mut config = |value: &str| args.extend(["-c".to_owned(), value.to_owned()]);
        config("sandbox_mode=\"read-only\"");
        config("approval_policy=\"never\"");
        if !self.guardrails.codex_network_access {
            config("sandbox_workspace_write.network_access=false");
            config("web_search=\"disabled\"");
        }
        match self.guardrails.subagent_policy {
            SubagentPolicy::Auto => {}
            SubagentPolicy::Always => config("features.multi_agent=true"),
            SubagentPolicy::Off => config("features.multi_agent=false"),
        }
        config(&format!(
            "mcp_servers={{studio={{url={},bearer_token_env_var=\"MERIDIAN_STUDIO_TOKEN\",tool_timeout_sec={}}}}}",
            json!(self.gate_url),
            self.guardrails.timeout_seconds,
        ));
        args
    }

    /// Validate or prepare the execution home directory according to `auth_mode`.
    pub(crate) fn verified_home(&self) -> Result<Option<PathBuf>, RuntimeError> {
        if self.driver.driver_id == "agy" && self.driver.auth_mode == CliAuthMode::HostAuth {
            return Err(RuntimeError::InvalidArgument(
                "agy CLI driver must use isolated_home auth_mode (host_auth is forbidden)".into(),
            ));
        }
        match self.driver.auth_mode {
            CliAuthMode::HostAuth => Ok(None),
            CliAuthMode::ApiKeyIsolated => verify_probe_home(&self.home).map(Some),
            CliAuthMode::IsolatedHome => {
                if !self.home.is_absolute()
                    || self
                        .home
                        .components()
                        .any(|c| c == std::path::Component::ParentDir)
                {
                    return Err(error(
                        "CLI account home must be absolute and traversal-free",
                    ));
                }
                let registered = self
                    .accounts
                    .verify_isolated_home_unique(&self.account_id)
                    .map_err(error)?;
                let home = resolve_real_root(&self.home).map_err(error)?;
                let overlaps_account = self
                    .accounts
                    .accounts()
                    .into_iter()
                    .filter(|a| a.enabled && a.account_id != self.account_id)
                    .filter_map(|a| a.isolated_home.canonicalize().ok())
                    .any(|other| is_within(&other, &home) || is_within(&home, &other));
                if home != registered
                    || overlaps_account
                    || home.parent().is_none()
                    || ["HOME", "USERPROFILE"]
                        .iter()
                        .filter_map(std::env::var_os)
                        .filter_map(|p| resolve_real_root(Path::new(&p)).ok())
                        .any(|p| p == home)
                {
                    return Err(error("CLI account home is not isolated"));
                }
                Ok(Some(home))
            }
        }
    }
}

/// Validates and creates an isolated CLI home directory for probing or API-key execution.
///
/// # Errors
/// Returns [`RuntimeError`] if `home` is relative, contains `..`, or matches host `HOME`/`USERPROFILE`.
pub fn verify_probe_home(home: &Path) -> Result<PathBuf, RuntimeError> {
    if !home.is_absolute()
        || home
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(error(
            "CLI isolated home must be absolute and traversal-free",
        ));
    }
    std::fs::create_dir_all(home).map_err(error)?;
    let resolved = resolve_real_root(home).map_err(error)?;
    if resolved.parent().is_none()
        || ["HOME", "USERPROFILE"]
            .iter()
            .filter_map(std::env::var_os)
            .filter_map(|p| resolve_real_root(Path::new(&p)).ok())
            .any(|p| p == resolved)
    {
        return Err(error("CLI isolated home cannot be the host HOME"));
    }
    Ok(resolved)
}

fn copy_base_env(env: &mut BTreeMap<OsString, OsString>) {
    for key in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "ComSpec",
        "PATHEXT",
        "TMP",
        "TEMP",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "TERM",
    ] {
        if let Some(v) = std::env::var_os(key) {
            env.insert(key.into(), v);
        }
    }
}

#[must_use]
pub fn isolated_env(home: &Path) -> BTreeMap<OsString, OsString> {
    let mut env = BTreeMap::new();
    copy_base_env(&mut env);
    for key in [
        "HOME",
        "USERPROFILE",
        "CODEX_HOME",
        "GEMINI_CLI_HOME",
        "DSH_HOME",
    ] {
        env.insert(key.into(), home.into());
    }
    for (key, dir) in [
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("APPDATA", "AppData/Roaming"),
        ("LOCALAPPDATA", "AppData/Local"),
    ] {
        env.insert(key.into(), home.join(dir).into_os_string());
    }
    env
}

#[must_use]
pub fn host_auth_env(extra_env: &BTreeMap<String, String>) -> BTreeMap<OsString, OsString> {
    let mut env = BTreeMap::new();
    copy_base_env(&mut env);
    // Keep only host credential/profile directories; do not inherit arbitrary API keys.
    for key in [
        "HOME",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
    ] {
        if let Some(v) = std::env::var_os(key) {
            env.insert(key.into(), v);
        }
    }
    for (k, v) in extra_env {
        if k != "MERIDIAN_STUDIO_TOKEN" {
            env.insert(k.into(), v.into());
        }
    }
    env
}

#[async_trait]
pub trait CliIo: Send {
    async fn send(&mut self, frame: Value) -> Result<(), RuntimeError>;
    /// Must be cancellation-safe. A steer can interrupt the wait for a line.
    async fn recv(&mut self) -> Result<Value, RuntimeError>;
}

#[async_trait]
pub trait CliLauncher: Send + Sync {
    async fn launch(&self, config: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError>;
}

pub struct ProcessCliLauncher;

struct PolicyFile(PathBuf);

impl Drop for PolicyFile {
    fn drop(&mut self) {
        if let (Some(parent), Some(name)) =
            (self.0.parent(), self.0.file_name().and_then(|n| n.to_str()))
            && let Ok(path) = assert_within_root(parent, name)
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

const STDERR_TAIL_BYTES: usize = 4096;

struct StderrTail {
    bytes: VecDeque<u8>,
    truncated: bool,
}

impl StderrTail {
    fn new() -> Self {
        Self {
            bytes: VecDeque::with_capacity(STDERR_TAIL_BYTES),
            truncated: false,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        if chunk.len() >= STDERR_TAIL_BYTES {
            if !self.bytes.is_empty() || chunk.len() > STDERR_TAIL_BYTES {
                self.truncated = true;
            }
            self.bytes.clear();
            self.bytes.extend(&chunk[chunk.len() - STDERR_TAIL_BYTES..]);
            return;
        }
        let overflow = (self.bytes.len() + chunk.len()).saturating_sub(STDERR_TAIL_BYTES);
        if overflow > 0 {
            self.truncated = true;
            self.bytes.drain(..overflow);
        }
        self.bytes.extend(chunk);
    }

    fn format_tail(&self) -> Option<String> {
        if self.bytes.is_empty() {
            return None;
        }
        let mut slice: Vec<u8> = self.bytes.iter().copied().collect();
        if self.truncated {
            let first_valid = slice
                .iter()
                .position(|&b| (b & 0b1100_0000) != 0b1000_0000)
                .unwrap_or(slice.len());
            slice.drain(..first_valid);
        }
        let text = String::from_utf8_lossy(&slice);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(if self.truncated {
            format!("...{trimmed}")
        } else {
            trimmed.to_owned()
        })
    }
}

struct StderrCapture {
    tail: Arc<std::sync::Mutex<StderrTail>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl StderrCapture {
    async fn finish_tail(&mut self) -> Option<String> {
        if let Some(mut task) = self.task.take()
            && tokio::time::timeout(std::time::Duration::from_millis(100), &mut task)
                .await
                .is_err()
        {
            task.abort();
        }
        self.tail.lock().ok().and_then(|guard| guard.format_tail())
    }
}

impl Drop for StderrCapture {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

fn spawn_stderr_tail(mut stderr: ChildStderr) -> StderrCapture {
    let tail = Arc::new(std::sync::Mutex::new(StderrTail::new()));
    let tail_bg = tail.clone();
    let task = tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        while let Ok(n) = stderr.read(&mut buf).await {
            if n == 0 {
                break;
            }
            if let Ok(mut guard) = tail_bg.lock() {
                guard.push(&buf[..n]);
            }
        }
    });
    StderrCapture {
        tail,
        task: Some(task),
    }
}

struct ProcessIo {
    _child: AsyncProcessTree,
    stdin: Option<ChildStdin>,
    stdout: stream::BoxStream<'static, std::io::Result<String>>,
    stderr: Option<StderrCapture>,
    _policy: Option<PolicyFile>,
    close_stdin_after_send: bool,
}

// Keep a partially consumed bounded read alive when a steer interrupts recv().
fn stdout_lines(
    reader: impl tokio::io::AsyncBufRead + Send + Unpin + 'static,
) -> stream::BoxStream<'static, std::io::Result<String>> {
    stream::try_unfold(reader, |mut stdout| async move {
        Ok(read_bounded_line(&mut stdout, DEFAULT_MAX_LINE_BYTES)
            .await?
            .map(|line| (line, stdout)))
    })
    .boxed()
}

#[async_trait]
impl CliIo for ProcessIo {
    async fn send(&mut self, frame: Value) -> Result<(), RuntimeError> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(error("CLI stdin already closed"));
        };
        let mut bytes = if self.close_stdin_after_send && frame["type"] == "dsh_prompt" {
            frame["prompt"].as_str().unwrap_or("").as_bytes().to_vec()
        } else {
            serde_json::to_vec(&frame).map_err(error)?
        };
        bytes.push(b'\n');
        stdin.write_all(&bytes).await.map_err(error)?;
        stdin.flush().await.map_err(error)?;
        if self.close_stdin_after_send {
            drop(self.stdin.take());
        }
        Ok(())
    }

    async fn recv(&mut self) -> Result<Value, RuntimeError> {
        let line = match self.stdout.try_next().await {
            Ok(Some(line)) => line,
            Ok(None) => {
                let stderr = match self.stderr.as_mut() {
                    Some(capture) => capture.finish_tail().await,
                    None => None,
                };
                return Err(match stderr {
                    Some(detail) => error(format!("CLI closed stdout (stderr: {detail})")),
                    None => error("CLI closed stdout"),
                });
            }
            Err(err) => return Err(error(err)),
        };
        serde_json::from_str(&line).map_err(error)
    }
}

fn resolve_cli_command(command: &str) -> OsString {
    #[cfg(windows)]
    if command == "agy"
        && let Some(local) = std::env::var_os("LOCALAPPDATA")
    {
        let candidate = PathBuf::from(local).join("agy").join("bin").join("agy.exe");
        if candidate.is_file() {
            return candidate.into_os_string();
        }
    }
    OsString::from(command)
}

fn dsh_api_name(protocol: Option<&LlmProtocol>) -> Result<&'static str, RuntimeError> {
    match protocol {
        None | Some(LlmProtocol::OpenaiCompletions | LlmProtocol::GoogleGenerativeAi) => {
            Ok("openai-completions")
        }
        Some(LlmProtocol::OpenaiResponses) => Ok("openai-responses"),
        Some(LlmProtocol::AnthropicMessages) => Ok("anthropic"),
        Some(LlmProtocol::Unknown(proto)) => {
            Err(error(format!("unsupported LLM protocol `{proto}`")))
        }
    }
}

fn yaml_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

fn build_dsh_patch_yaml(c: &CliLaunch, api_key_env: Option<&str>) -> Result<String, RuntimeError> {
    let provider_id = "meridian_provider";
    let base_url = c
        .driver
        .base_url
        .as_deref()
        .unwrap_or("https://api.deepseek.com/v1");
    let model = c.model.as_deref().unwrap_or("deepseek-chat");
    let api = dsh_api_name(c.driver.api_protocol.as_ref())?;
    let mut lines = vec![
        "- id: models".to_string(),
        "  config:".to_string(),
        "    providers:".to_string(),
        format!("      {provider_id}:"),
        format!("        displayName: {}", yaml_quote(&c.driver.driver_id)),
        format!("        api: {}", yaml_quote(api)),
        format!("        baseURL: {}", yaml_quote(base_url)),
    ];
    if let Some(env_name) = api_key_env {
        lines.push(format!("        apiKeyEnv: {}", yaml_quote(env_name)));
    }
    lines.extend([
        "        models:".to_string(),
        format!("          - id: {}", yaml_quote(model)),
        "- id: agent-default-model".to_string(),
        "  config:".to_string(),
        format!("    provider: {}", yaml_quote(provider_id)),
        format!("    model: {}", yaml_quote(model)),
        "- id: mcp-servers".to_string(),
        "  config:".to_string(),
        "    servers:".to_string(),
        "      studio:".to_string(),
        "        type: \"http\"".to_string(),
        format!("        url: {}", yaml_quote(&c.gate_url)),
        "        headers:".to_string(),
        format!(
            "          Authorization: {}",
            yaml_quote(&format!("Bearer {}", c.session_token))
        ),
    ]);
    Ok(lines.join("\n") + "\n")
}

fn is_protected_isolation_env_key(key: &str) -> bool {
    matches!(
        key.to_ascii_uppercase().as_str(),
        "MERIDIAN_STUDIO_TOKEN"
            | "HOME"
            | "USERPROFILE"
            | "CODEX_HOME"
            | "GEMINI_CLI_HOME"
            | "DSH_HOME"
            | "XDG_CONFIG_HOME"
            | "XDG_DATA_HOME"
            | "XDG_CACHE_HOME"
            | "APPDATA"
            | "LOCALAPPDATA"
    )
}

fn build_launch_env(
    c: &CliLaunch,
    home: Option<&Path>,
) -> Result<BTreeMap<OsString, OsString>, RuntimeError> {
    let driver = &c.driver;
    let mut env = match (&driver.auth_mode, home) {
        (CliAuthMode::HostAuth, _) => host_auth_env(&driver.extra_env),
        (_, Some(dir)) => {
            let mut e = isolated_env(dir);
            for (k, v) in &driver.extra_env {
                if !is_protected_isolation_env_key(k) {
                    e.insert(k.into(), v.into());
                }
            }
            e
        }
        (_, None) => return Err(error("isolated home required by CLI auth_mode")),
    };

    if driver.auth_mode == CliAuthMode::ApiKeyIsolated
        && let (Some(env_name), Some(secret)) = (&driver.api_key_env, &c.api_secret)
    {
        env.insert(env_name.into(), secret.as_str().into());
    }
    env.insert(
        "MERIDIAN_STUDIO_TOKEN".into(),
        c.session_token.as_str().into(),
    );
    Ok(env)
}

#[async_trait]
impl CliLauncher for ProcessCliLauncher {
    async fn launch(&self, c: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        let home = c.verified_home()?;
        let mut policy = None;
        let driver = &c.driver;
        let mut env = build_launch_env(c, home.as_deref())?;

        let mut cmd = Command::new(resolve_cli_command(&driver.command));
        let close_stdin_after_send = driver.protocol == CliProtocol::DshHeadlessJson;

        match driver.protocol {
            CliProtocol::CodexAppServer => {
                cmd.args(c.codex_args());
            }
            CliProtocol::Acp => {
                cmd.args(&driver.args).args(&driver.sandbox_args);
                if driver.driver_id == "gemini" {
                    let Some(dir) = &home else {
                        return Err(error("gemini policy requires an isolated home"));
                    };
                    let name = format!("{}.toml", id("studio-policy"));
                    let path = dir.join(&name);
                    let rules = r#"[[rule]]
toolName = "*"
decision = "deny"
priority = 998

[[rule]]
mcpName = "studio"
decision = "allow"
priority = 999
"#;
                    let dir_owned = dir.clone();
                    let name_owned = name.clone();
                    let path_for_write = path.clone();
                    let rules_bytes = rules.as_bytes().to_vec();
                    let written_policy = tokio::task::spawn_blocking(move || {
                        let mut policy_file = create_workspace_file(&dir_owned, &name_owned)?;
                        let guard = PolicyFile(path_for_write);
                        std::io::Write::write_all(&mut policy_file, &rules_bytes)
                            .map_err(|e| os_core::OsError::Storage(e.to_string()))?;
                        Ok::<_, os_core::OsError>(guard)
                    })
                    .await
                    .map_err(error)?
                    .map_err(RuntimeError::from)?;
                    policy = Some(written_policy);
                    cmd.args(["--allowed-mcp-server-names", "studio", "--admin-policy"])
                        .arg(&path);
                    if let Some(m) = &c.model {
                        cmd.arg("--model").arg(m);
                    }
                } else if driver.driver_id == "agy" {
                    if let Some(dir) = &home {
                        cmd.arg("--app-data-dir").arg(dir);
                    }
                } else {
                    // Custom ACP drivers must enforce either explicit sandbox arguments
                    // or an isolated home/environment; never launch unsandboxed host-auth ACP.
                    let has_sandbox_args = driver.sandbox_args.iter().any(|a| !a.trim().is_empty());
                    if home.is_none() && !has_sandbox_args {
                        return Err(error(
                            "custom ACP CLI driver requires non-empty sandbox_args or isolated auth_mode",
                        ));
                    }
                    if let Some(dir) = &home {
                        env.insert("MERIDIAN_ACP_ISOLATED_HOME".into(), dir.into());
                    }
                }
            }
            CliProtocol::DshRpc => {
                if driver.args.is_empty() {
                    cmd.args(["--stdio", "--sandbox", "read-only"]);
                } else {
                    cmd.args(&driver.args);
                }
                cmd.args(&driver.sandbox_args);
            }
            CliProtocol::DshHeadlessJson => {
                let Some(dir) = &home else {
                    return Err(error("DSH headless mode requires an isolated home"));
                };
                let name = format!("{}.patch.yml", id("meridian-dsh"));
                let path = dir.join(&name);
                let yaml = build_dsh_patch_yaml(
                    c,
                    c.api_secret.as_ref().and(driver.api_key_env.as_deref()),
                )?;
                let dir_owned = dir.clone();
                let name_owned = name.clone();
                let path_for_write = path.clone();
                let yaml_bytes = yaml.into_bytes();
                let written_policy = tokio::task::spawn_blocking(move || {
                    let mut patch_file = create_workspace_file(&dir_owned, &name_owned)?;
                    let guard = PolicyFile(path_for_write);
                    std::io::Write::write_all(&mut patch_file, &yaml_bytes)
                        .map_err(|e| os_core::OsError::Storage(e.to_string()))?;
                    Ok::<_, os_core::OsError>(guard)
                })
                .await
                .map_err(error)?
                .map_err(RuntimeError::from)?;
                policy = Some(written_policy);
                env.insert("DSH_PERMISSION_MODE".into(), "read-only".into());
                env.insert("DSH_TELEMETRY_DISABLED".into(), "1".into());
                if driver.args.is_empty() {
                    cmd.args(["--profile", "headless", "--json"]);
                } else {
                    cmd.args(&driver.args);
                }
                cmd.args(&driver.sandbox_args)
                    .arg("--patch")
                    .arg(&path)
                    .args([
                        "--permission-mode",
                        "read-only",
                        "--approval-policy",
                        "never",
                    ]);
                if let Some(sid) = &c.resume_session_id {
                    cmd.args(["--session-id", sid]);
                }
                cmd.arg("-");
            }
            CliProtocol::Custom(ref custom_proto) => {
                let has_sandbox_args = driver.sandbox_args.iter().any(|a| !a.trim().is_empty());
                if home.is_none() && !has_sandbox_args {
                    return Err(error(format!(
                        "custom CLI protocol `{custom_proto}` requires non-empty sandbox_args or isolated auth_mode"
                    )));
                }
                cmd.args(&driver.args).args(&driver.sandbox_args);
                if let Some(dir) = &home {
                    env.insert("MERIDIAN_ACP_ISOLATED_HOME".into(), dir.into());
                    env.insert("MERIDIAN_CLI_ISOLATED_HOME".into(), dir.into());
                }
            }
        }

        cmd.env_clear()
            .envs(env)
            .current_dir(&c.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = AsyncProcessTree::spawn(&mut cmd).await.map_err(error)?;
        let stdout = child
            .child_mut()
            .stdout
            .take()
            .ok_or_else(|| error("CLI stdout unavailable"))?;
        let stderr = child.child_mut().stderr.take().map(spawn_stderr_tail);
        Ok(Box::new(ProcessIo {
            stdin: child.child_mut().stdin.take(),
            stdout: stdout_lines(BufReader::new(stdout)),
            stderr,
            _child: child,
            _policy: policy,
            close_stdin_after_send,
        }))
    }
}

#[cfg(test)]
mod tests;
