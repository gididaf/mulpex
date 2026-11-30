//! Local Coder: a claude whose API is a self-hosted model instead of Anthropic
//! (`local#N`, docs/local-coder.md).
//!
//! It is the same `claude` binary, hooks, MCP server and rules as any claude —
//! `Agent::Local`, whose `cli()` is Claude. What differs is only the spawn env
//! ([`apply_env`]): `ANTHROPIC_BASE_URL` = the server, `ANTHROPIC_AUTH_TOKEN` =
//! the user's `lc_…` key, every Anthropic credential and Live Token stripped,
//! so no Anthropic token can ever reach the server.
//!
//! **Config** (`<mulpex home>/local-coder.json`, 0600): `{url, key, label, id,
//! model}`, one per Mulpex — so per host: a remote host's tab reads and writes
//! the host's own file through the same commands.
//!
//! **Invite code**: `"mpxlc1." + base64url-no-pad(JSON {"u": url, "k": key,
//! "l": label})`. The format is shared with the server's tooling; keep it exact.
//!
//! **Admin**: only a Mac with `~/.config/llm-dreamvps/admin.key` can mint and
//! revoke keys (Invite…, Manage Keys…, and the automatic setup of a connected
//! remote host — [`provision_host`]).

use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The server every admin call goes to.
pub const DEFAULT_URL: &str = "https://llm.dreamvps.com";
/// What the spawn env names the model when the server did not say.
pub const DEFAULT_MODEL: &str = "qwen3.8-27b";
const INVITE_PREFIX: &str = "mpxlc1.";
/// The `--model` an interactive local coder is launched with (see [`spawn_env`]).
pub const LOCAL_MODEL_ARG: &str = "sonnet";
const AUTO_COMPACT_WINDOW: u32 = 200_000;

/// Env a local coder must never carry: Anthropic credentials (they would be
/// sent to our server), a base URL of the user's own or Live Token's proxy,
/// and the cloud-provider switches that would route it elsewhere.
pub const STRIP_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_CUSTOM_HEADERS",
    "ANTHROPIC_MODEL",
    "ANTHROPIC_SMALL_FAST_MODEL",
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_SUBAGENT_MODEL",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "ENABLE_TOOL_SEARCH",
];

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Config {
    pub url: String,
    pub key: String,
    #[serde(default)]
    pub label: String,
    /// The key's id on the server (`/whoami`).
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub model: String,
}

impl Config {
    fn model(&self) -> &str {
        if self.model.trim().is_empty() { DEFAULT_MODEL } else { self.model.trim() }
    }
}

fn config_path() -> PathBuf {
    mulpex_core::mulpex_home().join("local-coder.json")
}

/// The saved connection, if any.
pub fn config() -> Option<Config> {
    let c: Config = serde_json::from_str(&std::fs::read_to_string(config_path()).ok()?).ok()?;
    (!c.url.trim().is_empty() && !c.key.trim().is_empty()).then_some(c)
}

fn save(c: &Config) -> Result<(), String> {
    let path = config_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(c).map_err(|e| e.to_string())?;
    crate::secrets::write_private(&path, &text)
}

fn clear() -> Result<(), String> {
    match std::fs::remove_file(config_path()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("remove {}: {e}", config_path().display())),
    }
}

// ---------- invite codes ----------

pub fn encode_invite(url: &str, key: &str, label: &str) -> String {
    let body = json!({"u": url, "k": key, "l": label}).to_string();
    format!("{INVITE_PREFIX}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(body))
}

/// `(url, key, label)` from an invite code. Tolerates whitespace and line
/// breaks a chat app may have added, and padding.
pub fn decode_invite(code: &str) -> Result<(String, String, String), String> {
    let compact: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    let bad = || "That is not a Local Coder invite code (it starts with \"mpxlc1.\").".to_string();
    let rest = compact.strip_prefix(INVITE_PREFIX).ok_or_else(bad)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(rest.trim_end_matches('='))
        .map_err(|_| bad())?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| bad())?;
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let (url, key) = (s("u"), s("k"));
    if url.is_empty() || key.is_empty() {
        return Err(bad());
    }
    Ok((url.trim_end_matches('/').to_string(), key, s("l")))
}

