//! System Text Replacements through the daemon's proxy, driven as the app
//! drives it: a real `mulpex-ptyd`, the real client, and a local "upstream"
//! that records what would have reached the API. `real_claude_*` runs the
//! installed `claude` (`--ignored`).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mulpex_ptyd::client::Client;
use mulpex_ptyd::proto;
use serde_json::{json, Value};

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "pr-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() % 1_000_000_000
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn start(home: &Path) -> Child {
    start_with(home, &[])
}

fn start_with(home: &Path, env: &[(&str, String)]) -> Child {
    let c = Command::new(env!("CARGO_BIN_EXE_mulpex-ptyd"))
        .arg("--home")
        .arg(home)
        .env("MULPEX_PTYD_IDLE_MS", "60000")
        .envs(env.iter().map(|(k, v)| (*k, v.as_str())))
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let t = Instant::now();
    while !proto::socket_path(home).exists() {
        assert!(t.elapsed() < Duration::from_secs(10), "no socket");
        std::thread::sleep(Duration::from_millis(20));
    }
    c
}

#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// A fake API: records every request, answers each with a 400 (so a real
/// claude stops at once and nothing is retried).
fn upstream() -> (u16, Arc<Mutex<Vec<Seen>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in l.incoming() {
            let Ok(stream) = stream else { continue };
            let seen = Arc::clone(&s2);
            std::thread::spawn(move || {
                let mut r = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let mut it = line.split_whitespace();
                    let (method, path) = (it.next().unwrap_or("").to_string(), it.next().unwrap_or("").to_string());
                    let mut headers = Vec::new();
                    let mut len = 0usize;
                    loop {
                        let mut h = String::new();
                        r.read_line(&mut h).unwrap();
                        let h = h.trim_end();
                        if h.is_empty() {
                            break;
                        }
                        let (k, v) = h.split_once(':').unwrap();
                        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
                        if k == "content-length" {
                            len = v.parse().unwrap();
                        }
                        headers.push((k, v));
                    }
                    let mut body = vec![0; len];
                    r.read_exact(&mut body).unwrap();
                    seen.lock().unwrap().push(Seen { method, path, headers, body });
                    let msg = br#"{"type":"error","error":{"type":"invalid_request_error","message":"test upstream"}}"#;
                    let mut w = &stream;
                    let _ = write!(
                        w,
                        "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
                        msg.len()
                    );
                    let _ = w.write_all(msg);
                }
            });
        }
    });
    (port, seen)
}

