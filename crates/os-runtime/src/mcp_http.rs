//! Turn-scoped MCP Streamable HTTP endpoint. Only the CLI's studio tools live here.
use crate::{RuntimeError, error, native_loop::interruptible, scoped_mcp::ScopedMcpGate};
use os_studio_sdk::ToolCall;
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::Mutex,
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

pub(crate) fn secret() -> Result<String, RuntimeError> {
    let mut bytes = [0u8; 32];
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        unsafe extern "system" {
            fn BCryptGenRandom(
                handle: *mut std::ffi::c_void,
                buffer: *mut u8,
                len: u32,
                flags: u32,
            ) -> i32;
        }
        // BCRYPT_USE_SYSTEM_PREFERRED_RNG accepts a null algorithm handle.
        if unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                2,
            )
        } != 0
        {
            return Err(error("system RNG unavailable"));
        }
    }
    #[cfg(unix)]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut bytes))
            .map_err(error)?;
    }
    #[cfg(not(any(unix, windows)))]
    return Err(error("system RNG unavailable"));
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub(crate) struct McpServer {
    pub url: String,
    #[cfg(test)]
    pub test_client: TestClient,
    stop: CancellationToken,
    tools_cancel: CancellationToken,
    task: Option<JoinHandle<()>>,
}
impl McpServer {
    pub async fn start(
        gate: Arc<Mutex<ScopedMcpGate>>,
        token: String,
        turn_cancel: &CancellationToken,
    ) -> Result<Self, RuntimeError> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(error)?;
        let addr = listener.local_addr().map_err(error)?;
        let session = secret()?;
        let tools_cancel = turn_cancel.child_token();
        // A normal CLI exit stops admissions and lets an admitted call finish.
        let stop = tools_cancel.child_token();
        let cancel = stop.clone();
        #[cfg(test)]
        let test_client = TestClient {
            addr,
            session: session.clone(),
            token: token.clone(),
            gate: gate.clone(),
            cancel: stop.clone(),
            tools_cancel: tools_cancel.clone(),
        };
        let calls = tools_cancel.clone();
        let task = tokio::spawn(async move {
            loop {
                let conn =
                    tokio::select! {biased;_=cancel.cancelled()=>break,v=listener.accept()=>v};
                let Ok((stream, _)) = conn else { break };
                // Serialize calls, completion verification and shutdown on the same gate.
                let _ = serve(stream, addr, &token, &session, &gate, &cancel, &calls).await;
            }
        });
        Ok(Self {
            url: format!("http://{addr}/mcp"),
            #[cfg(test)]
            test_client,
            stop,
            tools_cancel,
            task: Some(task),
        })
    }
    pub async fn wait(&mut self) -> Result<(), RuntimeError> {
        if let Some(task) = &mut self.task {
            let result = task.await;
            self.task = None;
            result.map_err(error)?;
        }
        Ok(())
    }
    pub fn cancel_calls(&self) {
        self.tools_cancel.cancel();
    }
    pub async fn close(mut self) -> Result<(), RuntimeError> {
        self.stop.cancel();
        self.wait().await
    }
}
impl Drop for McpServer {
    fn drop(&mut self) {
        self.cancel_calls();
    }
}
async fn reply(
    stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    status: &str,
    session: Option<&str>,
    body: Value,
) -> Result<(), RuntimeError> {
    let content = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let session = session
        .map(|s| format!("Mcp-Session-Id: {s}\r\n"))
        .unwrap_or_default();
    let message = format!(
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\n{session}Content-Length: {}\r\n\r\n{content}",
        content.len()
    );
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        stream.write_all(message.as_bytes()),
    )
    .await
    .map_err(error)?
    .map_err(error)
}
struct Incoming {
    line: String,
    headers: std::collections::HashMap<String, String>,
    body: Vec<u8>,
}
async fn read_request(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<Incoming, RuntimeError> {
    let mut r = BufReader::new(stream);
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        let available = r.fill_buf().await.map_err(error)?;
        if available.is_empty() {
            return Err(error("unexpected EOF reading MCP header"));
        }
        let remaining = 16384usize.saturating_sub(header.len());
        if remaining == 0 {
            return Err(error("oversized MCP header"));
        }
        let end = available
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|pos| pos + 4)
            .or_else(|| {
                // Handle a boundary split across fill_buf chunks by checking the tail.
                let tail_len = header.len().min(3);
                if tail_len > 0 {
                    let mut boundary = Vec::with_capacity(tail_len + 3);
                    boundary.extend_from_slice(&header[header.len() - tail_len..]);
                    boundary.extend_from_slice(&available[..available.len().min(3)]);
                    if let Some(pos) = boundary.windows(4).position(|w| w == b"\r\n\r\n") {
                        return Some(pos + 4 - tail_len);
                    }
                }
                None
            })
            .unwrap_or_else(|| available.len().min(remaining));
        if end > remaining {
            return Err(error("oversized MCP header"));
        }
        header.extend_from_slice(&available[..end]);
        r.consume(end);
    }
    let mut lines = std::str::from_utf8(&header).map_err(error)?.lines();
    let line = lines.next().unwrap_or("").to_owned();
    let mut headers = std::collections::HashMap::new();
    for l in lines.filter(|l| !l.is_empty()) {
        let (k, v) = l
            .split_once(':')
            .ok_or_else(|| error("invalid HTTP header"))?;
        headers.insert(k.to_ascii_lowercase(), v.trim().to_owned());
    }
    let mut body = vec![];
    if headers
        .get("transfer-encoding")
        .is_some_and(|s| s.eq_ignore_ascii_case("chunked"))
    {
        loop {
            let size = os_core::process::read_bounded_line(&mut r, 16384)
                .await
                .map_err(error)?
                .ok_or_else(|| error("missing HTTP chunk size"))?;
            let n = usize::from_str_radix(size.trim().split(';').next().unwrap_or(""), 16)
                .map_err(error)?;
            if n == 0 {
                break;
            }
            if n > 8 * 1024 * 1024 - body.len() {
                return Err(error("oversized MCP request"));
            }
            let offset = body.len();
            body.resize(offset + n, 0);
            r.read_exact(&mut body[offset..]).await.map_err(error)?;
            if r.read_u16().await.map_err(error)? != 0x0d0a {
                return Err(error("invalid HTTP chunk"));
            }
        }
    } else {
        let n = headers
            .get("content-length")
            .map(|s| s.parse::<usize>())
            .transpose()
            .map_err(error)?
            .unwrap_or(0);
        if n > 8 * 1024 * 1024 {
            return Err(error("oversized MCP request"));
        }
        body.resize(n, 0);
        r.read_exact(&mut body).await.map_err(error)?;
    }
    Ok(Incoming {
        line,
        headers,
        body,
    })
}
async fn serve(
    mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    addr: SocketAddr,
    token: &str,
    session: &str,
    gate: &Mutex<ScopedMcpGate>,
    cancel: &CancellationToken,
    tools_cancel: &CancellationToken,
) -> Result<(), RuntimeError> {
    let req = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Ok(()),
        result = tokio::time::timeout(std::time::Duration::from_secs(5),read_request(&mut stream))
            => result.map_err(error)??,
    };
    if req.headers.get("host") != Some(&addr.to_string())
        || req
            .headers
            .get("origin")
            .is_some_and(|v| v != &format!("http://{addr}"))
        || req.headers.get("authorization") != Some(&format!("Bearer {token}"))
    {
        return reply(&mut stream, "403 Forbidden", None, Value::Null).await;
    }
    if !req.line.starts_with("POST /mcp ") {
        return reply(&mut stream, "405 Method Not Allowed", None, Value::Null).await;
    }
    let msg: Value = serde_json::from_slice(&req.body).map_err(error)?;
    let method = msg["method"].as_str().unwrap_or("");
    let mut g = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Ok(()),
        guard = gate.lock() => guard,
    };
    if method == "initialize" {
        if g.authenticate(token).is_err() {
            return reply(&mut stream, "403 Forbidden", None, Value::Null).await;
        }
    } else if req.headers.get("mcp-session-id").map(String::as_str) != Some(session) {
        return reply(&mut stream, "403 Forbidden", None, Value::Null).await;
    }
    if msg.get("id").is_none() {
        return reply(&mut stream, "202 Accepted", None, Value::Null).await;
    }
    let result = match method {
        "initialize" => {
            let version = match msg["params"]["protocolVersion"].as_str() {
                Some("2025-11-25") => "2025-11-25",
                Some("2025-06-18") => "2025-06-18",
                _ => "2025-03-26",
            };
            Ok(json!({
                "protocolVersion":version, "capabilities":{"tools":{}},
                "serverInfo":{"name":"meridian-studio","version":"1"}
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => interruptible(tools_cancel, g.list_tools())
            .await
            .map(|tools| {
                let definitions:Vec<_>=tools.iter().map(|tool|json!({
                "name":tool.name,"description":tool.description,"inputSchema":tool.parameters_schema
            })).collect();
                json!({"tools":definitions})
            }),
        "tools/call" => {
            let call = ToolCall {
                call_id: g.mcp_call_id(&msg["id"]),
                name: msg["params"]["name"].as_str().unwrap_or("").into(),
                arguments: msg["params"].get("arguments").cloned().unwrap_or(json!({})),
            };
            g.call_tool_cancellable(call, tools_cancel).await.map(|r| {
                let content: Vec<_> = r
                    .content
                    .into_iter()
                    .map(|v| {
                        if v.get("type").is_some() {
                            v
                        } else {
                            json!({"type":"text","text":v.to_string()})
                        }
                    })
                    .collect();
                json!({"content":content,"isError":!r.ok})
            })
        }
        _ => Err(error("unsupported MCP method")),
    }
    .map_err(|e| g.redactor.text(&e.to_string()));
    drop(g);
    let frame = match result {
        Ok(v) => json!({"jsonrpc":"2.0","id":msg["id"],"result":v}),
        Err(e) => {
            json!({"jsonrpc":"2.0","id":msg["id"],"error":{"code":-32602,"message":e.to_string()}})
        }
    };
    reply(&mut stream, "200 OK", Some(session), frame).await
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct TestClient {
    addr: SocketAddr,
    session: String,
    token: String,
    gate: Arc<Mutex<ScopedMcpGate>>,
    cancel: CancellationToken,
    tools_cancel: CancellationToken,
}

#[cfg(test)]
impl TestClient {
    pub async fn post(
        &self,
        frame: Value,
        session: Option<&str>,
    ) -> Result<(Value, Option<String>), RuntimeError> {
        let header = session
            .map(|s| format!("Mcp-Session-Id: {s}\r\n"))
            .unwrap_or_default();
        let body = frame.to_string();
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n{header}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            self.addr,
            self.token,
            body.len()
        );

        async fn exchange(
            mut socket: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
            request: String,
        ) -> Result<Incoming, RuntimeError> {
            socket.write_all(request.as_bytes()).await.map_err(error)?;
            read_request(&mut socket).await
        }
        let reply = match tokio::net::TcpStream::connect(self.addr).await {
            Ok(socket) => exchange(socket, request).await?,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                // Sandboxed Windows hosts can bind a listener but deny loopback connects.
                let (client, server) = tokio::io::duplex(64 * 1024);
                let (reply, ()) = tokio::try_join!(
                    exchange(client, request),
                    serve(
                        server,
                        self.addr,
                        &self.token,
                        &self.session,
                        &self.gate,
                        &self.cancel,
                        &self.tools_cancel
                    )
                )?;
                reply
            }
            Err(e) => return Err(error(e)),
        };
        if !reply.line.starts_with("HTTP/1.1 200 ") {
            return Err(error(reply.line));
        }
        Ok((
            serde_json::from_slice(&reply.body).map_err(error)?,
            reply.headers.get("mcp-session-id").cloned(),
        ))
    }
}