// ---------- the server ----------

fn http(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .build()
        .into()
}

fn read_json(resp: ureq::http::Response<ureq::Body>) -> (u16, Value) {
    let status = resp.status().as_u16();
    let v = resp.into_body().read_to_string().ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    (status, v)
}

fn error_of(status: u16, v: &Value) -> String {
    let msg = v
        .pointer("/error/message")
        .or_else(|| v.get("error"))
        .or_else(|| v.get("detail"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if msg.is_empty() { format!("the server answered {status}") } else { format!("{msg} ({status})") }
}

/// `GET /health` → the model name when it is serving.
pub fn health(url: &str) -> Result<String, String> {
    let resp = http(Duration::from_secs(8))
        .get(&format!("{}/health", url.trim_end_matches('/')))
        .call()
        .map_err(|e| format!("Could not reach {url}: {e}"))?;
    let (status, v) = read_json(resp);
    if status == 200 && v.get("ok").and_then(Value::as_bool) != Some(false) {
        Ok(v.get("model").and_then(Value::as_str).unwrap_or(DEFAULT_MODEL).to_string())
    } else if status == 503 {
        Err("The local model is not serving right now (it may be starting up). Try again in a minute.".into())
    } else {
        Err(format!("The local model server is not healthy: {}", error_of(status, &v)))
    }
}

/// `GET /whoami` → `(id, model)` for a valid key.
fn whoami(url: &str, key: &str) -> Result<(String, String), String> {
    let resp = http(Duration::from_secs(10))
        .get(&format!("{}/whoami", url.trim_end_matches('/')))
        .header("x-api-key", key)
        .call()
        .map_err(|e| format!("Could not reach {url}: {e}"))?;
    let (status, v) = read_json(resp);
    if status == 401 || status == 403 {
        return Err("This key was refused by the server — it may have been revoked. Ask for a new invite.".into());
    }
    if status != 200 {
        return Err(error_of(status, &v));
    }
    let s = |k: &str| match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    Ok((s("id"), s("model")))
}

// ---------- status / connect / disconnect (host-scoped commands) ----------

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub connected: bool,
    pub url: String,
    pub label: String,
    /// `abcd…wxyz`, never the key.
    pub key_hint: String,
    pub model: String,
    /// This machine holds the admin key (Invite…, Manage Keys…).
    pub admin: bool,
    /// This machine's name — the label of a key an admin makes for it.
    pub machine: String,
}

/// The computer's name (`gethostname`, without `.local`).
fn machine_name() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: buf is writable and its length is passed.
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) } == 0;
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let name = if ok { String::from_utf8_lossy(&buf[..end]).into_owned() } else { String::new() };
    let name = name.trim_end_matches(".local").trim().to_string();
    if name.is_empty() { "this computer".into() } else { name }
}

fn hint(key: &str) -> String {
    let n = key.chars().count();
    if n <= 10 {
        return "…".into();
    }
    let head: String = key.chars().take(6).collect();
    let tail: String = key.chars().skip(n - 4).collect();
    format!("{head}…{tail}")
}

pub fn status() -> Status {
    let c = config();
    Status {
        connected: c.is_some(),
        url: c.as_ref().map(|c| c.url.clone()).unwrap_or_default(),
        label: c.as_ref().map(|c| c.label.clone()).unwrap_or_default(),
        key_hint: c.as_ref().map(|c| hint(&c.key)).unwrap_or_default(),
        model: c.as_ref().map(|c| c.model().to_string()).unwrap_or_default(),
        admin: admin_key().is_some(),
        machine: machine_name(),
    }
}

