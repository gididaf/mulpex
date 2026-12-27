//! System Text Replacements for a codex (docs/system-replace.md): the
//! `/codex` arm of the daemon's proxy. A codex launched with
//! `-c openai_base_url="http://127.0.0.1:<port>/<secret>/r/<set>/codex"` sends
//! every request here, and this forwards it to OpenAI with its own headers
//! untouched — never Live Token, which is Anthropic's.
//!
//! Codex 0.177 opens a **WebSocket** on `/responses` first and falls back to
//! HTTP only after ~10 s of refused upgrades (measured 2026-12-16), so both
//! are relayed: an HTTP model request is rewritten whole, a WebSocket
//! `response.create` frame is rewritten frame by frame. Everything else (the
//! model list, other frames, every reply) passes as it came.
//!
//! **Upstream.** A ChatGPT login (the request carries `chatgpt-account-id`)
//! goes to `https://chatgpt.com/backend-api/codex`, an API key to
//! `https://api.openai.com/v1` — Codex's own two defaults. A codex pointed at
//! anything else is refused at launch (`mulpex_core::codex_replace::custom_api`).
//! `MULPEX_CODEX_UPSTREAM` overrides both (tests only).

use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};
use tokio_tungstenite::tungstenite::{self, protocol::Role, protocol::WebSocketConfig, Message};

use super::live_token::{hop_by_hop, plain, relay, send, Body};
use super::replace::{self, Dialect, Outcome, Rules};

pub const CHATGPT_UPSTREAM: &str = "https://chatgpt.com/backend-api/codex";
pub const API_UPSTREAM: &str = "https://api.openai.com/v1";

/// `/codex/…` → `/…`; `None` for a path that is not a codex's.
pub fn split_codex(rest: &str) -> Option<&str> {
    let tail = rest.strip_prefix("/codex")?;
    if tail.is_empty() {
        Some("/")
    } else if tail.starts_with('/') || tail.starts_with('?') {
        Some(tail)
    } else {
        None
    }
}

/// Where a codex's request goes, by how it is logged in.
pub fn upstream(headers: &hyper::HeaderMap) -> String {
    if let Ok(u) = std::env::var("MULPEX_CODEX_UPSTREAM") {
        if !u.trim().is_empty() {
            return u.trim().trim_end_matches('/').to_string();
        }
    }
    if headers.contains_key("chatgpt-account-id") {
        CHATGPT_UPSTREAM.to_string()
    } else {
        API_UPSTREAM.to_string()
    }
}

