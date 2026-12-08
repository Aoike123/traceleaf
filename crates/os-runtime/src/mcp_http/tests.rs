use super::*;
use crate::{ScopedMcpGateConfig, id};
use os_core::OsError;
use os_governance::{LeaseManager, ResourceLease};
use os_studio_sdk::{
    PrepareWorkspaceReq, StudioContextBlock, StudioError, StudioManifest, StudioPlugin,
    StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
};
use tokio::sync::broadcast;

struct DummyStudio;
#[async_trait::async_trait]
impl StudioPlugin for DummyStudio {
    fn manifest(&self) -> StudioManifest {
        StudioManifest {
            id: "studio".into(),
            label: "Studio".into(),
            icon: String::new(),
            concurrency_mode: os_studio_sdk::ConcurrencyMode::ResourceLease,
            cost_unit_label: None,
        }
    }
    async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
        Ok(vec![])
    }
    async fn call_tool(
        &self,
        _: &StudioSessionCtx,
        _: ToolCall,
    ) -> Result<ToolResult, StudioError> {
        unreachable!()
    }
    async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
        Ok(())
    }
    async fn render_context(
        &self,
        _: &StudioSessionCtx,
    ) -> Result<StudioContextBlock, StudioError> {
        unreachable!()
    }
    fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
        vec![]
    }
    async fn verify_edits(
        &self,
        _: &StudioSessionCtx,
        _: &[String],
    ) -> Result<Vec<String>, StudioError> {
        Ok(vec![])
    }
    async fn prepare_workspace(
        &self,
        _: PrepareWorkspaceReq,
    ) -> Result<WorkspaceHandle, StudioError> {
        unreachable!()
    }
    async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
        Ok(())
    }
}

struct DummyLeases;
#[async_trait::async_trait]
impl LeaseManager for DummyLeases {
    async fn acquire(&self, _: &str, _: &str, _: &str, _: i64) -> Result<ResourceLease, OsError> {
        unreachable!()
    }
    async fn renew(&self, _: &ResourceLease, _: i64) -> Result<(), OsError> {
        Ok(())
    }
    async fn release_handle(&self, _: &ResourceLease) -> Result<(), OsError> {
        Ok(())
    }
    async fn release_all_for_thread(&self, _: &str) -> Result<usize, OsError> {
        Ok(0)
    }
}

#[tokio::test]
async fn read_request_handles_split_header_boundary_and_rejects_oversized_header() {
    let (mut client, mut server) = tokio::io::duplex(4096);
    let write_task = tokio::spawn(async move {
        client
            .write_all(b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:80\r\nContent-Length: 2\r\n\r")
            .await
            .unwrap();
        tokio::task::yield_now().await;
        client.write_all(b"\n{}").await.unwrap();
    });
    let req = read_request(&mut server).await.unwrap();
    write_task.await.unwrap();
    assert_eq!(req.line, "POST /mcp HTTP/1.1");
    assert_eq!(req.body, b"{}");

    let (mut client, mut server) = tokio::io::duplex(32 * 1024);
    tokio::spawn(async move {
        let giant = vec![b'a'; 20 * 1024];
        let _ = client.write_all(&giant).await;
    });
    let err = read_request(&mut server).await.err().unwrap().to_string();
    assert!(
        err.contains("oversized MCP header"),
        "unexpected err: {err}"
    );
}

#[tokio::test]
async fn stalled_client_does_not_block_subsequent_mcp_request_or_close() {
    let token = "tok".to_owned();
    let gate = Arc::new(Mutex::new(
        ScopedMcpGate::new(
            ScopedMcpGateConfig {
                session_token: token.clone(),
                thread_id: "t1".into(),
                studio_id: "studio".into(),
                workspace_id: "ws".into(),
                max_verify_steer_retries: 1,
            },
            StudioSessionCtx {
                studio_id: "studio".into(),
                workspace_id: "ws".into(),
                root_path: std::env::temp_dir(),
                thread_id: "t1".into(),
                role_id: "coder".into(),
                focus_json: None,
            },
            Arc::new(DummyStudio),
            Arc::new(DummyLeases),
            None,
            broadcast::channel(8).0,
            id("turn"),
            4,
        )
        .unwrap(),
    ));
    let server = McpServer::start(gate, token, &CancellationToken::new())
        .await
        .unwrap();
    let addr = server.test_client.addr;

    let stalled = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect to local MCP test listener");

    let (reply, session) = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        server.test_client.post(
            json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{}}),
            None,
        ),
    )
    .await
    .expect("legitimate request must not wait for stalled client")
    .unwrap();
    assert!(reply["result"]["protocolVersion"].is_string());
    assert!(session.is_some());

    tokio::time::timeout(std::time::Duration::from_secs(1), server.close())
        .await
        .expect("server close must cancel stalled header reader immediately")
        .unwrap();
    drop(stalled);
}

