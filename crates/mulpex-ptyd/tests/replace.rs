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
    let c = Command::new(env!("CARGO_BIN_EXE_mulpex-ptyd"))
        .arg("--home")
        .arg(home)
        .env("MULPEX_PTYD_IDLE_MS", "60000")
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