/// Paste an invite code: validate it with `/whoami`, then save it.
pub fn connect(code: &str) -> Result<Status, String> {
    let (url, key, label) = decode_invite(code)?;
    let (id, model) = whoami(&url, &key)?;
    save(&Config { url, key, label, id, model })?;
    *HEALTH.lock().unwrap() = None;
    Ok(status())
}

pub fn disconnect() -> Result<Status, String> {
    clear()?;
    *HEALTH.lock().unwrap() = None;
    Ok(status())
}

/// Before ⌘⌥L / `hub_spawn` start one: configured, and the model serving.
/// The error says what to do.
pub fn ready() -> Result<(), String> {
    let c = config().ok_or_else(|| NOT_CONNECTED.to_string())?;
    let r = health(&c.url).map(|_| ());
    *HEALTH.lock().unwrap() = Some((std::time::Instant::now(), r.clone()));
    r
}

/// The last `/health` answer and when: `hub_spawn` runs on the poll loop,
/// which must never wait on the network.
static HEALTH: std::sync::Mutex<Option<(std::time::Instant, Result<(), String>)>> = std::sync::Mutex::new(None);
static HEALTH_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const HEALTH_FRESH: Duration = Duration::from_secs(30);

fn refresh_health_async(url: String) {
    if HEALTH_BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let r = health(&url).map(|_| ());
        *HEALTH.lock().unwrap() = Some((std::time::Instant::now(), r));
        HEALTH_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
    });
}

/// `hub_spawn`'s check, without blocking: not connected, or a server last
/// seen down (within 30 s), refuses; otherwise it starts. Either way a stale
/// answer is refreshed in the background for the next call.
pub fn spawn_check() -> Result<(), String> {
    let c = config().ok_or_else(|| NOT_CONNECTED.to_string())?;
    let last = HEALTH.lock().unwrap().clone();
    match last {
        Some((at, r)) if at.elapsed() < HEALTH_FRESH => r,
        Some((_, r)) => {
            refresh_health_async(c.url);
            r
        }
        None => {
            refresh_health_async(c.url);
            Ok(())
        }
    }
}

/// The error text the frontend recognises to open Connect… instead of a toast.
pub const NOT_CONNECTED: &str = "Local Coder is not connected — open Local Coder ▸ Connect… and paste an invite code.";

// ---------- the spawn env ----------

/// A local coder's env: strip every credential and routing variable, then
/// point Claude Code at the server. Verified end to end by the server's
/// builder on Claude Code 2.1.332 (2026-11-30): the model is reached through
/// the `sonnet` alias (`LOCAL_MODEL_ARG`) mapped by the `DEFAULT_*_MODEL`
/// vars — a raw custom id in `--model`/`ANTHROPIC_MODEL` can trip Claude
/// Code's model validation. Claude Code assumes a 1M window for a model it does
/// not know while the server allows 262K, hence `AUTO_COMPACT_WINDOW`.
pub fn spawn_env() -> Result<(Vec<&'static str>, Vec<(String, String)>), String> {
    let c = config().ok_or_else(|| NOT_CONNECTED.to_string())?;
    let model = c.model().to_string();
    let set = vec![
        ("ANTHROPIC_BASE_URL".to_string(), c.url.trim_end_matches('/').to_string()),
        ("ANTHROPIC_AUTH_TOKEN".to_string(), c.key.clone()),
        ("ANTHROPIC_DEFAULT_OPUS_MODEL".to_string(), model.clone()),
        ("ANTHROPIC_DEFAULT_SONNET_MODEL".to_string(), model.clone()),
        ("ANTHROPIC_DEFAULT_HAIKU_MODEL".to_string(), model.clone()),
        ("CLAUDE_CODE_SUBAGENT_MODEL".to_string(), model),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".to_string(), "1".to_string()),
        ("CLAUDE_CODE_AUTO_COMPACT_WINDOW".to_string(), AUTO_COMPACT_WINDOW.to_string()),
        // The server rejects ToolSearch's `tool_reference` result blocks with
        // "500 Unexpected item type in content" (measured 2026-11-30: a local
        // coder died on its first deferred hub tool). Off, every tool loads
        // upfront and ToolSearch does not exist.
        ("ENABLE_TOOL_SEARCH".to_string(), "false".to_string()),
    ];
    Ok((STRIP_ENV.to_vec(), set))
}

