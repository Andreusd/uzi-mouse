use crate::config::{RemoteActionDef, RemoteConfig};
use crate::core::grid::MouseButton;
use crate::remote::auth::{PairResult, RemoteAuth};
use crate::remote::protocol::RemoteAction;
use crate::remote::tls::load_or_generate_tls_config;
use crate::runtime::{block_on, runtime};
use anyhow::{Context, Result};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use hyper::server::conn::http1::Builder as Http1Builder;
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc as tokio_mpsc;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tracing::{debug, info, warn};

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

struct RemoteState {
    is_tls: bool,
    require_pin: bool,
    auth: Arc<RemoteAuth>,
    actions: Arc<Vec<RemoteActionDef>>,
    running: Arc<AtomicBool>,
    clients: Arc<AtomicUsize>,
    action_tx: Sender<RemoteAction>,
}

type AppState = Arc<RemoteState>;

pub struct RemoteServerHandle {
    running: Arc<AtomicBool>,
    tls: bool,
    port: u16,
    task: Option<JoinHandle<()>>,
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
        let listener = block_on(TcpListener::bind(&addr))
            .with_context(|| format!("Failed to bind LAN remote server on {addr}"))?;

        let running = Arc::new(AtomicBool::new(true));
        let clients = Arc::new(AtomicUsize::new(0));
        let actions = Arc::new(cfg.actions.clone());
        let port = cfg.port;
        let tls = cfg.tls;
        let require_pin = cfg.require_pin;

        let scheme = if tls { "https" } else { "http" };
        let lan_ip = detect_lan_ip().unwrap_or_else(|| "127.0.0.1".to_string());
        info!(
            "LAN Remote server listening on {scheme}://{lan_ip}:{port} (TLS={tls}, PIN={require_pin}, custom_actions={})",
            actions.len()
        );

        let state = Arc::new(RemoteState {
            is_tls: tls,
            require_pin,
            auth,
            actions,
            running: Arc::clone(&running),
            clients,
            action_tx,
        });

        let router = create_router(state);
        let acceptor = tls_cfg.map(TlsAcceptor::from);
        let task = runtime().spawn(run_accept_loop(listener, acceptor, router, port));

        Ok(Self {
            running,
            tls,
            port,
            task: Some(task),
        })
    }

    pub fn url(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        let ip = detect_lan_ip().unwrap_or_else(|| "127.0.0.1".to_string());
        format!("{scheme}://{ip}:{}", self.port)
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(t) = self.task.take() {
            t.abort();
            info!("LAN Remote server stopped");
        }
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

async fn run_accept_loop(
    listener: TcpListener,
    acceptor: Option<TlsAcceptor>,
    router: Router,
    port: u16,
) {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(pair) => pair,
            Err(err) => {
                warn!("LAN Remote accept error: {err}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        let router_c = router.clone();
        let acceptor_c = acceptor.clone();

        tokio::spawn(async move {
            let service = TowerToHyperService::new(router_c.layer(Extension(peer)));
            let mut http1 = Http1Builder::new();
            http1.keep_alive(false);

            let Some(acceptor) = acceptor_c else {
                if let Err(err) = http1
                    .serve_connection(TokioIo::new(stream), service)
                    .with_upgrades()
                    .await
                {
                    debug!("LAN Remote HTTP connection error from {peer}: {err}");
                }
                return;
            };

            // Peek first byte: TLS ClientHello always starts with 0x16.
            // Redirect plain http:// requests cleanly to https:// on the same port.
            let mut first = [0u8; 1];
            match tokio::time::timeout(Duration::from_secs(3), stream.peek(&mut first)).await {
                Ok(Ok(1)) if first[0] != 0x16 => {
                    redirect_http_to_https(stream, port).await;
                    return;
                }
                Ok(Ok(1)) => {}
                _ => return,
            }

            let tls_stream =
                match tokio::time::timeout(Duration::from_secs(10), acceptor.accept(stream)).await
                {
                    Ok(Ok(s)) => s,
                    Ok(Err(err)) => {
                        debug!("LAN Remote TLS error from {peer}: {err}");
                        return;
                    }
                    Err(_) => {
                        debug!("LAN Remote TLS handshake timed out from {peer}");
                        return;
                    }
                };

            if let Err(err) = http1
                .serve_connection(TokioIo::new(tls_stream), service)
                .with_upgrades()
                .await
            {
                debug!("LAN Remote HTTPS connection error from {peer}: {err}");
            }
        });
    }
}

async fn redirect_http_to_https(mut stream: TcpStream, port: u16) {
    let mut buf = [0u8; 2048];
    let n = match tokio::time::timeout(Duration::from_secs(3), stream.read(&mut buf)).await {
        Ok(Ok(n)) => n,
        _ => 0,
    };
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
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
}

fn create_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index_html))
        .route("/index.html", get(index_html))
        .route("/manifest.json", get(manifest_json))
        .route("/icon.svg", get(icon_svg))
        .route("/api/info", get(api_info))
        .route("/api/pair", post(api_pair))
        .route("/api/verify", post(api_verify))
        .route("/ws", get(ws_handler))
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .with_state(state)
}

