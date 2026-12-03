//! Live Token: switch the Claude account every Mulpex claude uses **without
//! restarting any of them** (Mulpex ▸ Live Token…, docs/live-token.md).
//!
//! A `claude` reads `CLAUDE_CODE_OAUTH_TOKEN` once, at start. So Mulpex runs a
//! small HTTP proxy (in the PTY daemon, `mulpex_ptyd::daemon::live_token`) and
//! every claude it spawns gets `ANTHROPIC_BASE_URL=http://127.0.0.1:<port>/<secret>`.
//! The proxy puts the current token on each request's `Authorization` header,
//! so the next request after a switch already uses the new account.
//!
//! **The token comes from the user's Claude Token Manager** (tokens.dreamvps.com,
//! since 2026-11-30). A machine its installer provisioned has
//! `~/.claude-token-manager/curlcfg` (the machine's secret, as a curl header) and
//! `~/.claude-token-manager/token` (the current token, which shells export). With
//! `curlcfg` present the feature is on — there is no switch — and:
//! - the proxy reads `token`, and Mulpex keeps it fresh itself (`REFRESH`, run by
//!   the daemon every minute and on a 401/429): `GET /machine/token`, written by
//!   rename. It used to run the installer's `refresh.sh`, which, when killed
//!   mid-fetch by the 15 s timeout, left a `token.tmp.<pid>` behind — 12,600 of
//!   them, each a whole token, on one machine. `REFRESH` traps that, and sweeps
//!   strays of its own.
//! - the dialog lists the account's Token Manager accounts (`GET
//!   /machine/accounts`) and switches this machine (`POST /machine/account`).
//!   Token Manager answers only for machines the user allowed to switch
//!   (`maySwitchAccounts`, set in its dashboard): a machine secret can otherwise
//!   fetch only its own token.
//!
//! **One account per machine.** Until 2026-11-30 the dialog also held pasted
//! tokens and per-claude pins; the user dropped them for simplicity. The proxy
//! still understands `/c/<route>` (a claude spawned back then sends it), but
//! nothing is pinned, so every claude gets the machine's token.
//!
//! What was measured (claude 2.1.301, 2026-10-16; docs/verification-log.md):
//! - `ANTHROPIC_UNIX_SOCKET` (the `claude ssh` path) does NOT work for this:
//!   inference over the socket is TLS to `api.anthropic.com`, so a proxy there
//!   can only tunnel, never rewrite a header.
//! - `ANTHROPIC_BASE_URL` does: `/v1/messages` arrives in plain HTTP with
//!   `Authorization: Bearer …` and the oauth beta header, and a token swapped in
//!   the file between two turns is used on the very next turn.
//! - `/api/oauth/*`, bootstrap and telemetry ignore the base URL and always go
//!   straight to `api.anthropic.com` with the env token. That is why the env
//!   token is left as it is (the real, spawn-time one) rather than replaced by a
//!   placeholder: a placeholder 401s those calls.
//! - A base URL that is not first-party turns ToolSearch's optimistic mode off;
//!   `ENABLE_TOOL_SEARCH=true` restores the first-party default.
//! - The base URL's path prefix is kept on every request, which is what lets the
//!   `<secret>` prefix restrict the proxy to the claudes Mulpex spawned.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::claude_bin;

/// Where Token Manager's installer puts its files, under `$HOME`.
const CTM_DIR: &str = ".claude-token-manager";
/// The server when nothing on disk names one.
const DEFAULT_SERVER: &str = "https://tokens.dreamvps.com";

/// The refresh the daemon runs (`/bin/sh -c`, the login env), every minute and
/// on a 401/429. `__SERVER__` is replaced by [`server`]. It never leaves a
/// temp file behind: the trap removes its own on any exit but SIGKILL, and a
/// stray older than a minute (a SIGKILLed run) is swept first.
const REFRESH: &str = r#"D="$HOME/.claude-token-manager"
[ -f "$D/curlcfg" ] || exit 0
find "$D" -maxdepth 1 -name 'token.mulpex.*' -mmin +1 -exec rm -f {} + 2>/dev/null
T="$D/token.mulpex.$$"
trap 'rm -f "$T"' EXIT INT TERM HUP
curl -fsS --max-time 10 -K "$D/curlcfg" -o "$T" '__SERVER__/machine/token' </dev/null 2>/dev/null \
  && grep -q '^sk-ant-' "$T" 2>/dev/null \
  && chmod 600 "$T" \
  && mv -f "$T" "$D/token""#;

