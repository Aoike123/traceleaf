//! Isolated / host-auth CLI environments, scoped policy files and child process lifetime.

use crate::{RuntimeError, error, id};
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
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    process::{ChildStdin, Command},
};
use zeroize::Zeroizing;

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
}

impl CliLaunch {
    /// Validate or prepare the execution home directory according to `auth_mode`.
    pub(super) fn verified_home(&self) -> Result<Option<PathBuf>, RuntimeError> {
        match self.driver.auth_mode {
            CliAuthMode::HostAuth => Ok(None),
            CliAuthMode::ApiKeyIsolated => {
                if !self.home.is_absolute()
                    || self
                        .home
                        .components()
                        .any(|c| c == std::path::Component::ParentDir)
                {
                    return Err(error(
                        "CLI isolated home must be absolute and traversal-free",
                    ));
                }
                std::fs::create_dir_all(&self.home).map_err(error)?;
                let home = resolve_real_root(&self.home).map_err(error)?;
                if home.parent().is_none()
                    || ["HOME", "USERPROFILE"]
                        .iter()
                        .filter_map(std::env::var_os)
                        .filter_map(|p| resolve_real_root(Path::new(&p)).ok())
                        .any(|p| p == home)
                {
                    return Err(error("CLI API-key home cannot be the host HOME"));
                }
                Ok(Some(home))
            }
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

struct ProcessIo {
    _child: AsyncProcessTree,
    stdin: Option<ChildStdin>,
    stdout: stream::BoxStream<'static, std::io::Result<String>>,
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
        let line = self
            .stdout
            .try_next()
            .await
            .map_err(error)?
            .ok_or_else(|| error("CLI closed stdout"))?;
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

fn dsh_api_name(protocol: Option<&LlmProtocol>) -> &'static str {
    match protocol {
        Some(LlmProtocol::OpenaiResponses) => "openai-responses",
        Some(LlmProtocol::AnthropicMessages) => "anthropic",
        _ => "openai-completions",
    }
}

fn yaml_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

fn build_dsh_patch_yaml(c: &CliLaunch, api_key_env: Option<&str>) -> String {
    let provider_id = "meridian_provider";
    let base_url = c
        .driver
        .base_url
        .as_deref()
        .unwrap_or("https://api.deepseek.com/v1");
    let model = c.model.as_deref().unwrap_or("deepseek-chat");
    let api = dsh_api_name(c.driver.api_protocol.as_ref());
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
    lines.join("\n") + "\n"
}

#[async_trait]
impl CliLauncher for ProcessCliLauncher {
    async fn launch(&self, c: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        let home = c.verified_home()?;
        let mut policy = None;
        let driver = &c.driver;
        let mut env = match (&driver.auth_mode, &home) {
            (CliAuthMode::HostAuth, _) => host_auth_env(&driver.extra_env),
            (_, Some(dir)) => {
                let mut e = isolated_env(dir);
                for (k, v) in &driver.extra_env {
                    if k != "MERIDIAN_STUDIO_TOKEN" {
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
        env.insert("MERIDIAN_STUDIO_TOKEN".into(), c.session_token.as_str().into());

        let mut cmd = Command::new(resolve_cli_command(&driver.command));
        let close_stdin_after_send = driver.protocol == CliProtocol::DshHeadlessJson;

        match driver.protocol {
            CliProtocol::CodexAppServer => {
                if driver.args.is_empty() {
                    cmd.arg("app-server");
                } else {
                    cmd.args(&driver.args);
                }
                cmd.args(&driver.sandbox_args)
                    .args([
                        "-c",
                        "sandbox_mode=\"read-only\"",
                        "-c",
                        "approval_policy=\"never\"",
                    ])
                    .arg("-c")
                    .arg(format!(
                        "mcp_servers={{studio={{url={},bearer_token_env_var=\"MERIDIAN_STUDIO_TOKEN\",tool_timeout_sec=86400}}}}",
                        json!(c.gate_url)
                    ));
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
                    let mut policy_file = create_workspace_file(dir, &name).map_err(error)?;
                    policy = Some(PolicyFile(path.clone()));
                    std::io::Write::write_all(&mut policy_file, rules.as_bytes()).map_err(error)?;
                    cmd.args(["--allowed-mcp-server-names", "studio", "--admin-policy"])
                        .arg(&path);
                    if let Some(m) = &c.model {
                        cmd.arg("--model").arg(m);
                    }
                } else if driver.driver_id == "agy"
                    && let Some(dir) = &home
                {
                    cmd.arg("--app-data-dir").arg(dir);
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
                    c.api_secret
                        .as_ref()
                        .and_then(|_| driver.api_key_env.as_deref()),
                );
                let mut patch_file = create_workspace_file(dir, &name).map_err(error)?;
                policy = Some(PolicyFile(path.clone()));
                std::io::Write::write_all(&mut patch_file, yaml.as_bytes()).map_err(error)?;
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
                    .args(["--permission-mode", "read-only", "--approval-policy", "never"]);
                if let Some(sid) = &c.resume_session_id {
                    cmd.args(["--session-id", sid]);
                }
                cmd.arg("-");
            }
        }

        cmd.env_clear()
            .envs(env)
            .current_dir(&c.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = AsyncProcessTree::spawn(&mut cmd).await.map_err(error)?;
        let stdout = child.child_mut().stdout.take().ok_or_else(|| error("CLI stdout unavailable"))?;
        Ok(Box::new(ProcessIo {
            stdin: child.child_mut().stdin.take(),
            stdout: stdout_lines(BufReader::new(stdout)),
            _child: child,
            _policy: policy,
            close_stdin_after_send,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;

    #[tokio::test]
    async fn interrupted_recv_resumes_a_partial_cli_line() {
        let (read, mut write) = tokio::io::duplex(128);
        let mut lines = stdout_lines(BufReader::new(read));
        write.write_all(b"first ").await.unwrap();
        assert!(lines.try_next().now_or_never().is_none());
        write.write_all(b"frame\n").await.unwrap();
        assert_eq!(
            lines.try_next().await.unwrap().as_deref(),
            Some("first frame")
        );
    }
}
