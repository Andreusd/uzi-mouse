use crate::config::{RemoteActionDef, RemoteConfig};
use crate::core::grid::MouseButton;
use crate::remote::auth::{PairResult, RemoteAuth};
use crate::remote::protocol::RemoteAction;
use crate::remote::tls::load_or_generate_tls_config;
use anyhow::{Context, Result};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tracing::{debug, info, warn};
use tungstenite::Message;

const INDEX_HTML: &str = include_str!("../../web/index.html");
const MANIFEST_JSON: &str = include_str!("../../web/manifest.json");
const ICON_SVG: &str = include_str!("../../web/icon.svg");

/// Public metadata sent over the authenticated WebSocket (never exposes raw `command` arrays).
#[derive(Debug, Clone, Serialize)]
struct PublicActionInfo<'a> {
    id: &'a str,
    label: &'a str,
    icon: &'a str,
    group: &'a str,
    confirm: bool,
}

/// Wraps any `Read + Write` stream (TLS or plain TCP) so we can inspect the initial HTTP request
/// header bytes and still pass the complete untouched stream into `tungstenite::accept`.
struct PeekableStream<S> {
    inner: S,
    prefix: Vec<u8>,
    pos: usize,
}

impl<S: Read> PeekableStream<S> {
    fn new(inner: S) -> Self {
        Self {
            inner,
            prefix: Vec::new(),
            pos: 0,
        }
    }

    /// Reads until `\r\n\r\n` (or up to 4096 bytes) into `prefix` without advancing `pos`.
    fn fill_header_preview(&mut self) -> io::Result<&[u8]> {
        let mut buf = [0u8; 512];
        while self.prefix.len() < 4096 {
            let n = match self.inner.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    if !self.prefix.is_empty() {
                        break;
                    }
                    return Err(e);
                }
                Err(e) => return Err(e),
            };
            self.prefix.extend_from_slice(&buf[..n]);
            if self.prefix.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        Ok(&self.prefix)
    }
}

impl<S: Read> Read for PeekableStream<S> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.prefix.len() {
            let avail = &self.prefix[self.pos..];
            let n = avail.len().min(out.len());
            out[..n].copy_from_slice(&avail[..n]);
            self.pos += n;
            return Ok(n);
        }
        self.inner.read(out)
    }
}

impl<S: Write> Write for PeekableStream<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

pub struct RemoteServerHandle {
    running: Arc<AtomicBool>,
    tls: bool,
    port: u16,
    thread: Option<JoinHandle<()>>,
}

impl RemoteServerHandle {
    pub fn start(
        cfg: &RemoteConfig,
        auth: Arc<RemoteAuth>,
        action_tx: Sender<RemoteAction>,
    ) -> Result<Self> {
        let tls_cfg = if cfg.tls {
            Some(load_or_generate_tls_config()?)
        } else {
            None
        };

        let addr = format!("{}:{}", cfg.bind, cfg.port);
        let listener = TcpListener::bind(&addr)
            .with_context(|| format!("Failed to bind LAN remote server on {addr}"))?;
        listener.set_nonblocking(true)?;

        let running = Arc::new(AtomicBool::new(true));
        let clients = Arc::new(AtomicUsize::new(0));
        let actions = Arc::new(cfg.actions.clone());
        let running_clone = Arc::clone(&running);
        let port = cfg.port;
        let tls = cfg.tls;
        let require_pin = cfg.require_pin;

        let scheme = if tls { "https" } else { "http" };
        let lan_ip = detect_lan_ip().unwrap_or_else(|| "127.0.0.1".to_string());
        info!(
            "LAN Remote server listening on {scheme}://{lan_ip}:{port} (TLS={tls}, PIN={require_pin}, custom_actions={})",
            actions.len()
        );

        let thread = thread::Builder::new()
            .name("uzimouse-remote".to_string())
            .spawn(move || {
                run_accept_loop(
                    listener,
                    port,
                    tls_cfg,
                    require_pin,
                    auth,
                    actions,
                    running_clone,
                    clients,
                    action_tx,
                );
            })?;

        Ok(Self {
            running,
            tls,
            port,
            thread: Some(thread),
        })
    }

    pub fn url(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        let ip = detect_lan_ip().unwrap_or_else(|| "127.0.0.1".to_string());
        format!("{scheme}://{ip}:{}", self.port)
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
        info!("LAN Remote server stopped");
    }
}