pub(super) fn is_upgrade(req: &Request<Incoming>) -> bool {
    req.headers()
        .get(hyper::header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

pub async fn handle(req: Request<Incoming>, rest: String, rules: Option<Rules>) -> Response<Body> {
    let base = upstream(req.headers());
    if is_upgrade(&req) {
        return websocket(req, base, rest, rules).await;
    }
    let url = format!("{base}{rest}");
    let (mut parts, body) = req.into_parts();
    let mut body = match body.collect().await {
        Ok(b) => b.to_bytes(),
        Err(e) => return plain(StatusCode::BAD_REQUEST, &format!("read body: {e}")),
    };
    if let Some(rules) = rules.as_ref() {
        if parts.method == hyper::Method::POST && replace::codex_endpoint(&rest) {
            // The launch turns Codex's zstd request compression off; a
            // compressed body is one we cannot read, so it does not go out.
            if parts.headers.contains_key(hyper::header::CONTENT_ENCODING) {
                return plain(StatusCode::BAD_GATEWAY, "System Text Replacements: the model request is compressed; it was not sent");
            }
            let meta = parts.headers.get("x-codex-turn-metadata").and_then(|v| v.to_str().ok());
            match replace::rewrite_with(&body, rules, Dialect::Codex, meta) {
                Ok(Outcome::Changed(b)) => {
                    body = Bytes::from(b);
                    parts.headers.remove(hyper::header::CONTENT_LENGTH);
                }
                Ok(Outcome::Unchanged) => {}
                Err(e) => return plain(StatusCode::BAD_GATEWAY, &e),
            }
        }
    }
    // `None`: the codex's own Authorization header goes out as it came.
    match send(&parts, &url, &body, None).await {
        Ok(r) => relay(r),
        Err(e) => plain(StatusCode::BAD_GATEWAY, &format!("codex proxy: {e}")),
    }
}

fn tls() -> Result<Arc<rustls::ClientConfig>, String> {
    static C: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
    C.get_or_init(|| {
        use rustls_platform_verifier::BuilderVerifierExt;
        rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_platform_verifier()
            .map_err(|e| e.to_string())
            .map(|b| Arc::new(b.with_no_client_auth()))
    })
    .clone()
}

/// No size caps: a long conversation's first frame is large, and dropping it
/// would look like a network error to the codex.
pub(super) fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default().max_message_size(None).max_frame_size(None)
}

pub(super) fn empty() -> Body {
    Full::new(Bytes::new()).map_err(|never| match never {}).boxed()
}

/// The upstream URL for a WebSocket: `https` → `wss`, `http` → `ws`.
pub fn ws_url(base: &str, rest: &str) -> String {
    let base = if let Some(b) = base.strip_prefix("https://") {
        format!("wss://{b}")
    } else if let Some(b) = base.strip_prefix("http://") {
        format!("ws://{b}")
    } else {
        base.to_string()
    };
    format!("{base}{rest}")
}

/// Relay a WebSocket: connect upstream first (with the codex's own headers),
/// and only then accept the codex's upgrade — so an upstream refusal reaches
/// the codex as the same refusal, and it falls back to HTTP as it would have.
async fn websocket(mut req: Request<Incoming>, base: String, rest: String, rules: Option<Rules>) -> Response<Body> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let Some(key) = req.headers().get("sec-websocket-key").cloned() else {
        return plain(StatusCode::BAD_REQUEST, "websocket upgrade without a key");
    };
    let mut up = match ws_url(&base, &rest).into_client_request() {
        Ok(r) => r,
        Err(e) => return plain(StatusCode::BAD_GATEWAY, &format!("codex proxy: {e}")),
    };
    for (k, v) in req.headers() {
        let n = k.as_str();
        // tungstenite writes its own handshake headers. No extensions: it
        // speaks no permessage-deflate, so the frames stay readable.
        if hop_by_hop(n) || n.starts_with("sec-websocket-") {
            continue;
        }
        up.headers_mut().append(k.clone(), v.clone());
    }
    let connector = match tls() {
        Ok(c) => tokio_tungstenite::Connector::Rustls(c),
        Err(e) => return plain(StatusCode::BAD_GATEWAY, &format!("codex proxy: tls: {e}")),
    };
    let (upstream_ws, resp) =
        match tokio_tungstenite::connect_async_tls_with_config(up, Some(ws_config()), true, Some(connector)).await {
            Ok(x) => x,
            Err(tungstenite::Error::Http(r)) => {
                let mut out = Response::builder().status(r.status());
                for (k, v) in r.headers() {
                    if !hop_by_hop(k.as_str()) {
                        out = out.header(k, v);
                    }
                }
                let body = r.body().clone().unwrap_or_default();
                return out
                    .body(Full::new(Bytes::from(body)).map_err(|never| match never {}).boxed())
                    .unwrap_or_else(|e| plain(StatusCode::BAD_GATEWAY, &e.to_string()));
            }
            Err(e) => return plain(StatusCode::BAD_GATEWAY, &format!("codex proxy: websocket: {e}")),
        };
    let on_upgrade = hyper::upgrade::on(&mut req);
    let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    let mut out = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(hyper::header::CONNECTION, "upgrade")
        .header(hyper::header::UPGRADE, "websocket")
        .header("sec-websocket-accept", accept);
    // The handshake reply's own headers (rate limits, model, request id): the
    // codex reads them off the upgrade just as it would from OpenAI.
    for (k, v) in resp.headers() {
        let n = k.as_str();
        if hop_by_hop(n) || n.starts_with("sec-websocket-") {
            continue;
        }
        out = out.header(k, v);
    }
    tokio::spawn(async move {
        let Ok(upgraded) = on_upgrade.await else { return };
        let io = hyper_util::rt::TokioIo::new(upgraded);
        let client_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(io, Role::Server, Some(ws_config())).await;
        pump(client_ws, upstream_ws, rules).await;
    });
    out.body(empty()).unwrap_or_else(|e| plain(StatusCode::BAD_GATEWAY, &e.to_string()))
}

async fn pump<C, U>(client: tokio_tungstenite::WebSocketStream<C>, upstream: tokio_tungstenite::WebSocketStream<U>, rules: Option<Rules>)
where
    C: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    U: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut cw, mut cr) = client.split();
    let (mut uw, mut ur) = upstream.split();
    let up = async {
        while let Some(Ok(m)) = cr.next().await {
            let m = match (m, rules.as_ref()) {
                (Message::Text(t), Some(rules)) => match replace::rewrite_ws_frame(t.as_str(), rules) {
                    Ok(Some(new)) => Message::Text(new.into()),
                    Ok(None) => Message::Text(t),
                    // Unreadable: refused, never sent as is. Closing makes the
                    // codex retry; its HTTP retry is refused the same way.
                    Err(e) => {
                        eprintln!("[ptyd] codex proxy: {e}");
                        let _ = uw.send(Message::Close(None)).await;
                        return;
                    }
                },
                (m, _) => m,
            };
            if uw.send(m).await.is_err() {
                return;
            }
        }
        let _ = uw.send(Message::Close(None)).await;
    };
    let down = async {
        while let Some(Ok(m)) = ur.next().await {
            if cw.send(m).await.is_err() {
                return;
            }
        }
        let _ = cw.close().await;
    };
    tokio::select! {
        _ = up => {}
        _ = down => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_codex_prefix_is_split_off() {
        assert_eq!(split_codex("/codex/responses"), Some("/responses"));
        assert_eq!(split_codex("/codex"), Some("/"));
        assert_eq!(split_codex("/codex?x=1"), Some("?x=1"));
        assert_eq!(split_codex("/codexy/responses"), None);
        assert_eq!(split_codex("/v1/messages"), None);
    }

    #[test]
    fn the_upstream_follows_the_login() {
        let mut h = hyper::HeaderMap::new();
        assert_eq!(upstream(&h), API_UPSTREAM);
        h.insert("chatgpt-account-id", "a".parse().unwrap());
        assert_eq!(upstream(&h), CHATGPT_UPSTREAM);
    }

    #[test]
    fn websocket_urls() {
        assert_eq!(ws_url(CHATGPT_UPSTREAM, "/responses"), "wss://chatgpt.com/backend-api/codex/responses");
        assert_eq!(ws_url("http://127.0.0.1:9/x", "/responses"), "ws://127.0.0.1:9/x/responses");
    }
}
