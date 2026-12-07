use crate::{Credentials, HttpClient, HttpConfig};
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};
use zeroize::Zeroizing;

pub(super) struct Request {
    pub method: String,
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}
impl Request {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

pub(super) enum Reply {
    Json(Value),
    Raw(u16, &'static str, Vec<u8>),
    Drop,
    Truncated,
    Stall(Duration),
    Redirect,
}

pub(super) struct Mock {
    pub base: String,
    #[cfg(windows)]
    pipe: Option<String>,
    task: JoinHandle<Vec<Request>>,
}

trait Socket: AsyncRead + AsyncWrite + Unpin + Send {}
impl<S: AsyncRead + AsyncWrite + Unpin + Send> Socket for S {}

enum Listener {
    Tcp(TcpListener),
    #[cfg(windows)]
    Pipe {
        path: String,
        next: tokio::net::windows::named_pipe::NamedPipeServer,
    },
}

impl Listener {
    async fn accept(&mut self) -> Box<dyn Socket> {
        match self {
            Self::Tcp(listener) => Box::new(listener.accept().await.unwrap().0),
            #[cfg(windows)]
            Self::Pipe { path, next } => {
                next.connect().await.unwrap();
                let waiting = tokio::net::windows::named_pipe::ServerOptions::new()
                    .reject_remote_clients(true)
                    .create(path)
                    .unwrap();
                Box::new(std::mem::replace(next, waiting))
            }
        }
    }
}

// Windows AppContainers may bind a TCP listener but deny even same-process
// loopback connects. Use reqwest's local pipe transport only on that OS error.
// The HTTP codec, request builder, timeouts and socket-drop tests stay identical.
#[cfg(windows)]
async fn local_listener(listener: TcpListener) -> (Listener, Option<String>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    match tokio::net::TcpStream::connect(listener.local_addr().unwrap()).await {
        Ok(probe) => {
            drop(listener.accept().await.unwrap());
            drop(probe);
            (Listener::Tcp(listener), None)
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            let path = format!(
                r"\\.\pipe\LOCAL\meridian-driver-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let next = tokio::net::windows::named_pipe::ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(&path)
                .unwrap();
            (
                Listener::Pipe {
                    path: path.clone(),
                    next,
                },
                Some(path),
            )
        }
        Err(e) => panic!("loopback probe failed: {e}"),
    }
}

impl Mock {
    pub async fn start(replies: Vec<Reply>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        #[cfg(windows)]
        let (mut listener, pipe) = local_listener(listener).await;
        #[cfg(not(windows))]
        let mut listener = Listener::Tcp(listener);
        let server_base = base.clone();
        let task = tokio::spawn(async move {
            let mut requests = Vec::new();
            for reply in replies {
                let mut socket = listener.accept().await;
                requests.push(read(&mut socket).await);
                let (status, mime, bytes) = match reply {
                    Reply::Json(v) => (
                        200,
                        "application/json",
                        v.to_string().replace("$BASE", &server_base).into_bytes(),
                    ),
                    Reply::Raw(code, mime, bytes) => (code, mime, bytes),
                    Reply::Drop => continue,
                    Reply::Stall(d) => {
                        tokio::time::sleep(d).await;
                        continue;
                    }
                    Reply::Redirect => {
                        socket.write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /replay\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                        continue;
                    }
                    Reply::Truncated => {
                        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{\"id\":").await.unwrap();
                        continue;
                    }
                };
                let header = format!(
                    "HTTP/1.1 {status} Reply\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                );
                socket.write_all(header.as_bytes()).await.unwrap();
                socket.write_all(&bytes).await.unwrap();
            }
            requests
        });
        Self {
            base,
            task,
            #[cfg(windows)]
            pipe,
        }
    }

    pub fn client(&self) -> HttpClient {
        self.with_config(config())
    }
    pub fn with_config(&self, config: HttpConfig) -> HttpClient {
        let creds = Credentials::bearer(Zeroizing::new("test-key-opaque".into()))
            .with_header("x-account", Zeroizing::new("private-header-value".into()))
            .unwrap();
        self.with_credentials(creds, config)
    }

    pub fn with_credentials(&self, creds: Credentials, config: HttpConfig) -> HttpClient {
        #[cfg(windows)]
        if let Some(pipe) = &self.pipe {
            let builder = reqwest::Client::builder().windows_named_pipe(pipe.as_str());
            return HttpClient::with_builder(&self.base, creds, config, builder).unwrap();
        }
        HttpClient::new(&self.base, creds, config).unwrap()
    }
    pub async fn received(self) -> Vec<Request> {
        tokio::time::timeout(Duration::from_secs(3), self.task)
            .await
            .unwrap()
            .unwrap()
    }
}

pub(super) fn config() -> HttpConfig {
    HttpConfig {
        poll_interval: Duration::ZERO,
        request_timeout: Duration::from_secs(3),
        poll_timeout: Duration::from_secs(3),
        max_poll_attempts: 5,
        allow_local_test_endpoint: true,
        ..HttpConfig::default()
    }
}

async fn read(socket: &mut (impl AsyncRead + Unpin)) -> Request {
    let mut bytes = Vec::new();
    let mut buf = [0; 2048];
    let end = loop {
        if let Some(i) = bytes.windows(4).position(|s| s == b"\r\n\r\n") {
            break i + 4;
        }
        let n = socket.read(&mut buf).await.unwrap();
        assert!(n > 0 && bytes.len() < 65536);
        bytes.extend_from_slice(&buf[..n]);
    };
    let mut lines = std::str::from_utf8(&bytes[..end]).unwrap().split("\r\n");
    let mut line = lines.next().unwrap().split_whitespace();
    let method = line.next().unwrap().into();
    let path = line.next().unwrap().into();
    let headers: BTreeMap<_, _> = lines
        .filter_map(|s| s.split_once(':'))
        .map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let len = headers
        .get("content-length")
        .map(|s| s.parse().unwrap())
        .unwrap_or(0);
    let mut body = bytes.split_off(end);
    let used = body.len();
    assert!(used <= len);
    body.resize(len, 0);
    socket.read_exact(&mut body[used..]).await.unwrap();
    Request {
        method,
        path,
        headers,
        body,
    }
}