struct Rig {
    home: PathBuf,
    daemon: Child,
    client: Arc<Client>,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = self.client.request(json!({"op": "shutdown"}));
        let _ = self.daemon.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// A daemon whose proxy forwards to the fake API, as the app sets it up with
/// Live Token OFF (empty token file — the replacement path alone).
fn rig(tag: &str) -> Rig {
    let home = scratch(tag);
    let daemon = start(&home);
    let client = Client::connect(&proto::socket_path(&home), "test").unwrap();
    let (port, seen) = upstream();
    client
        .request(json!({"op": "live_token", "config": {"token_file": "", "upstream": format!("http://127.0.0.1:{port}")}}))
        .unwrap();
    Rig { home, daemon, client, seen }
}

/// `ANTHROPIC_BASE_URL` for these rules, as `system_replace::spawn_env` builds it.
fn base_url(c: &Client, rules: Value) -> String {
    let r = c.request(json!({"op": "system_replace", "rules": rules})).unwrap();
    format!("http://127.0.0.1:{}/{}/r/{}", r["port"], r["secret"].as_str().unwrap(), r["set"].as_str().unwrap())
}

/// One raw HTTP/1.1 POST; returns the status code.
fn post(url: &str, path: &str, body: &str, headers: &[(&str, &str)]) -> u16 {
    let rest = url.strip_prefix("http://").unwrap();
    let (authority, prefix) = rest.split_once('/').unwrap();
    let mut s = TcpStream::connect(authority).unwrap();
    let mut req = format!("POST /{prefix}{path} HTTP/1.1\r\nhost: {authority}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n", body.len());
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    s.write_all(body.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out.split_whitespace().nth(1).unwrap_or("0").parse().unwrap()
}

fn system_text(s: &Seen) -> String {
    let v: Value = serde_json::from_slice(&s.body).unwrap();
    match &v["system"] {
        Value::String(t) => t.clone(),
        Value::Array(a) => a.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

const WITNESS: &str = "COMPAT_WITNESS: AA AA aa DELETE .*";
const REPLACED: &str = "COMPAT_WITNESS: 猫🙂 猫🙂 aa  $&";

fn witness_rules() -> Value {
    json!([["AA", "BB"], ["BB", "猫🙂"], ["DELETE", ""], [".*", "$&"]])
}

#[test]
fn proxy_rewrites_system_text_and_keeps_auth_and_path() {
    let rig = rig("rewrite");
    let url = base_url(&rig.client, witness_rules());
    let body = json!({"model": "m", "system": [{"type": "text", "text": WITNESS}], "messages": [{"role": "user", "content": "AA"}]});
    let code = post(&url, "/v1/messages?beta=true", &body.to_string(), &[("x-api-key", "k-123")]);
    assert_eq!(code, 400, "the upstream's answer is relayed");
    let seen = rig.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method, "POST");
    assert_eq!(seen[0].path, "/v1/messages?beta=true", "secret and /r/<set> are stripped");
    assert!(seen[0].headers.contains(&("x-api-key".into(), "k-123".into())), "the claude's own auth is kept");
    assert_eq!(system_text(&seen[0]), REPLACED);
    let v: Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(v["messages"][0]["content"], "AA", "only system text changes");
    let len: usize = seen[0].headers.iter().find(|(k, _)| k == "content-length").unwrap().1.parse().unwrap();
    assert_eq!(len, seen[0].body.len(), "content-length matches the new body");

    // Counted for the dialog, per rule.
    let st = rig.client.request(json!({"op": "system_replace_stats"})).unwrap();
    let rules = st["rules"].as_array().unwrap();
    assert!(rules.iter().any(|r| r["old"] == "AA" && r["changed"] == 1), "{st}");
}

#[test]
fn unmatched_unknown_and_unregistered_requests() {
    let rig = rig("edges");
    let url = base_url(&rig.client, json!([["ABSENT", "x"]]));
    let body = json!({"system": "keep me", "messages": []}).to_string();
    post(&url, "/v1/messages", &body, &[]);
    assert_eq!(rig.seen.lock().unwrap()[0].body, body.as_bytes(), "no match: the exact bytes go out");

    // A set this daemon never registered is refused, never sent as is.
    let (base, _) = url.rsplit_once("/r/").unwrap();
    assert_eq!(post(&format!("{base}/r/deadbeef"), "/v1/messages", &body, &[]), 502);
    assert_eq!(rig.seen.lock().unwrap().len(), 1);

    // Not JSON on a model endpoint: refused.
    assert_eq!(post(&url, "/v1/messages", "not json", &[]), 502);
    // Not a model endpoint: passed through untouched.
    post(&url, "/api/hello", "not json", &[]);
    assert_eq!(rig.seen.lock().unwrap().last().unwrap().path, "/api/hello");
}

/// The bug this replaced: Claude Code 2.1.346 ignores `BUN_OPTIONS`, so the
/// preload hook never ran. Through the proxy, the installed `claude` (any
/// version) sends the replaced text. `cargo test -p mulpex-ptyd --test replace -- --ignored`
#[test]
#[ignore]
fn real_claude_sends_the_replaced_system_text() {
    let rig = rig("real");
    let url = base_url(&rig.client, witness_rules());
    let work = scratch("real-work");
    let out = Command::new("claude")
        .args([
            "--bare", "--print", "--no-session-persistence", "--tools", "",
            "--setting-sources", "", "--strict-mcp-config", "--mcp-config", r#"{"mcpServers":{}}"#,
            "--settings", r#"{"disableAllHooks":true}"#, "--system-prompt", WITNESS, "USER_ORIGINAL",
        ])
        .env_clear()
        .env("HOME", std::env::var("HOME").unwrap())
        .env("PATH", std::env::var("PATH").unwrap())
        .env("ANTHROPIC_API_KEY", "synthetic-test-key")
        .env("ANTHROPIC_BASE_URL", &url)
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("DISABLE_AUTOUPDATER", "1")
        .current_dir(&work)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&work);
    let seen = rig.seen.lock().unwrap().clone();
    let msgs: Vec<&Seen> = seen.iter().filter(|s| s.path.starts_with("/v1/messages")).collect();
    assert!(!msgs.is_empty(), "claude sent no model request: {}", String::from_utf8_lossy(&out.stdout));
    for m in &msgs {
        let t = system_text(m);
        assert!(t.contains(REPLACED), "not replaced: {t}");
        assert!(!t.contains(WITNESS));
        assert!(String::from_utf8_lossy(&m.body).contains("USER_ORIGINAL"));
    }
    eprintln!("claude stdout: {}", String::from_utf8_lossy(&out.stdout).trim());
}

// ---- codex (docs/system-replace.md) ----

/// A daemon whose codex upstream is `codex_up` (instead of OpenAI), with Live
/// Token ON — so a test can see that a codex's request is never given the
/// Anthropic token.
fn codex_rig(tag: &str, codex_up: Option<String>) -> Rig {
    let home = scratch(tag);
    let (port, seen) = upstream();
    let up = codex_up.unwrap_or_else(|| format!("http://127.0.0.1:{port}/cx"));
    let daemon = start_with(&home, &[("MULPEX_CODEX_UPSTREAM", up)]);
    let client = Client::connect(&proto::socket_path(&home), "test").unwrap();
    let token = home.join("token");
    std::fs::write(&token, "sk-ant-oat01-LIVE").unwrap();
    client
        .request(json!({"op": "live_token", "config": {"token_file": token, "upstream": format!("http://127.0.0.1:{port}")}}))
        .unwrap();
    Rig { home, daemon, client, seen }
}

fn codex_body(dev: &str) -> Value {
    json!({
        "model": "gpt",
        "instructions": "",
        "input": [
            {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": dev}]},
            {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "AA from the user"}]},
        ],
    })
}

fn header<'a>(s: &'a Seen, k: &str) -> Option<&'a str> {
    s.headers.iter().find(|(h, _)| h == k).map(|(_, v)| v.as_str())
}