#[derive(Clone)]
struct ConcurrentMcpStudio {
    entered_calls: Arc<std::sync::atomic::AtomicUsize>,
    active_writers: Arc<std::sync::atomic::AtomicUsize>,
    normalized: Arc<tokio::sync::Notify>,
    max_concurrent_writers: Arc<std::sync::atomic::AtomicUsize>,
    entered_notify: Arc<tokio::sync::Notify>,
    release_notify: Arc<tokio::sync::Notify>,
}

impl ConcurrentMcpStudio {
    fn new() -> Self {
        Self {
            entered_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            active_writers: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            normalized: Default::default(),
            max_concurrent_writers: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            entered_notify: Arc::new(tokio::sync::Notify::new()),
            release_notify: Arc::new(tokio::sync::Notify::new()),
        }
    }
}

#[async_trait::async_trait]
impl StudioPlugin for ConcurrentMcpStudio {
    fn manifest(&self) -> StudioManifest {
        StudioManifest {
            id: "studio".into(),
            label: "Studio".into(),
            icon: String::new(),
            concurrency_mode: os_studio_sdk::ConcurrencyMode::ResourceLease,
            cost_unit_label: None,
        }
    }
    async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
        Ok(vec![ToolDef {
            name: "write_item".into(),
            description: "writes a workspace item".into(),
            parameters_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "a": { "type": "integer" },
                    "b": { "type": "integer" }
                }
            }),
            is_write: true,
            is_concurrency_safe: false,
        }])
    }
    async fn call_tool(
        &self,
        _: &StudioSessionCtx,
        call: ToolCall,
    ) -> Result<ToolResult, StudioError> {
        let n = self
            .entered_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        let active = self
            .active_writers
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        self.max_concurrent_writers
            .fetch_max(active, std::sync::atomic::Ordering::SeqCst);
        self.entered_notify.notify_one();
        self.release_notify.notified().await;
        self.active_writers
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        if call.arguments["a"] == -1 {
            return Err(StudioError::Message("write result unknown".into()));
        }
        Ok(ToolResult {
            ok: true,
            content: vec![json!({
                "type": "text",
                "text": format!("wrote:call={n}:path={}", call.arguments["path"].as_str().unwrap_or(""))
            })],
            wrote_targets: vec![call.arguments["path"].as_str().unwrap_or("").to_owned()],
            workspace_released: false,
        })
    }
    async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
        Ok(())
    }
    async fn render_context(
        &self,
        _: &StudioSessionCtx,
    ) -> Result<StudioContextBlock, StudioError> {
        Ok(StudioContextBlock {
            guide: String::new(),
            state: "ok".into(),
            state_hash: "h1".into(),
        })
    }
    fn resolve_lease_keys(&self, _: &str, args: &Value) -> Vec<String> {
        let raw = args["path"].as_str().unwrap_or("default.txt");
        vec![format!("ws:{raw}")]
    }
    fn normalize_lease_key(
        &self,
        _root_path: &std::path::Path,
        key: &str,
    ) -> Result<String, StudioError> {
        let trimmed = key.strip_prefix("ws:").unwrap_or(key);
        let mut parts: Vec<&str> = Vec::new();
        for seg in trimmed.split(['/', '\\']) {
            match seg {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
        self.normalized.notify_one();
        Ok(format!("ws:{}", parts.join("/")))
    }
    async fn verify_edits(
        &self,
        _: &StudioSessionCtx,
        _: &[String],
    ) -> Result<Vec<String>, StudioError> {
        Ok(vec![])
    }
    async fn prepare_workspace(
        &self,
        _: PrepareWorkspaceReq,
    ) -> Result<WorkspaceHandle, StudioError> {
        unreachable!()
    }
    async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
        Ok(())
    }
}