fn ctm_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(CTM_DIR)
}

/// This machine has a Token Manager install: the feature is on.
pub fn enabled() -> bool {
    ctm_dir().join("curlcfg").is_file()
}

fn token_file() -> PathBuf {
    ctm_dir().join("token")
}

/// Token Manager's origin: its `server` file, else the URL the installer wrote
/// into `refresh.sh`, else the default.
fn server() -> String {
    let dir = ctm_dir();
    if let Ok(s) = std::fs::read_to_string(dir.join("server")) {
        let s = s.trim().trim_end_matches('/');
        // HTTPS, or plain HTTP on loopback only (a local test instance): the
        // machine secret travels in the header.
        if s.starts_with("https://") || s.starts_with("http://127.0.0.1:") || s.starts_with("http://localhost:") {
            return s.to_string();
        }
    }
    std::fs::read_to_string(dir.join("refresh.sh"))
        .ok()
        .and_then(|t| server_in_script(&t))
        .unwrap_or_else(|| DEFAULT_SERVER.to_string())
}

/// The `https://…` origin in front of `/machine/token` in an installer script.
fn server_in_script(text: &str) -> Option<String> {
    let end = text.find("/machine/token")?;
    let start = text[..end].rfind("https://")?;
    let s = &text[start..end];
    (!s.contains(['\'', '"', ' ', '\n'])).then(|| s.to_string())
}

/// The machine secret, from `curlcfg`'s `header = "Authorization: Bearer …"`.
fn machine_secret() -> Option<String> {
    let text = std::fs::read_to_string(ctm_dir().join("curlcfg")).ok()?;
    secret_in_curlcfg(&text)
}

fn secret_in_curlcfg(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let rest = &l[l.find("Bearer ")? + "Bearer ".len()..];
        let s = rest.trim().trim_end_matches('"').trim();
        (!s.is_empty()).then(|| s.to_string())
    })
}

/// One Token Manager account, as `/machine/accounts` lists it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Account {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default, rename = "expiresAt")]
    pub expires_at: Option<u64>,
    #[serde(default)]
    pub status: Option<String>,
}

/// The account in use's limits, from the replies the proxy saw.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Usage {
    /// 0–1 fractions, and when each window resets (unix seconds).
    pub five_hour: Option<f64>,
    pub seven_day: Option<f64>,
    pub five_hour_reset: Option<u64>,
    pub seven_day_reset: Option<u64>,
}

/// What the dialog shows.
#[derive(Debug, Clone, Serialize)]
pub struct Status {
    /// `not-installed` (no Token Manager on this machine), `not-allowed` (it is
    /// not allowed to switch accounts), `suspended`, `error`, or `ready`.
    pub state: String,
    /// The reason, for `error` (and a hint for the others).
    pub message: Option<String>,
    pub server: String,
    pub accounts: Vec<Account>,
    /// The account this machine is on.
    pub current: Option<String>,
    pub usage: Option<Usage>,
    /// The proxy is listening.
    pub running: bool,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(8)))
        .build()
        .into()
}