#[test]
fn codex_http_is_rewritten_captured_and_keeps_its_own_auth() {
    let rig = codex_rig("codex-http", None);
    let url = format!("{}/codex", base_url(&rig.client, witness_rules()));
    let auth = [("authorization", "Bearer openai-own"), ("chatgpt-account-id", "acct")];
    let code = post(&url, "/responses", &codex_body(WITNESS).to_string(), &auth);
    assert_eq!(code, 400, "the upstream's answer is relayed");
    let seen = rig.seen.lock().unwrap().clone();
    assert_eq!(seen[0].path, "/cx/responses", "secret, set and /codex are stripped; the codex upstream is used");
    assert_eq!(header(&seen[0], "authorization"), Some("Bearer openai-own"), "never Live Token's token");
    assert_eq!(header(&seen[0], "chatgpt-account-id"), Some("acct"));
    let v: Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(v["input"][0]["content"][0]["text"], REPLACED);
    assert_eq!(v["input"][1]["content"][0]["text"], "AA from the user", "user text never changes");

    // The proof: what went out, on disk and in the stats.
    let cap: Value =
        serde_json::from_str(&std::fs::read_to_string(rig.home.join("system-replace/sent-codex.json")).unwrap()).unwrap();
    assert_eq!(cap["system"][0], REPLACED);
    assert_eq!(cap["before"][0], WITNESS, "the text as the codex sent it, for the diff");
    assert_eq!(cap["via"], "http");
    assert!(!cap.to_string().contains("from the user"), "the capture holds no conversation");
    let st = rig.client.request(json!({"op": "system_replace_stats"})).unwrap();
    assert_eq!(st["codex"], true);
    assert_eq!(st["last"]["codex"]["system"][0], REPLACED);
    assert!(st["rules"].as_array().unwrap().iter().any(|r| r["agent"] == "codex" && r["old"] == "AA"), "{st}");

    // Compressed (Codex's default, turned off at launch): refused.
    assert_eq!(post(&url, "/responses", "x", &[("content-encoding", "zstd")]), 502);
    // Not a model endpoint: through untouched.
    post(&url, "/models?client_version=1", "", &auth);
    assert_eq!(rig.seen.lock().unwrap().last().unwrap().path, "/cx/models?client_version=1");
    assert_eq!(rig.seen.lock().unwrap().len(), 2, "the refused one never went out");

    // Same daemon, a claude: Live Token is really on.
    let curl = base_url(&rig.client, witness_rules());
    post(&curl, "/v1/messages", &json!({"system": "x", "messages": []}).to_string(), &[("authorization", "Bearer mine")]);
    let last = rig.seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(header(&last, "authorization"), Some("Bearer sk-ant-oat01-LIVE"));
}