impl Drop for RemoteServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Detects the machine's primary IPv4 LAN address without sending any packets.
pub fn detect_lan_ip() -> Option<String> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.168.0.1:80")
        .or_else(|_| sock.connect("10.0.0.1:80"))
        .or_else(|_| sock.connect("1.1.1.1:80"))
        .ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_loopback() => Some(v4.to_string()),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn run_accept_loop(
    listener: TcpListener,
    port: u16,
    tls_cfg: Option<Arc<ServerConfig>>,
    require_pin: bool,
    auth: Arc<RemoteAuth>,
    actions: Arc<Vec<RemoteActionDef>>,
    running: Arc<AtomicBool>,
    clients: Arc<AtomicUsize>,
    action_tx: Sender<RemoteAction>,
) {
    while running.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, peer)) => {
                let tls = tls_cfg.clone();
                let auth_c = Arc::clone(&auth);
                let actions_c = Arc::clone(&actions);
                let tx = action_tx.clone();
                let run = Arc::clone(&running);
                let cli = Arc::clone(&clients);
                let _ = thread::Builder::new()
                    .name("uzimouse-conn".to_string())
                    .spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_nodelay(true);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

                        if let Some(cfg) = tls {
                            // Peek first byte: TLS ClientHello always starts with 0x16.
                            // Redirect plain http:// requests cleanly to https:// on the same port.
                            let mut first = [0u8; 1];
                            match stream.peek(&mut first) {
                                Ok(1) if first[0] != 0x16 => {
                                    redirect_http_to_https(stream, port);
                                    return;
                                }
                                Ok(0) | Err(_) => return,
                                _ => {}
                            }
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                            let Ok(conn) = ServerConnection::new(cfg) else {
                                return;
                            };
                            let tls_stream = StreamOwned::new(conn, stream);
                            handle_stream(
                                tls_stream,
                                true,
                                require_pin,
                                peer.to_string(),
                                auth_c,
                                actions_c,
                                run,
                                cli,
                                tx,
                            );
                        } else {
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                            handle_stream(
                                stream,
                                false,
                                require_pin,
                                peer.to_string(),
                                auth_c,
                                actions_c,
                                run,
                                cli,
                                tx,
                            );
                        }
                    });
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(err) => {
                warn!("LAN Remote accept error: {err}");
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn redirect_http_to_https(mut stream: TcpStream, port: u16) {
    let mut buf = [0u8; 2048];
    let n = stream.read(&mut buf).unwrap_or(0);
    let req = String::from_utf8_lossy(&buf[..n]);
    let mut lines = req.lines();
    let target = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .filter(|p| p.starts_with('/'))
        .unwrap_or("/");
    let host = lines
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            if k.eq_ignore_ascii_case("host") {
                Some(v.trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| {
            let ip = detect_lan_ip().unwrap_or_else(|| "127.0.0.1".to_string());
            format!("{ip}:{port}")
        });
    let location = format!("https://{host}{target}");
    let body = format!("Redirecting to {location}\n");
    let resp = format!(
        "HTTP/1.1 302 Found\r\n\
         Location: {location}\r\n\
         Content-Type: text/plain\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

#[allow(clippy::too_many_arguments)]
fn handle_stream<S: Read + Write>(
    stream: S,
    is_tls: bool,
    require_pin: bool,
    peer: String,
    auth: Arc<RemoteAuth>,
    actions: Arc<Vec<RemoteActionDef>>,
    running: Arc<AtomicBool>,
    clients: Arc<AtomicUsize>,
    action_tx: Sender<RemoteAction>,
) {
    let mut ps = PeekableStream::new(stream);
    let preview = match ps.fill_header_preview() {
        Ok(b) if !b.is_empty() => b.to_vec(),
        _ => return,
    };

    let head = String::from_utf8_lossy(&preview);
    let first_line = head.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let raw_target = parts.next().unwrap_or("/");
    let (path, query) = raw_target
        .split_once('?')
        .map(|(p, q)| (p, Some(q)))
        .unwrap_or((raw_target, None));

    // WebSocket upgrade route (/ws)
    if path == "/ws" || head.to_ascii_lowercase().contains("upgrade: websocket") {
        let token = query
            .and_then(|q| extract_query_param(q, "token"))
            .unwrap_or_default();
        if require_pin && !auth.verify_token(&token) {
            write_http(
                &mut ps.inner,
                "401 Unauthorized",
                "application/json; charset=utf-8",
                br#"{"error":"unauthorized"}"#,
            );
            return;
        }
        handle_websocket(
            ps,
            peer,
            require_pin,
            token,
            auth,
            actions,
            running,
            clients,
            action_tx,
        );
        return;
    }

    // Handle POST /api/pair and POST /api/verify
    if method == "POST" && path == "/api/pair" {
        let body = read_http_body(&mut ps, &preview);
        handle_pair(&mut ps.inner, &body, &auth);
        return;
    }
    if method == "POST" && path == "/api/verify" {
        let body = read_http_body(&mut ps, &preview);
        handle_verify(&mut ps.inner, &body, &auth);
        return;
    }

    // Handle GET routes
    match path {
        "/" | "/index.html" => {
            write_http(
                &mut ps.inner,
                "200 OK",
                "text/html; charset=utf-8",
                INDEX_HTML.as_bytes(),
            );
        }
        "/manifest.json" => {
            write_http(
                &mut ps.inner,
                "200 OK",
                "application/manifest+json; charset=utf-8",
                MANIFEST_JSON.as_bytes(),
            );
        }
        "/icon.svg" => {
            write_http(&mut ps.inner, "200 OK", "image/svg+xml", ICON_SVG.as_bytes());
        }
        "/api/info" => {
            let host = crate::remote::tls::local_hostname();
            let body = serde_json::json!({
                "app": "UziMouse",
                "version": env!("CARGO_PKG_VERSION"),
                "host": host,
                "tls": is_tls,
                "require_pin": require_pin,
                "clients": clients.load(Ordering::Relaxed),
            })
            .to_string();
            write_http(
                &mut ps.inner,
                "200 OK",
                "application/json; charset=utf-8",
                body.as_bytes(),
            );
        }
        _ => {
            write_http(
                &mut ps.inner,
                "404 Not Found",
                "text/plain; charset=utf-8",
                b"Not Found",
            );
        }
    }
}

#[derive(Deserialize)]
struct PairRequest {
    pin: String,
}

#[derive(Deserialize)]
struct VerifyRequest {
    token: String,
}

fn handle_verify<W: Write>(stream: &mut W, body: &[u8], auth: &RemoteAuth) {
    let Ok(req) = serde_json::from_slice::<VerifyRequest>(body) else {
        write_http(
            stream,
            "400 Bad Request",
            "application/json; charset=utf-8",
            br#"{"valid":false}"#,
        );
        return;
    };
    if auth.verify_token(&req.token) {
        write_http(
            stream,
            "200 OK",
            "application/json; charset=utf-8",
            br#"{"valid":true}"#,
        );
    } else {
        write_http(
            stream,
            "401 Unauthorized",
            "application/json; charset=utf-8",
            br#"{"valid":false}"#,
        );
    }
}

fn handle_pair<W: Write>(stream: &mut W, body: &[u8], auth: &RemoteAuth) {
    let Ok(req) = serde_json::from_slice::<PairRequest>(body) else {
        write_http(
            stream,
            "400 Bad Request",
            "application/json; charset=utf-8",
            br#"{"error":"invalid_json"}"#,
        );
        return;
    };

    match auth.pair_with_pin(&req.pin) {
        PairResult::Ok(token) => {
            let resp = serde_json::json!({ "token": token }).to_string();
            write_http(
                stream,
                "200 OK",
                "application/json; charset=utf-8",
                resp.as_bytes(),
            );
        }
        PairResult::InvalidPin => {
            write_http(
                stream,
                "401 Unauthorized",
                "application/json; charset=utf-8",
                br#"{"error":"invalid_pin"}"#,
            );
        }
        PairResult::LockedOut { retry_after_secs } => {
            let resp = serde_json::json!({
                "error": "locked_out",
                "retry_after_secs": retry_after_secs,
            })
            .to_string();
            write_http(
                stream,
                "429 Too Many Requests",
                "application/json; charset=utf-8",
                resp.as_bytes(),
            );
        }
    }
}

fn read_http_body<S: Read>(ps: &mut PeekableStream<S>, preview: &[u8]) -> Vec<u8> {
    let Some(header_end) = preview.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Vec::new();
    };
    let header_str = String::from_utf8_lossy(&preview[..header_end]);
    let content_len: usize = header_str
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.eq_ignore_ascii_case("content-length") {
                v.trim().parse().ok()
            } else {
                None
            }
        })
        .unwrap_or(0)
        .min(4096);

    let mut body = preview[header_end + 4..].to_vec();
    while body.len() < content_len {
        let mut buf = [0u8; 512];
        let want = (content_len - body.len()).min(buf.len());
        match ps.inner.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => body.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }
    body.truncate(content_len);
    body
}

fn extract_query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v.to_string());
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn handle_websocket<S: Read + Write>(
    stream: PeekableStream<S>,
    peer: String,
    require_pin: bool,
    token: String,
    auth: Arc<RemoteAuth>,
    actions: Arc<Vec<RemoteActionDef>>,
    running: Arc<AtomicBool>,
    clients: Arc<AtomicUsize>,
    action_tx: Sender<RemoteAction>,
) {
    let mut ws = match tungstenite::accept(stream) {
        Ok(ws) => ws,
        Err(err) => {
            debug!("WebSocket handshake failed from {peer}: {err}");
            return;
        }
    };

    let count = clients.fetch_add(1, Ordering::Relaxed) + 1;
    info!("LAN Remote client connected: {peer} (active: {count})");

    // Send authenticated hello payload containing user-configured custom action buttons
    let public_actions: Vec<PublicActionInfo<'_>> = actions
        .iter()
        .map(|a| PublicActionInfo {
            id: &a.id,
            label: &a.label,
            icon: &a.icon,
            group: &a.group,
            confirm: a.confirm,
        })
        .collect();
    let hello = serde_json::json!({
        "type": "hello",
        "actions": public_actions,
    })
    .to_string();
    let _ = ws.send(Message::Text(hello));

    let (reply_tx, reply_rx) = mpsc::channel::<String>();
    let mut held_buttons: Vec<MouseButton> = Vec::new();

    while running.load(Ordering::SeqCst) {
        // Flush any completed background action results back to the phone
        while let Ok(msg) = reply_rx.try_recv() {
            let _ = ws.send(Message::Text(msg));
        }

        if require_pin && !auth.verify_token(&token) {
            info!("LAN Remote client {peer} revoked after PIN reset");
            let _ = ws.close(None);
            break;
        }

        match ws.read() {
            Ok(Message::Text(txt)) => match serde_json::from_str::<RemoteAction>(&txt) {
                Ok(RemoteAction::Ping) => {
                    let _ = ws.send(Message::Text(r#"{"type":"pong"}"#.to_string()));
                }
                Ok(RemoteAction::RunAction { id }) => {
                    spawn_custom_action(&id, &actions, reply_tx.clone());
                }
                Ok(action) => {
                    match &action {
                        RemoteAction::ButtonDown { button } => {
                            if !held_buttons.contains(button) {
                                held_buttons.push(*button);
                            }
                        }
                        RemoteAction::ButtonUp { button } => {
                            held_buttons.retain(|b| b != button);
                        }
                        _ => {}
                    }
                    if action_tx.send(action).is_err() {
                        break;
                    }
                }
                Err(err) => {
                    debug!("Invalid remote JSON from {peer}: {err}");
                }
            },
            Ok(Message::Ping(payload)) => {
                let _ = ws.send(Message::Pong(payload));
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e))
                if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => break,
        }
    }

    // Fail-safe: release any buttons that this client was holding when it disconnected
    for btn in held_buttons {
        let _ = action_tx.send(RemoteAction::ButtonUp { button: btn });
    }

    let rem = clients.fetch_sub(1, Ordering::Relaxed).saturating_sub(1);
    info!("LAN Remote client disconnected: {peer} (active: {rem})");
}

fn spawn_custom_action(
    id: &str,
    actions: &[RemoteActionDef],
    reply_tx: Sender<String>,
) {
    let Some(def) = actions.iter().find(|a| a.id == id).cloned() else {
        let msg = serde_json::json!({
            "type": "action_result",
            "id": id,
            "label": id,
            "ok": false,
            "error": "Unknown action",
        })
        .to_string();
        let _ = reply_tx.send(msg);
        return;
    };

    if def.command.is_empty() {
        let msg = serde_json::json!({
            "type": "action_result",
            "id": def.id,
            "label": def.label,
            "ok": false,
            "error": "Empty command",
        })
        .to_string();
        let _ = reply_tx.send(msg);
        return;
    }

    info!("Running LAN Remote custom action '{}' ({})", def.id, def.label);
    let _ = thread::Builder::new()
        .name(format!("uzimouse-act-{}", def.id))
        .spawn(move || {
            let prog = &def.command[0];
            let args = &def.command[1..];
            let result = Command::new(prog)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .output();

            let (ok, err_msg) = match result {
                Ok(out) if out.status.success() => (true, String::new()),
                Ok(out) => {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    let summary = if stderr.is_empty() {
                        format!("exit {}", out.status)
                    } else {
                        stderr.lines().last().unwrap_or("failed").to_string()
                    };
                    warn!("Custom action '{}' failed: {summary}", def.id);
                    (false, summary)
                }
                Err(err) => {
                    warn!("Custom action '{}' spawn error ({prog}): {err}", def.id);
                    (false, err.to_string())
                }
            };

            let payload = serde_json::json!({
                "type": "action_result",
                "id": def.id,
                "label": def.label,
                "ok": ok,
                "error": err_msg,
            })
            .to_string();
            let _ = reply_tx.send(payload);
        });
}

fn write_http<W: Write>(stream: &mut W, status: &str, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-cache\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}