/// Why Token Manager refused, as the dialog's state.
fn refusal(code: u16, body: &str) -> (String, String) {
    let tag = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_string))
        .unwrap_or_default();
    match (code, tag.as_str()) {
        (403, "not-allowed") => (
            "not-allowed".into(),
            "This machine isn't allowed to switch accounts. Turn it on for this machine in Token Manager.".into(),
        ),
        (403, "suspended") => ("suspended".into(), "This machine is suspended in Token Manager.".into()),
        (401, _) => ("error".into(), "Token Manager doesn't recognise this machine (401). Re-install it from the dashboard.".into()),
        (404, "unknown-account") => ("error".into(), "That account is gone or no longer works — pick another.".into()),
        (404, _) => ("error".into(), "Token Manager has no such endpoint (404) — it may not be updated yet.".into()),
        (400, "no-claude-binding") => (
            "error".into(),
            "This machine has no Claude account in Token Manager (Codex only). Re-install it with Claude.".into(),
        ),
        (400, "codex-account") => ("error".into(), "That is a Codex login, not a Claude account.".into()),
        _ => ("error".into(), format!("Token Manager answered {code}: {}", body.trim().chars().take(160).collect::<String>())),
    }
}

fn not_ready(state: &str, message: String) -> Status {
    Status {
        state: state.into(),
        message: Some(message),
        server: server(),
        accounts: Vec::new(),
        current: None,
        usage: None,
        running: PROXY.lock().unwrap().is_some(),
    }
}

/// The dialog's state: the accounts, and the one in use with its limits.
pub fn status() -> Status {
    if !enabled() {
        return not_ready(
            "not-installed",
            "This machine isn't connected to Token Manager. Provision it at tokens.dreamvps.com → Provision a machine.".into(),
        );
    }
    let Some(secret) = machine_secret() else {
        return not_ready("error", "~/.claude-token-manager/curlcfg has no machine secret.".into());
    };
    let url = format!("{}/machine/accounts", server());
    let resp = agent().get(&url).header("Authorization", &format!("Bearer {secret}")).call();
    let mut resp = match resp {
        Ok(r) => r,
        Err(e) => return not_ready("error", format!("Could not reach Token Manager: {e}")),
    };
    let code = resp.status().as_u16();
    let body = resp.body_mut().read_to_string().unwrap_or_default();
    if code != 200 {
        let (state, msg) = refusal(code, &body);
        return not_ready(&state, msg);
    }
    let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let accounts: Vec<Account> = serde_json::from_value(v["accounts"].clone()).unwrap_or_default();
    Status {
        state: "ready".into(),
        message: None,
        server: server(),
        accounts,
        current: v["current"].as_str().map(str::to_string),
        usage: usage(),
        running: PROXY.lock().unwrap().is_some(),
    }
}

/// Move this machine to account `id`, then fetch its token at once, so the
/// very next request of every claude uses it.
pub fn switch(id: &str) -> Result<Status, String> {
    let secret = machine_secret().ok_or("This machine isn't connected to Token Manager")?;
    let url = format!("{}/machine/account", server());
    let mut resp = agent()
        .post(&url)
        .header("Authorization", &format!("Bearer {secret}"))
        .header("content-type", "application/json")
        .send(json!({ "id": id }).to_string())
        .map_err(|e| format!("Could not reach Token Manager: {e}"))?;
    let code = resp.status().as_u16();
    let body = resp.body_mut().read_to_string().unwrap_or_default();
    if code != 200 {
        return Err(refusal(code, &body).1);
    }
    refresh_now()?;
    Ok(status())
}

/// Run [`REFRESH`] here and now, and check it produced a token.
fn refresh_now() -> Result<(), String> {
    let mut env = claude_bin::forwarded_env();
    env.retain(|(k, _)| k != "PATH");
    let out = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(refresh_command())
        .env_clear()
        .envs(env)
        .env("PATH", claude_bin::merged_path())
        .env("HOME", std::env::var_os("HOME").unwrap_or_default())
        .output()
        .map_err(|e| format!("refresh: {e}"))?;
    let after = std::fs::read_to_string(token_file()).ok();
    if after.as_deref().is_none_or(|t| !t.starts_with("sk-ant-")) {
        return Err(format!(
            "Switched, but fetching the new token failed{}",
            if out.status.success() { "" } else { " (curl)" }
        ));
    }
    Ok(())
}

fn refresh_command() -> String {
    REFRESH.replace("__SERVER__", &server())
}