/// [`spawn_env`] applied to a `std::process::Command` (the hidden `claude -p`
/// runs on a local coder's conversation).
pub fn apply_to_command(cmd: &mut std::process::Command) -> Result<(), String> {
    let (strip, set) = spawn_env()?;
    for k in strip {
        cmd.env_remove(k);
    }
    cmd.envs(set);
    Ok(())
}

// ---------- admin ----------

fn admin_key_path() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".config/llm-dreamvps/admin.key")
}

fn admin_key() -> Option<String> {
    let k = std::fs::read_to_string(admin_key_path()).ok()?.trim().to_string();
    (!k.is_empty()).then_some(k)
}

/// Whether this Mac may mint keys (the menu shows Invite… / Manage Keys…).
pub fn is_admin() -> bool {
    admin_key().is_some()
}

fn admin_url() -> String {
    DEFAULT_URL.to_string()
}

fn admin_call(method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    let key = admin_key().ok_or("This Mac has no admin key.")?;
    let url = format!("{}{path}", admin_url());
    let agent = http(Duration::from_secs(15));
    let auth = format!("Bearer {key}");
    let resp = match (method, body) {
        ("POST", Some(b)) => agent
            .post(&url)
            .header("Authorization", &auth)
            .header("content-type", "application/json")
            .send(b.to_string()),
        ("DELETE", _) => agent.delete(&url).header("Authorization", &auth).call(),
        _ => agent.get(&url).header("Authorization", &auth).call(),
    }
    .map_err(|e| format!("Could not reach {}: {e}", admin_url()))?;
    let (status, v) = read_json(resp);
    if !(200..300).contains(&status) {
        return Err(error_of(status, &v));
    }
    Ok(v)
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Invite {
    pub id: String,
    pub label: String,
    pub code: String,
}

/// Invite…: mint a key for `label` and return its invite code.
pub fn invite(label: &str) -> Result<Invite, String> {
    let label = label.trim();
    if label.is_empty() {
        return Err("Type a name for this key (e.g. who it is for).".into());
    }
    let v = admin_call("POST", "/admin/keys", Some(json!({"label": label})))?;
    let key = v.get("key").and_then(Value::as_str).ok_or("The server did not return a key.")?;
    let url = v.get("url").and_then(Value::as_str).unwrap_or(DEFAULT_URL).trim_end_matches('/');
    let id = match v.get("id") {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    Ok(Invite { id, label: label.to_string(), code: encode_invite(url, key, label) })
}

/// Manage Keys…: the server's list, as it sent it (`{keys:[…]}`).
pub fn list_keys() -> Result<Value, String> {
    admin_call("GET", "/admin/keys", None)
}

pub fn revoke(id: &str) -> Result<(), String> {
    let id = id.trim();
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(format!("bad key id {id:?}"));
    }
    admin_call("DELETE", &format!("/admin/keys/{id}"), None).map(|_| ())
}

// ---------- remote hosts ----------

/// A remote host just connected (`remote/client.rs`, `welcome`). On an admin
/// Mac, give it a working Local Coder if it has none — or its key no longer
/// works: mint a key labelled with the host's name and connect the host with
/// it. Quiet on every failure (an old host without the command, the server
/// down): this is a convenience, and Connect… on the host's tab still works.
pub fn provision_host(slot: u32, host_name: String) {
    if !is_admin() {
        return;
    }
    std::thread::spawn(move || {
        let res = (|| -> Result<Option<String>, String> {
            let st = crate::remote::client::request_rpc(slot, "local_coder_get", json!({}))?;
            if st.get("connected").and_then(Value::as_bool) == Some(true) {
                let works = crate::remote::client::request_rpc(slot, "local_coder_verify", json!({}))
                    .ok()
                    .and_then(|v| v.as_bool());
                if works != Some(false) {
                    return Ok(None);
                }
            }
            let label = if host_name.trim().is_empty() { format!("host {slot}") } else { host_name.trim().to_string() };
            let inv = invite(&label)?;
            crate::remote::client::request_rpc(slot, "local_coder_connect", json!({"code": inv.code}))?;
            Ok(Some(label))
        })();
        match res {
            Ok(Some(label)) => eprintln!("[mulpex] local coder: set up remote host {slot} ({label})"),
            Ok(None) => {}
            Err(e) => eprintln!("[mulpex] local coder: remote host {slot} not set up: {e}"),
        }
    });
}

/// `local_coder_verify`: does the saved key still work? `None`-ish answers
/// (server unreachable) are reported as `true`, so a host is only re-keyed
/// when the server positively refused its key.
pub fn verify() -> bool {
    let Some(c) = config() else { return false };
    match whoami(&c.url, &c.key) {
        Ok(_) => true,
        Err(e) => !e.contains("refused"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_round_trips_and_is_exact() {
        let code = encode_invite("https://llm.dreamvps.com", "lc_abc", "Afaf");
        assert!(code.starts_with("mpxlc1."));
        assert!(!code.contains('='), "no padding");
        let body = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&code[7..]).unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v, json!({"u": "https://llm.dreamvps.com", "k": "lc_abc", "l": "Afaf"}));
        assert_eq!(
            decode_invite(&format!("  {}\n{} ", &code[..20], &code[20..])).unwrap(),
            ("https://llm.dreamvps.com".into(), "lc_abc".into(), "Afaf".into())
        );
        assert!(decode_invite("hello").is_err());
        assert!(decode_invite("mpxlc1.!!!").is_err());
        let no_key = format!("mpxlc1.{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"u":"x"}"#));
        assert!(decode_invite(&no_key).is_err());
    }

    /// Against the real server with the admin key: mint, connect, list,
    /// revoke, and the revoked key is refused. Run:
    ///   cargo test -p mulpex --lib -- --ignored --nocapture local_coder_admin_live
    #[test]
    #[ignore]
    fn local_coder_admin_live() {
        assert!(is_admin(), "needs ~/.config/llm-dreamvps/admin.key");
        let home = std::env::temp_dir().join(format!("mulpex-lcadmin-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        std::env::set_var("MULPEX_HOME", &home);
        let inv = invite("mulpex QA temp (auto-revoked)").unwrap();
        assert!(inv.code.starts_with("mpxlc1."));
        let st = connect(&inv.code).unwrap();
        assert!(st.connected && st.label == "mulpex QA temp (auto-revoked)", "{st:?}");
        assert!(verify());
        let keys = list_keys().unwrap();
        let row = keys["keys"].as_array().unwrap().iter().find(|k| k["id"].as_str() == Some(inv.id.as_str())).cloned();
        assert!(row.is_some(), "the new key is not listed: {keys}");
        revoke(&inv.id).unwrap();
        assert!(!verify(), "a revoked key still verifies");
        let err = connect(&inv.code).unwrap_err();
        assert!(err.contains("revoked") || err.contains("refused"), "{err}");
        assert!(invite("  ").is_err());
        assert!(revoke("../x").is_err());
        std::env::remove_var("MULPEX_HOME");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn hint_never_shows_the_key() {
        assert_eq!(hint("lc_0123456789abcdef"), "lc_012…cdef");
        assert_eq!(hint("short"), "…");
    }

    #[test]
    fn spawn_env_strips_every_anthropic_credential() {
        for k in ["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN", "ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN"] {
            assert!(STRIP_ENV.contains(&k), "{k}");
        }
    }
}