struct ConcurrentLeases;
#[async_trait::async_trait]
impl LeaseManager for ConcurrentLeases {
    async fn acquire(
        &self,
        key: &str,
        holder: &str,
        studio: &str,
        ttl_ms: i64,
    ) -> Result<ResourceLease, OsError> {
        Ok(ResourceLease {
            lease_generation: 1,
            lease_key: key.to_owned(),
            holder_thread: holder.to_owned(),
            studio_id: studio.to_owned(),
            acquired_at_ms: 1,
            heartbeat_at_ms: 1,
            expires_at_ms: 1 + ttl_ms,
        })
    }
    async fn renew(&self, _: &ResourceLease, _: i64) -> Result<(), OsError> {
        Ok(())
    }
    async fn release_handle(&self, _: &ResourceLease) -> Result<(), OsError> {
        Ok(())
    }
    async fn release_all_for_thread(&self, _: &str) -> Result<usize, OsError> {
        Ok(0)
    }
}

async fn start_concurrent_mcp_server(studio: Arc<ConcurrentMcpStudio>) -> (McpServer, String) {
    let token = "tok-concurrent".to_owned();
    let allow = std::collections::HashSet::from(["write_item".to_owned()]);
    let gate = Arc::new(Mutex::new(
        ScopedMcpGate::new(
            ScopedMcpGateConfig {
                session_token: token.clone(),
                thread_id: "t1".into(),
                studio_id: "studio".into(),
                workspace_id: "ws".into(),
                max_verify_steer_retries: 1,
            },
            StudioSessionCtx {
                studio_id: "studio".into(),
                workspace_id: "ws".into(),
                root_path: std::env::temp_dir(),
                thread_id: "t1".into(),
                role_id: "coder".into(),
                focus_json: None,
            },
            studio,
            Arc::new(ConcurrentLeases),
            Some(allow),
            broadcast::channel(16).0,
            id("turn"),
            8,
        )
        .unwrap(),
    ));
    let server = McpServer::start(gate, token, &CancellationToken::new())
        .await
        .unwrap();
    let (_init, session) = server
        .test_client
        .post(
            json!({"jsonrpc":"2.0","method":"initialize","id":0,"params":{}}),
            None,
        )
        .await
        .unwrap();
    let session = session.expect("initialize returns session header");
    (server, session)
}

