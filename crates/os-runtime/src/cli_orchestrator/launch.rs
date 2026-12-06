//! Isolated CLI homes, scoped policy files and child process lifetime.

use crate::{CliBackend, RuntimeError, error, id};
use async_trait::async_trait;
use os_pool::CodexAccountRegistry;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
};

pub struct CliLaunch {
    #[cfg(test)]
    pub(crate) test_client: crate::mcp_http::TestClient,
    pub backend: CliBackend,
    pub home: PathBuf,
    pub account_id: String,
    pub accounts: Arc<CodexAccountRegistry>,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub gate_url: String,
    pub session_token: String,
}
impl CliLaunch {
    /// Recheck the live filesystem against the registry immediately before process launch.
    pub(super) fn verified_home(&self) -> Result<PathBuf, RuntimeError> {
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
        let home = studio_code::path_guard::resolve_real_root(&self.home).map_err(error)?;
        let overlaps_account = self
            .accounts
            .accounts()
            .into_iter()
            .filter(|a| a.enabled && a.account_id != self.account_id)
            .filter_map(|a| a.isolated_home.canonicalize().ok())
            .any(|other| {
                studio_code::path_guard::is_within(&other, &home)
                    || studio_code::path_guard::is_within(&home, &other)
            });
        if home != registered
            || overlaps_account
            || home.parent().is_none()
            || ["HOME", "USERPROFILE"]
                .iter()
                .filter_map(std::env::var_os)
                .filter_map(|p| studio_code::path_guard::resolve_real_root(Path::new(&p)).ok())
                .any(|p| p == home)
        {
            return Err(error("CLI account home is not isolated"));
        }
        Ok(home)
    }
}
pub fn isolated_env(home: &Path) -> BTreeMap<OsString, OsString> {
    let mut env = BTreeMap::new();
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
            && let Ok(path) = studio_code::path_guard::assert_within_root(parent, name)
        {
            let _ = std::fs::remove_file(path);
        }
    }
}
struct ProcessIo {
    _child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    _policy: Option<PolicyFile>,
}
impl Drop for ProcessIo {
    fn drop(&mut self) {
        let _ = self._child.start_kill();
    }
}
#[async_trait]
impl CliIo for ProcessIo {
    async fn send(&mut self, frame: Value) -> Result<(), RuntimeError> {
        let mut bytes = serde_json::to_vec(&frame).map_err(error)?;
        bytes.push(b'\n');
        self.stdin.write_all(&bytes).await.map_err(error)?;
        self.stdin.flush().await.map_err(error)
    }
    async fn recv(&mut self) -> Result<Value, RuntimeError> {
        let line = self
            .stdout
            .next_line()
            .await
            .map_err(error)?
            .ok_or_else(|| error("CLI closed stdout"))?;
        serde_json::from_str(&line).map_err(error)
    }
}
#[async_trait]
impl CliLauncher for ProcessCliLauncher {
    async fn launch(&self, c: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        let home = c.verified_home()?;
        let mut policy = None;
        let mut cmd = match c.backend {
            CliBackend::Codex => {
                let mut cmd = Command::new("codex");
                cmd.arg("app-server")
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
                cmd
            }
            CliBackend::Gemini => {
                let name = format!("{}.toml", id("studio-policy"));
                let path = home.join(&name);
                let rules = r#"[[rule]]
toolName = "*"
decision = "deny"
priority = 998

[[rule]]
mcpName = "studio"
decision = "allow"
priority = 999
"#;
                let mut policy_file =
                    studio_code::path_guard::create_workspace_file(&home, &name).map_err(error)?;
                policy = Some(PolicyFile(path.clone()));
                std::io::Write::write_all(&mut policy_file, rules.as_bytes()).map_err(error)?;
                let mut cmd = Command::new("gemini");
                cmd.args([
                    "--acp",
                    "--allowed-mcp-server-names",
                    "studio",
                    "--admin-policy",
                ])
                .arg(&path);
                if let Some(m) = &c.model {
                    cmd.arg("--model").arg(m);
                }
                cmd
            }
            CliBackend::Dsh => {
                let mut cmd = Command::new("dsh");
                cmd.args(["--stdio", "--sandbox", "read-only"]);
                cmd
            }
        };
        cmd.env_clear()
            .envs(isolated_env(&c.verified_home()?))
            .env("MERIDIAN_STUDIO_TOKEN", &c.session_token)
            .current_dir(&c.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(error)?;
        Ok(Box::new(ProcessIo {
            stdin: child.stdin.take().unwrap(),
            stdout: BufReader::new(child.stdout.take().unwrap()).lines(),
            _child: child,
            _policy: policy,
        }))
    }
}
