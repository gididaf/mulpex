//! "View system prompt" (docs/system-replace.md): a proxy that **catches** an
//! agent's first whole prompt and answers its model requests itself. Nothing
//! asked of a model leaves the machine, so a look costs no tokens.
//!
//! It lives in this crate for the pieces it shares with the real proxy, but it
//! runs **inside the app** (`src-tauri/src/system_view.rs`), never the daemon:
//! it works however old the running daemon is.

use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Method, Request, Response, StatusCode};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::{handshake::derive_accept_key, protocol::Role, Message};

use super::codex_proxy::{self, empty, is_upgrade, ws_config};
use super::live_token::{plain, runtime, strip_secret, Body};
use super::replace::{self, Dialect, Rules};

/// A catcher: listens until dropped.
pub struct Catcher {
    /// The agent's base URL (`ANTHROPIC_BASE_URL` / `openai_base_url`).
    pub url: String,
    rx: Receiver<Value>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Catcher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Shared {
    d: Dialect,
    secret: String,
    rules: Rules,
    tx: Sender<Value>,
}

impl Catcher {
    /// `rules` (may be empty) are what the capture's `system` side shows applied.
    pub fn start(d: Dialect, rules: Rules, secret: String) -> Result<Self, String> {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("bind: {e}"))?;
        l.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = l.local_addr().map_err(|e| e.to_string())?.port();
        let url = format!("http://127.0.0.1:{port}/{secret}");
        // The codex's own TLS needs a provider (the model list is forwarded).
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (tx, rx) = channel();
        let shared = Arc::new(Shared { d, secret, rules, tx });
        let task = runtime().spawn(async move {
            let Ok(l) = tokio::net::TcpListener::from_std(l) else { return };
            loop {
                let Ok((stream, _)) = l.accept().await else {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let shared = Arc::clone(&shared);
                tokio::spawn(async move {
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(
                            hyper_util::rt::TokioIo::new(stream),
                            hyper::service::service_fn(move |r| {
                                let s = Arc::clone(&shared);
                                async move { Ok::<_, std::convert::Infallible>(handle(r, s).await) }
                            }),
                        )
                        .with_upgrades()
                        .await;
                });
            }
        });
        Ok(Self { url, rx, task })
    }

    /// The caught prompt (`replace::preview`'s record), or `None` if none came
    /// within `t`.
    pub fn wait(&self, t: Duration) -> Option<Value> {
        match self.rx.recv_timeout(t) {
            Ok(v) => Some(v),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => None,
        }
    }
}

/// The answer to a model request: an error no agent retries.
fn refused() -> Response<Body> {
    let msg = json!({"type": "error", "error": {"type": "invalid_request_error", "message": "Mulpex caught this request; it was not sent"}});
    let mut r = Response::new(Full::new(Bytes::from(msg.to_string())).map_err(|never| match never {}).boxed());
    *r.status_mut() = StatusCode::BAD_REQUEST;
    r.headers_mut().insert(hyper::header::CONTENT_TYPE, hyper::header::HeaderValue::from_static("application/json"));
    r
}

async fn handle(req: Request<Incoming>, s: Arc<Shared>) -> Response<Body> {
    let pq = req.uri().path_and_query().map(|x| x.as_str()).unwrap_or("/").to_string();
    let Some(rest) = strip_secret(&pq, &s.secret).map(str::to_string) else {
        return plain(StatusCode::FORBIDDEN, "not a Mulpex agent");
    };
    if s.d == Dialect::Codex {
        if is_upgrade(&req) {
            return websocket(req, s);
        }
        // Codex picks the prompt from the live model list; without it, it could
        // fall back to a bundled one and the look would be wrong.
        if req.method() == Method::GET && rest.split('?').next() == Some("/models") {
            return codex_proxy::handle(req, rest, None).await;
        }
    }
    let model = match s.d {
        Dialect::Claude => replace::model_endpoint(&rest),
        Dialect::Codex => replace::codex_endpoint(&rest),
    };
    let (parts, body) = req.into_parts();
    if model && parts.method == Method::POST {
        if let Ok(b) = body.collect().await {
            let meta = parts.headers.get("x-codex-turn-metadata").and_then(|v| v.to_str().ok());
            if let Some(v) = replace::preview(&b.to_bytes(), &s.rules, s.d, meta, "http") {
                let _ = s.tx.send(v);
            }
        }
    }
    refused()
}

/// A codex's WebSocket, answered here: the warm-up gets an empty reply (the
/// codex waits for it), the first real frame is the catch.
fn websocket(mut req: Request<Incoming>, s: Arc<Shared>) -> Response<Body> {
    let Some(key) = req.headers().get("sec-websocket-key").cloned() else {
        return plain(StatusCode::BAD_REQUEST, "websocket upgrade without a key");
    };
    let on_upgrade = hyper::upgrade::on(&mut req);
    tokio::spawn(async move {
        let Ok(up) = on_upgrade.await else { return };
        let io = hyper_util::rt::TokioIo::new(up);
        let mut ws = tokio_tungstenite::WebSocketStream::from_raw_socket(io, Role::Server, Some(ws_config())).await;
        while let Some(Ok(m)) = ws.next().await {
            let Message::Text(t) = m else { continue };
            if let Some(v) = replace::preview(t.as_bytes(), &s.rules, Dialect::Codex, None, "websocket") {
                let _ = s.tx.send(v);
                break;
            }
            for ty in ["response.created", "response.completed"] {
                let ev = json!({"type": ty, "response": {"id": "resp_mulpex_view", "object": "response", "output": []}});
                if ws.send(Message::Text(ev.to_string().into())).await.is_err() {
                    return;
                }
            }
        }
        let _ = ws.close(None).await;
    });
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(hyper::header::CONNECTION, "upgrade")
        .header(hyper::header::UPGRADE, "websocket")
        .header("sec-websocket-accept", derive_accept_key(key.as_bytes()))
        .body(empty())
        .unwrap_or_else(|e| plain(StatusCode::BAD_GATEWAY, &e.to_string()))
}