#[tokio::test]
async fn dual_connection_identical_call_id_coalesces_to_single_studio_entry() {
    let studio = Arc::new(ConcurrentMcpStudio::new());
    let (server, session) = start_concurrent_mcp_server(studio.clone()).await;

    let c1 = server.test_client.clone();
    let s1 = session.clone();
    let first = tokio::spawn(async move {
        c1.post(
            json!({
                "jsonrpc": "2.0",
                "method": "tools/call",
                "id": "dup-1",
                "params": {"name": "write_item", "arguments": {"path": "a.txt", "b": 2, "a": 1}}
            }),
            Some(&s1),
        )
        .await
    });

    studio.entered_notify.notified().await;
    assert_eq!(
        studio
            .entered_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    let c2 = server.test_client.clone();
    let s2 = session.clone();
    let second = tokio::spawn(async move {
        c2.post(
            json!({
                "jsonrpc": "2.0",
                "method": "tools/call",
                "id": "dup-1",
                "params": {"name": "write_item", "arguments": {"a": 1, "path": "a.txt", "b": 2}}
            }),
            Some(&s2),
        )
        .await
    });

    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    assert_eq!(
        studio
            .entered_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "second HTTP connection must coalesce instead of re-entering studio"
    );

    studio.release_notify.notify_waiters();
    let (r1, _) = tokio::time::timeout(std::time::Duration::from_secs(2), first)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let (r2, _) = tokio::time::timeout(std::time::Duration::from_secs(2), second)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(r1["result"], r2["result"]);
    assert_eq!(
        studio
            .entered_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    server.close().await.unwrap();
}

#[tokio::test]
async fn dual_connection_same_call_id_mismatched_args_rejects_without_reentry() {
    let studio = Arc::new(ConcurrentMcpStudio::new());
    let (server, session) = start_concurrent_mcp_server(studio.clone()).await;

    let c1 = server.test_client.clone();
    let s1 = session.clone();
    let first = tokio::spawn(async move {
        c1.post(
            json!({
                "jsonrpc": "2.0",
                "method": "tools/call",
                "id": "conflict-1",
                "params": {"name": "write_item", "arguments": {"path": "a.txt"}}
            }),
            Some(&s1),
        )
        .await
    });

    studio.entered_notify.notified().await;
    let (r2, _) = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        server.test_client.post(
            json!({
                "jsonrpc": "2.0",
                "method": "tools/call",
                "id": "conflict-1",
                "params": {"name": "write_item", "arguments": {"path": "b.txt"}}
            }),
            Some(&session),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(r2.get("error").is_some(), "expected JSON-RPC error: {r2}");
    assert_eq!(
        studio
            .entered_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    studio.release_notify.notify_waiters();
    let (r1, _) = first.await.unwrap().unwrap();
    assert!(r1.get("result").is_some());
    server.close().await.unwrap();
}

#[tokio::test]
async fn dual_connection_overlapping_normalized_write_targets_serialize() {
    let studio = Arc::new(ConcurrentMcpStudio::new());
    let (server, session) = start_concurrent_mcp_server(studio.clone()).await;

    let c1 = server.test_client.clone();
    let s1 = session.clone();
    let first = tokio::spawn(async move {
        c1.post(
            json!({
                "jsonrpc": "2.0",
                "method": "tools/call",
                "id": "w1",
                "params": {"name": "write_item", "arguments": {"path": "dir/../file.txt"}}
            }),
            Some(&s1),
        )
        .await
    });

    studio.entered_notify.notified().await;

    let c2 = server.test_client.clone();
    let s2 = session.clone();
    let second = tokio::spawn(async move {
        c2.post(
            json!({
                "jsonrpc": "2.0",
                "method": "tools/call",
                "id": "w2",
                "params": {"name": "write_item", "arguments": {"path": "file.txt"}}
            }),
            Some(&s2),
        )
        .await
    });

    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    assert_eq!(
        studio
            .entered_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "overlapping normalized write target must wait while first writer holds resource"
    );
    assert_eq!(
        studio
            .max_concurrent_writers
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    let entered_2 = studio.entered_notify.notified();
    tokio::pin!(entered_2);
    entered_2.as_mut().enable();

    studio.release_notify.notify_waiters();
    let (r1, _) = tokio::time::timeout(std::time::Duration::from_secs(2), first)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), entered_2)
        .await
        .expect("second writer must enter after first releases resource");
    studio.release_notify.notify_waiters();
    let (r2, _) = tokio::time::timeout(std::time::Duration::from_secs(2), second)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(r1.get("result").is_some());
    assert!(r2.get("result").is_some());
    assert_eq!(
        studio
            .max_concurrent_writers
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    server.close().await.unwrap();
}

#[tokio::test]
async fn overlapping_write_queued_before_uncertain_result_is_denied() {
    let studio = Arc::new(ConcurrentMcpStudio::new());
    let (server, session) = start_concurrent_mcp_server(studio.clone()).await;
    let call = |id, a| {
        let client = server.test_client.clone();
        let session = session.clone();
        tokio::spawn(async move {
            client
                .post(
                    json!({"jsonrpc":"2.0","method":"tools/call","id":id,
                "params":{"name":"write_item","arguments":{"path":"same","a":a}}}),
                    Some(&session),
                )
                .await
                .unwrap()
                .0
        })
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let first = call(1, -1);
        studio.entered_notify.notified().await;
        studio.normalized.notified().await;
        let second = call(2, 0);
        studio.normalized.notified().await;
        studio.release_notify.notify_one();
        first.await.unwrap();
        let blocked = second.await.unwrap();
        assert!(
            blocked["error"].to_string().contains("uncertain write"),
            "{blocked}"
        );
        assert_eq!(
            studio
                .entered_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
    })
    .await
    .unwrap();
    server.close().await.unwrap();
}