/// The machine token's limits, if the proxy has seen a reply with them FOR
/// THE TOKEN IN THE FILE NOW (right after a switch it hasn't, until the first
/// request).
fn usage() -> Option<Usage> {
    let token = mulpex_ptyd::daemon::live_token::read_token_file(&token_file()).ok()?;
    let stats = daemon_stats();
    let d = &stats["tokens"]["default"];
    if d["fp"].as_str()? != mulpex_ptyd::daemon::live_token::fingerprint(&token) {
        return None;
    }
    let l = &d["limits"];
    let f = |k: &str| l[k].as_str().and_then(|v| v.parse::<f64>().ok());
    let n = |k: &str| l[k].as_str().and_then(|v| v.parse::<u64>().ok());
    let u = Usage {
        five_hour: f("5h-utilization"),
        seven_day: f("7d-utilization"),
        five_hour_reset: n("5h-reset"),
        seven_day_reset: n("7d-reset"),
    };
    (u.five_hour.is_some() || u.seven_day.is_some()).then_some(u)
}

/// Where the daemon's proxy listens, once it has started.
static PROXY: Mutex<Option<(u16, String)>> = Mutex::new(None);

/// The API the claude would have used without us: the user's own
/// `ANTHROPIC_BASE_URL` if their environment sets one, else the real API.
fn upstream_base() -> String {
    claude_bin::forwarded_env()
        .into_iter()
        .find(|(k, _)| k == "ANTHROPIC_BASE_URL")
        .map(|(_, v)| v.trim_end_matches('/').to_string())
        // A Live Token proxy URL leaking in (an app started from inside a
        // claude) is the proxy, not the API behind it.
        .filter(|v| !v.is_empty() && !crate::instance::is_live_token_url(v))
        .unwrap_or_else(|| "https://api.anthropic.com".to_string())
}

/// Hand the daemon the effective config, and learn where its proxy listens.
/// Called at startup (before any project restores, so restored claudes are
/// spawned pointing at it). No pasted tokens, no pins: one account per machine.
pub fn push() -> Result<(), String> {
    let on = enabled();
    let mut refresh_env = claude_bin::forwarded_env();
    refresh_env.retain(|(k, _)| k != "PATH");
    refresh_env.push(("PATH".to_string(), claude_bin::merged_path().to_string()));
    let config = json!({
        "token_file": if on { token_file().display().to_string() } else { String::new() },
        "refresh_command": if on { refresh_command() } else { String::new() },
        "upstream": upstream_base(),
        "refresh_env": refresh_env,
        "tokens": [],
        "assign": {},
    });
    let r: Value = crate::ptyd::configure_live_token(config)?;
    if let (Some(port), Some(secret)) = (r["port"].as_u64(), r["secret"].as_str()) {
        *PROXY.lock().unwrap() = Some((port as u16, secret.to_string()));
    }
    Ok(())
}

/// What the daemon's proxy has seen, or an empty object from a daemon that
/// predates it.
fn daemon_stats() -> Value {
    crate::ptyd::live_token_stats().unwrap_or_else(|_| json!({}))
}

/// The env a spawned claude gets on top of its usual one, or `None` when this
/// machine has no Token Manager (then nothing about the spawn changes).
///
/// It also carries `CLAUDE_CODE_OAUTH_TOKEN` read from the token file right
/// now, when that file holds a token. The login env it would otherwise come
/// from is re-probed only every 10 minutes (`claude_bin::ENV_REFRESH_INTERVAL`),
/// and a probe taken while Token Manager's installer was rewriting `.bashrc`
/// cached an env with no token at all: every claude opened for the next ten
/// minutes said "Not logged in · Please run /login" (afaf-dev-mulpex,
/// 2026-12-03). The proxy fixes inference, but bootstrap and `/api/oauth/*` use
/// the env token directly. A bad file falls back to the login env's copy.
pub fn spawn_env() -> Option<Vec<(String, String)>> {
    if !enabled() {
        return None;
    }
    let mut env = Vec::new();
    if let Some(token) = std::fs::read_to_string(token_file()).ok().as_deref().and_then(usable_token) {
        env.push(("CLAUDE_CODE_OAUTH_TOKEN".to_string(), token));
    }
    if let Some((port, secret)) = PROXY.lock().unwrap().clone() {
        env.push(("ANTHROPIC_BASE_URL".to_string(), format!("http://127.0.0.1:{port}/{secret}")));
        // Keep ToolSearch as it is against the real API, unless the user chose.
        if !claude_bin::forwarded_env().iter().any(|(k, _)| k == "ENABLE_TOOL_SEARCH") {
            env.push(("ENABLE_TOOL_SEARCH".to_string(), "true".to_string()));
        }
    }
    (!env.is_empty()).then_some(env)
}