fn bytes_response(code: StatusCode, content_type: &'static str, body: impl Into<Body>) -> Response {
    let mut resp = Response::new(body.into());
    *resp.status_mut() = code;
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp
}

async fn index_html() -> Response {
    bytes_response(StatusCode::OK, "text/html; charset=utf-8", INDEX_HTML)
}

async fn manifest_json() -> Response {
    bytes_response(
        StatusCode::OK,
        "application/manifest+json; charset=utf-8",
        MANIFEST_JSON,
    )
}

async fn icon_svg() -> Response {
    bytes_response(StatusCode::OK, "image/svg+xml", ICON_SVG)
}

async fn not_found() -> Response {
    bytes_response(StatusCode::NOT_FOUND, "text/plain; charset=utf-8", "Not Found")
}

async fn api_info(State(state): State<AppState>) -> Response {
    let host = crate::remote::tls::local_hostname();
    let body = serde_json::json!({
        "app": "UziMouse",
        "version": env!("CARGO_PKG_VERSION"),
        "host": host,
        "tls": state.is_tls,
        "require_pin": state.require_pin,
        "clients": state.clients.load(Ordering::Relaxed),
    })
    .to_string();
    bytes_response(StatusCode::OK, "application/json; charset=utf-8", body)
}

#[derive(Deserialize)]
struct PairRequest {
    pin: String,
}

#[derive(Deserialize)]
struct VerifyRequest {
    token: String,
}

async fn api_verify(State(state): State<AppState>, body: Bytes) -> Response {
    let Ok(req) = serde_json::from_slice::<VerifyRequest>(&body) else {
        return bytes_response(
            StatusCode::BAD_REQUEST,
            "application/json; charset=utf-8",
            r#"{"valid":false}"#,
        );
    };
    if state.auth.verify_token(&req.token) {
        bytes_response(
            StatusCode::OK,
            "application/json; charset=utf-8",
            r#"{"valid":true}"#,
        )
    } else {
        bytes_response(
            StatusCode::UNAUTHORIZED,
            "application/json; charset=utf-8",
            r#"{"valid":false}"#,
        )
    }
}

async fn api_pair(State(state): State<AppState>, body: Bytes) -> Response {
    let Ok(req) = serde_json::from_slice::<PairRequest>(&body) else {
        return bytes_response(
            StatusCode::BAD_REQUEST,
            "application/json; charset=utf-8",
            r#"{"error":"invalid_json"}"#,
        );
    };

    match state.auth.pair_with_pin(&req.pin) {
        PairResult::Ok(token) => {
            let resp = serde_json::json!({ "token": token }).to_string();
            bytes_response(StatusCode::OK, "application/json; charset=utf-8", resp)
        }
        PairResult::InvalidPin => bytes_response(
            StatusCode::UNAUTHORIZED,
            "application/json; charset=utf-8",
            r#"{"error":"invalid_pin"}"#,
        ),
        PairResult::LockedOut { retry_after_secs } => {
            let resp = serde_json::json!({
                "error": "locked_out",
                "retry_after_secs": retry_after_secs,
            })
            .to_string();
            bytes_response(
                StatusCode::TOO_MANY_REQUESTS,
                "application/json; charset=utf-8",
                resp,
            )
        }
    }
}