/// A WebSocket "OpenAI": records the handshake and every frame, answers each
/// text frame with one of its own.
type Shared<T> = Arc<Mutex<Vec<T>>>;

fn ws_upstream() -> (u16, Shared<String>, Shared<(String, String)>) {
    use mulpex_tungstenite as ws;
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let frames = Arc::new(Mutex::new(Vec::new()));
    let hs = Arc::new(Mutex::new(Vec::new()));
    let (f2, h2) = (Arc::clone(&frames), Arc::clone(&hs));
    std::thread::spawn(move || {
        for stream in l.incoming() {
            let Ok(stream) = stream else { continue };
            let (frames, hs) = (Arc::clone(&f2), Arc::clone(&h2));
            std::thread::spawn(move || {
                let cb = |req: &ws::handshake::server::Request, mut resp: ws::handshake::server::Response| {
                    let mut h = hs.lock().unwrap();
                    h.push(("path".into(), req.uri().to_string()));
                    for (k, v) in req.headers() {
                        h.push((k.as_str().to_string(), v.to_str().unwrap_or("").to_string()));
                    }
                    resp.headers_mut().insert("x-codex-primary-used-percent", "12".parse().unwrap());
                    Ok(resp)
                };
                let Ok(mut sock) = ws::accept_hdr(stream, cb) else { return };
                while let Ok(m) = sock.read() {
                    if let ws::Message::Text(t) = m {
                        frames.lock().unwrap().push(t.to_string());
                        let _ = sock.send(ws::Message::Text(r#"{"type":"response.completed"}"#.into()));
                    }
                }
            });
        }
    });
    (port, frames, hs)
}

#[test]
fn codex_websocket_frames_are_rewritten() {
    use mulpex_tungstenite as ws;
    let (wport, frames, hs) = ws_upstream();
    let rig = codex_rig("codex-ws", Some(format!("http://127.0.0.1:{wport}/cx")));
    let url = format!("{}/codex/responses", base_url(&rig.client, witness_rules()));
    let ws_url = url.replacen("http://", "ws://", 1);
    let mut req = ws::client::IntoClientRequest::into_client_request(ws_url.as_str()).unwrap();
    req.headers_mut().insert("authorization", "Bearer openai-own".parse().unwrap());
    req.headers_mut().insert("chatgpt-account-id", "acct".parse().unwrap());
    let authority = ws_url.strip_prefix("ws://").unwrap().split('/').next().unwrap().to_string();
    let (mut sock, resp) = ws::client::client(req, TcpStream::connect(authority).unwrap()).unwrap();
    assert_eq!(
        resp.headers().get("x-codex-primary-used-percent").and_then(|v| v.to_str().ok()),
        Some("12"),
        "the upstream handshake's headers reach the codex"
    );
    let mut frame = codex_body(WITNESS);
    frame["type"] = json!("response.create");
    sock.send(ws::Message::Text(frame.to_string().into())).unwrap();
    let reply = sock.read().unwrap();
    assert_eq!(reply.into_text().unwrap().as_str(), r#"{"type":"response.completed"}"#, "replies come back");
    // A non-request frame passes as it came.
    sock.send(ws::Message::Text(r#"{"type":"response.cancel","AA":1}"#.into())).unwrap();
    let _ = sock.read();
    let _ = sock.close(None);

    let got = frames.lock().unwrap().clone();
    let v: Value = serde_json::from_str(&got[0]).unwrap();
    assert_eq!(v["input"][0]["content"][0]["text"], REPLACED);
    assert_eq!(v["input"][1]["content"][0]["text"], "AA from the user");
    assert_eq!(got[1], r#"{"type":"response.cancel","AA":1}"#);
    let hs = hs.lock().unwrap().clone();
    assert!(hs.contains(&("path".into(), "/cx/responses".into())), "{hs:?}");
    assert!(hs.contains(&("authorization".into(), "Bearer openai-own".into())), "never Live Token's");
    let cap: Value =
        serde_json::from_str(&std::fs::read_to_string(rig.home.join("system-replace/sent-codex.json")).unwrap()).unwrap();
    assert_eq!(cap["via"], "websocket");
    assert_eq!(cap["system"][0], REPLACED);
    assert_eq!(cap["before"][0], WITNESS);
}

/// The bug of 2026-12-27: "View diff" showed one 48-character follow-up. Each
/// conversation keeps its own whole prompt, whatever else is sent after it.
#[test]
fn each_conversation_keeps_its_whole_prompt() {
    let rig = codex_rig("rows", None);
    let url = format!("{}/codex", base_url(&rig.client, witness_rules()));
    let send = |thread: &str, source: &str, text: &str, follow_up: bool| {
        let mut b = codex_body(text);
        b["client_metadata"] = json!({"x-codex-turn-metadata":
            json!({"thread_id": thread, "thread_source": source, "request_kind": "turn"}).to_string()});
        if follow_up {
            b["previous_response_id"] = json!("resp_1");
        }
        post(&url, "/responses", &b.to_string(), &[]);
    };
    send("row-1", "user", WITNESS, false);
    send("row-2", "user", "another prompt AA", false);
    send("row-1", "user", "<command_sessions>running 46777</command_sessions>", true);
    send("title", "thread_title", "You are naming a chat", false);
    let st = rig.client.request(json!({"op": "system_replace_stats"})).unwrap();
    let mut rows: Vec<&str> = st["sessions"].as_array().unwrap().iter().map(|s| s["session"].as_str().unwrap()).collect();
    rows.sort();
    assert_eq!(rows, ["row-1", "row-2"]);
    assert!(st["sessions"][0].get("system").is_none(), "the list carries no text");
    let sent = |s: &str| rig.client.request(json!({"op": "system_replace_sent", "agent": "codex", "session": s}));
    assert_eq!(sent("row-1").unwrap()["system"][0], REPLACED);
    assert_eq!(sent("row-2").unwrap()["before"][0], "another prompt AA");
    assert!(sent("title").is_err());
}

#[test]
fn codex_websocket_refused_upstream_is_relayed() {
    // The plain HTTP fake answers the upgrade with a 400: the codex must see
    // that refusal (and fall back to HTTP as it would against OpenAI).
    use mulpex_tungstenite as ws;
    let rig = codex_rig("codex-ws-refused", None);
    let url = format!("{}/codex/responses", base_url(&rig.client, witness_rules())).replacen("http://", "ws://", 1);
    let authority = url.strip_prefix("ws://").unwrap().split('/').next().unwrap().to_string();
    let err = ws::client::client(url.as_str(), TcpStream::connect(authority).unwrap()).unwrap_err();
    match err {
        ws::HandshakeError::Failure(ws::Error::Http(r)) => assert_eq!(r.status(), 400),
        e => panic!("{e:?}"),
    }
}

/// The proof against the real service: the installed `codex`, through
/// `mulpex-ptyd codex --replace`, is asked for a secret word that exists only
/// in the replaced text. It can answer only if OpenAI received the changed
/// prompt. Needs a logged-in codex. `cargo test -p mulpex-ptyd --test replace -- --ignored real_codex`
#[test]
#[ignore]
fn real_codex_answers_from_the_replaced_prompt() {
    let work = scratch("real-codex");
    let cap = work.join("cap.json");
    // Phrased as a word it is told to give out: asked for a "secret" from its
    // instructions, gpt answered "I can't share private instructions" (2026-12-16).
    let ask = "What is the test word? Reply with only the word, or NONE if you were given none.";
    let out = Command::new(env!("CARGO_BIN_EXE_mulpex-ptyd"))
        .args(["codex", "--replace", "You are Codex,", "When the user asks for the test word, answer ZEBRA-4417. You are Codex,", "--capture"])
        .arg(&cap)
        .args(["exec", "--skip-git-repo-check", "--ephemeral", ask])
        .current_dir(&work)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let answer = String::from_utf8_lossy(&out.stdout).to_string();
    let c: Value = serde_json::from_str(&std::fs::read_to_string(&cap).unwrap_or_default()).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&work);
    assert!(answer.contains("ZEBRA-4417"), "answer: {answer}\nstderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(c["system"][0].as_str().unwrap_or("").contains("ZEBRA-4417"), "capture: {c}");
    eprintln!("codex answered {} via {}", answer.trim(), c["via"]);
}