/// The token file's content when it is a token: one `sk-ant-…` line, nothing
/// else. Anything else (empty, mid-write, an error page) is not used.
fn usable_token(text: &str) -> Option<String> {
    let t = text.trim();
    (t.starts_with("sk-ant-") && !t.contains(char::is_whitespace)).then(|| t.to_string())
}

/// Push the config to the daemon. Called from `setup()` before any project
/// restores.
pub fn init() {
    if let Err(e) = push() {
        eprintln!("[mulpex] live token: {e}");
    }
}

/// The daemon was replaced (`Workspace::recover_lost_daemon`): its proxy went
/// with it. Forget the dead one's port first, so a push that fails leaves claudes
/// spawned without the proxy (the plain env token) rather than pointed at a port
/// nothing listens on — which is what every request got before: ECONNREFUSED.
pub fn reconnect() {
    *PROXY.lock().unwrap() = None;
    init();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_comes_from_the_installer_script() {
        let script = "if curl -fsS --max-time 10 -K \"$D/curlcfg\" \\\n -o \"$TMP\" 'https://tokens.example.com/machine/token' </dev/null";
        assert_eq!(server_in_script(script).as_deref(), Some("https://tokens.example.com"));
        assert_eq!(server_in_script("no url here"), None);
        assert_eq!(server_in_script("'https://a b/machine/token'"), None);
    }

    #[test]
    fn the_secret_comes_from_curlcfg_and_is_never_guessed() {
        assert_eq!(secret_in_curlcfg("header = \"Authorization: Bearer abc123\"\n").as_deref(), Some("abc123"));
        assert_eq!(secret_in_curlcfg("header = \"X: y\"\n"), None);
        assert_eq!(secret_in_curlcfg("header = \"Authorization: Bearer \"\n"), None);
    }

    #[test]
    fn the_refresh_names_the_server_and_cleans_up_after_itself() {
        let c = REFRESH.replace("__SERVER__", "https://t.example");
        assert!(c.contains("'https://t.example/machine/token'"));
        assert!(c.contains("trap 'rm -f \"$T\"' EXIT"));
        assert!(c.contains("-name 'token.mulpex.*' -mmin +1"));
        assert!(c.contains("mv -f \"$T\" \"$D/token\""));
    }

    #[test]
    fn only_a_real_token_overrides_the_login_env() {
        assert_eq!(usable_token("sk-ant-oat01-abc\n").as_deref(), Some("sk-ant-oat01-abc"));
        assert_eq!(usable_token(""), None);
        assert_eq!(usable_token("  \n"), None);
        assert_eq!(usable_token("<html>502</html>"), None);
        assert_eq!(usable_token("sk-ant-a\nsk-ant-b"), None);
    }

    #[test]
    fn refusals_read_as_states() {
        assert_eq!(refusal(403, r#"{"error":"not-allowed"}"#).0, "not-allowed");
        assert_eq!(refusal(403, r#"{"error":"suspended"}"#).0, "suspended");
        assert_eq!(refusal(401, "unauthorized\n").0, "error");
        assert!(refusal(404, r#"{"error":"unknown-account"}"#).1.contains("gone"));
        assert!(refusal(404, "Not Found").1.contains("endpoint"));
        assert!(refusal(400, r#"{"error":"no-claude-binding"}"#).1.contains("Codex only"));
        assert_eq!(refusal(500, "boom").0, "error");
    }
}