fn extract_query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == key
        {
            return Some(v.to_string());
        }
    }
    None
}

async fn ws_handler(
    State(state): State<AppState>,
    Extension(peer): Extension<SocketAddr>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    let token = query
        .as_deref()
        .and_then(|q| extract_query_param(q, "token"))
        .unwrap_or_default();

    if state.require_pin && !state.auth.verify_token(&token) {
        return bytes_response(
            StatusCode::UNAUTHORIZED,
            "application/json; charset=utf-8",
            r#"{"error":"unauthorized"}"#,
        );
    }

    let is_upgrade = headers
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("websocket"));
    if !is_upgrade {
        return bytes_response(
            StatusCode::BAD_REQUEST,
            "text/plain; charset=utf-8",
            "Expected WebSocket upgrade",
        );
    }

    let peer_str = peer.to_string();
    match ws {
        Ok(upgrade) => {
            upgrade.on_upgrade(move |socket| handle_websocket(socket, peer_str, token, state))
        }
        Err(rej) => rej.into_response(),
    }
}

async fn handle_websocket(mut ws: WebSocket, peer: String, token: String, state: AppState) {
    let count = state.clients.fetch_add(1, Ordering::Relaxed) + 1;
    info!("LAN Remote client connected: {peer} (active: {count})");

    // Send authenticated hello payload containing user-configured custom action buttons
    let public_actions: Vec<PublicActionInfo<'_>> = state
        .actions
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
    let _ = ws.send(Message::Text(hello.into())).await;

    let (reply_tx, mut reply_rx) = tokio_mpsc::unbounded_channel::<String>();
    let mut held_buttons: Vec<MouseButton> = Vec::new();
    let mut watchdog = tokio::time::interval(Duration::from_millis(250));

    while state.running.load(Ordering::SeqCst) {
        if state.require_pin && !state.auth.verify_token(&token) {
            info!("LAN Remote client {peer} revoked after PIN reset");
            let _ = ws.send(Message::Close(None)).await;
            break;
        }

        tokio::select! {
            _ = watchdog.tick() => {}
            Some(msg) = reply_rx.recv() => {
                if ws.send(Message::Text(msg.into())).await.is_err() {
                    break;
                }
            }
            incoming = ws.recv() => match incoming {
                Some(Ok(Message::Text(txt))) => match serde_json::from_str::<RemoteAction>(&txt) {
                    Ok(RemoteAction::Ping) => {
                        if ws.send(Message::Text(r#"{"type":"pong"}"#.into())).await.is_err() {
                            break;
                        }
                    }
                    Ok(RemoteAction::RunAction { id }) => {
                        spawn_custom_action(&id, &state.actions, reply_tx.clone());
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
                        if state.action_tx.send(action).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        debug!("Invalid remote JSON from {peer}: {err}");
                    }
                },
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            }
        }
    }

    // Fail-safe: release any buttons that this client was holding when it disconnected
    for btn in held_buttons {
        let _ = state.action_tx.send(RemoteAction::ButtonUp { button: btn });
    }

    let rem = state.clients.fetch_sub(1, Ordering::Relaxed).saturating_sub(1);
    info!("LAN Remote client disconnected: {peer} (active: {rem})");
}

fn spawn_custom_action(
    id: &str,
    actions: &[RemoteActionDef],
    reply_tx: tokio_mpsc::UnboundedSender<String>,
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
    tokio::task::spawn_blocking(move || {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::mpsc;

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn http_req(port: u16, raw: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s.write_all(raw.as_bytes()).unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn http_routes_auth_and_websocket_work() {
        let port = free_port();
        let auth = Arc::new(RemoteAuth::load_or_create().unwrap());
        let pin = auth.pin();
        let (tx, rx) = mpsc::channel();
        let cfg = RemoteConfig {
            enabled: true,
            bind: "127.0.0.1".into(),
            port,
            tls: false,
            require_pin: true,
            actions: Vec::new(),
            ..RemoteConfig::default()
        };

        let mut handle = RemoteServerHandle::start(&cfg, Arc::clone(&auth), tx).unwrap();
        std::thread::sleep(Duration::from_millis(50));

        // Static + info
        let resp = http_req(port, &format!("GET /api/info HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"));
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
        assert!(resp.contains("\"app\":\"UziMouse\""), "{resp}");

        let resp_root = http_req(port, &format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"));
        assert!(resp_root.starts_with("HTTP/1.1 200 OK"), "{resp_root}");

        // Pair with valid PIN
        let pair_body = format!(r#"{{"pin":"{pin}"}}"#);
        let pair_resp = http_req(
            port,
            &format!(
                "POST /api/pair HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{pair_body}",
                pair_body.len()
            ),
        );
        assert!(pair_resp.starts_with("HTTP/1.1 200 OK"), "{pair_resp}");
        let body_json: serde_json::Value =
            serde_json::from_str(pair_resp.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        let token = body_json["token"].as_str().unwrap().to_string();

        // Verify token
        let ver_body = format!(r#"{{"token":"{token}"}}"#);
        let ver_resp = http_req(
            port,
            &format!(
                "POST /api/verify HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{ver_body}",
                ver_body.len()
            ),
        );
        assert!(ver_resp.starts_with("HTTP/1.1 200 OK"), "{ver_resp}");
        assert!(ver_resp.contains(r#"{"valid":true}"#), "{ver_resp}");

        // Unauthenticated WS rejected with 401
        let unauth_ws = http_req(
            port,
            &format!(
                "GET /ws?token=wrong HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ),
        );
        assert!(unauth_ws.starts_with("HTTP/1.1 401"), "{unauth_ws}");

        // Authenticated WS upgrade + hello + ping/pong + move + button_down fail-safe release
        let mut ws = TcpStream::connect(("127.0.0.1", port)).unwrap();
        ws.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let upgrade_req = format!(
            "GET /ws?token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        ws.write_all(upgrade_req.as_bytes()).unwrap();
        let mut buf = [0u8; 2048];
        let n = ws.read(&mut buf).unwrap();
        let head = String::from_utf8_lossy(&buf[..n]);
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");

        // Helper to send a masked client WS text frame
        let send_text = |stream: &mut TcpStream, txt: &str| {
            let b = txt.as_bytes();
            assert!(b.len() < 126);
            let mask = [0x12u8, 0x34, 0x56, 0x78];
            let mut frame = vec![0x81u8, 0x80 | (b.len() as u8)];
            frame.extend_from_slice(&mask);
            for (i, byte) in b.iter().enumerate() {
                frame.push(byte ^ mask[i % 4]);
            }
            stream.write_all(&frame).unwrap();
        };

        send_text(&mut ws, r#"{"type":"move","dx":7,"dy":-2}"#);
        send_text(&mut ws, r#"{"type":"button_down","button":"left"}"#);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            RemoteAction::Move { dx: 7, dy: -2 }
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            RemoteAction::ButtonDown {
                button: MouseButton::Left
            }
        );

        // Dropping WS must trigger fail-safe ButtonUp
        drop(ws);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            RemoteAction::ButtonUp {
                button: MouseButton::Left
            }
        );

        handle.stop();
    }

    #[test]
    fn tls_port_redirects_plain_http_to_https() {
        let port = free_port();
        let auth = Arc::new(RemoteAuth::load_or_create().unwrap());
        let (tx, _rx) = mpsc::channel();
        let cfg = RemoteConfig {
            enabled: true,
            bind: "127.0.0.1".into(),
            port,
            tls: true,
            require_pin: true,
            actions: Vec::new(),
            ..RemoteConfig::default()
        };

        let mut handle = RemoteServerHandle::start(&cfg, auth, tx).unwrap();
        std::thread::sleep(Duration::from_millis(50));

        let resp = http_req(
            port,
            &format!("GET /hello HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        );
        assert!(resp.starts_with("HTTP/1.1 302 Found"), "{resp}");
        assert!(
            resp.contains(&format!("Location: https://127.0.0.1:{port}/hello")),
            "{resp}"
        );

        handle.stop();
    }
}
