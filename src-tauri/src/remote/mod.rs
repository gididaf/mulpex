//! Remote Control (⌘⇧O): drive this Mulpex from a phone.
//!
//! The Mac connects OUT to a relay (`crates/mulpex-relay`) — it sits behind NAT,
//! so nothing can connect in — and the phone's web app connects to the same
//! relay. This side owns the connection: a plain thread with a blocking
//! websocket, like the rest of the backend, which polls a short read timeout so
//! it can also push whatever the hub loop published since the last pass.
//!
//! **Nothing readable crosses the relay.** A phone pairs once by scanning the
//! QR code, then every connection runs a handshake and every frame after it is
//! sealed (`crypto.rs`). The relay sees who talks to whom and how much, never
//! what. The only frames in the clear are the pairing and handshake messages,
//! which carry public keys and a proof, and refusals.
//!
//! What the phone sees is a *view*: every open project with its sidebar rows and
//! their status, built by `hub.rs` on each tick (`publish`) and sent only when it
//! changes. A phone that finishes its handshake and says `hello` gets the
//! current view at once.
//!
//! On/off survives a restart (`Config::enabled`): turned on and quit, Mulpex
//! comes back on — the user asked for that, because the point is being away
//! from the Mac. It is still a door into a machine whose claudes run with
//! `--dangerously-skip-permissions`, which is why the top bar shows it whenever
//! it is open.

pub(crate) mod chat;
pub(crate) mod chat_codex;
pub mod client;
mod crypto;
mod desktop;
mod dialog;
mod files;
mod push;
mod rpc;

use std::collections::HashMap;
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use mulpex_core::agent::Agent;

use crate::snapshot::{HubSnapshot, ProjectHandle, SessionInfo};
use crypto::{b64, Channel, Key32};

/// The hosted relay. A different one (a local `mulpex-relay` while
/// developing it) is set in the dialog.
const DEFAULT_RELAY: &str = "https://mulpex.dreamvps.com";
/// How long one read waits before the loop goes round to send.
const READ_TICK: Duration = Duration::from_millis(100);
/// The same, while a remote desktop is connected (`desktop.rs`): its
/// keystrokes and their echoes must not wait out a phone's tick.
const DESK_TICK: Duration = Duration::from_millis(4);
/// Keeps an idle connection from being dropped by anything in between.
const PING_EVERY: Duration = Duration::from_secs(20);
use client::{SILENT, SILENT_WHY};
/// How long a pairing QR code stays good. One use, then a fresh one.
const PAIR_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Serialize, Deserialize)]
struct Config {
    /// Names this Mac's room on the relay. Phones join it by id.
    host_id: String,
    /// Where the relay lives, as the phone opens it: `http(s)://host[:port]`.
    relay_url: String,
    /// This Mac's long-lived X25519 key (base64url). Its public half is in the QR.
    #[serde(default)]
    host_secret: String,
    /// Proves to the relay that this Mac owns `host_id` (base64url). The relay
    /// keeps only a hash of it, and refuses anyone else claiming the room.
    #[serde(default)]
    relay_token: String,
    /// The Mac's P-256 key for signing Web Push (VAPID, `push.rs`), base64url.
    #[serde(default)]
    vapid_secret: String,
    /// Remote control was on when last left; turned back on at launch.
    #[serde(default)]
    enabled: bool,
}

/// A paired phone. Only its public key is kept.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// base64url X25519 public key.
    pub public: String,
    /// Unix seconds.
    pub added: u64,
    /// Where to send this phone notifications, once it allowed them.
    #[serde(default)]
    pub push: Option<push::Subscription>,
    /// `phone`, or `desktop` for another Mulpex that paired to drive this one
    /// (`desktop.rs`). Older files have no field: they are phones.
    #[serde(default = "phone_kind")]
    pub kind: String,
    /// The VAPID key this phone's push subscription was made with (P-256
    /// scalar, base64url). The phone makes it and gives it to every host it
    /// pairs, since a browser subscription takes exactly one key. `None`: an
    /// older phone subscribed with this host's own key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vapid: Option<String>,
}

fn phone_kind() -> String {
    "phone".into()
}

#[derive(Clone, Copy, PartialEq)]
enum Conn {
    Off,
    Connecting,
    Connected,
    Error,
}

impl Conn {
    fn word(self) -> &'static str {
        match self {
            Conn::Off => "off",
            Conn::Connecting => "connecting",
            Conn::Connected => "connected",
            Conn::Error => "error",
        }
    }
}

#[derive(Clone, Serialize)]
pub struct DeviceStatus {
    pub id: String,
    pub name: String,
    pub added: u64,
    /// Has a live, handshaken session right now.
    pub online: bool,
    /// Gets notifications.
    pub push: bool,
    /// `phone` or `desktop`.
    pub kind: String,
}

/// What the Remote Control dialog shows (`remote-changed` carries it too).
#[derive(Clone, Serialize)]
pub struct RemoteStatus {
    pub enabled: bool,
    pub relay_url: String,
    /// What the dialog's Reset button puts back.
    pub default_relay_url: String,
    /// `off` / `connecting` / `connected` / `error`.
    pub state: String,
    /// The last connection failure, while `state` is `error`.
    pub error: Option<String>,
    /// Phones connected (handshaken) right now.
    pub clients: usize,
    /// What a NEW phone opens to pair; the QR code encodes exactly this. Empty
    /// while remote control is off.
    pub pair_url: String,
    pub qr_svg: String,
    pub devices: Vec<DeviceStatus>,
}

struct Pairing {
    secret: Key32,
    expires: Instant,
}

struct Inner {
    cfg: Config,
    devices: Vec<Device>,
    enabled: bool,
    /// Bumped on every on/off or URL change. A connection thread whose `epoch`
    /// is stale stops at its next pass, so at most one ever talks to the relay.
    epoch: u64,
    conn: Conn,
    error: Option<String>,
    /// Device ids with a live session, as the connection thread last reported.
    online: Vec<String>,
    pairing: Option<Pairing>,
    /// The last view `publish`ed, as the JSON sent, and a counter the connection
    /// compares against what it last sent.
    view: Option<String>,
    view_seq: u64,
    /// Typing requests handed to the desktop frontend, by request id, so its
    /// answer can find the phone that asked: (epoch, cid).
    pending: HashMap<String, (u64, u64)>,
    /// Sealed replies waiting for the connection thread: (epoch, cid, json).
    outbox: Vec<(u64, u64, String)>,
    app: Option<AppHandle>,
    /// Each claude's status in the last view ("handle:id" → word), to notice
    /// a change worth a notification. `None` until the first view after turning
    /// on, so whatever was already waiting then doesn't buzz the phone.
    last_status: Option<HashMap<String, String>>,
    /// What the phones' one summary notification last said (`summary_for`).
    summary: Summary,
    /// (device, handle, id): that phone has that claude's chat open with the
    /// app in front — no notification for it, they're looking at it.
    viewing: std::collections::HashSet<(String, u64, usize)>,
    /// `caffeinate`, holding off idle sleep while remote control is on.
    awake: Option<std::process::Child>,
}

static REMOTE: OnceLock<Mutex<Inner>> = OnceLock::new();

fn inner() -> &'static Mutex<Inner> {
    REMOTE.get_or_init(|| {
        Mutex::new(Inner {
            cfg: load_config(),
            devices: load_devices(),
            enabled: false,
            epoch: 0,
            conn: Conn::Off,
            error: None,
            online: Vec::new(),
            pairing: None,
            view: None,
            view_seq: 0,
            pending: HashMap::new(),
            outbox: Vec::new(),
            last_status: None,
            summary: Summary::default(),
            viewing: Default::default(),
            awake: None,
            app: None,
        })
    })
}

fn remote_dir() -> PathBuf {
    mulpex_core::mulpex_home().join("remote")
}

fn write_json(name: &str, value: &impl Serialize) {
    let dir = remote_dir();
    let _ = crate::secrets::private_dir(&dir);
    if let Ok(body) = serde_json::to_string_pretty(value) {
        let _ = crate::secrets::write_private(&dir.join(name), &body);
    }
}

/// Read the config, creating what's missing (a host id, keys, the hosted
/// relay) the first time.
fn load_config() -> Config {
    let read = std::fs::read_to_string(remote_dir().join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Config>(&s).ok());
    let mut cfg = read.clone().unwrap_or_else(|| Config {
        host_id: mulpex_core::persist::new_uuid(),
        relay_url: DEFAULT_RELAY.into(),
        host_secret: String::new(),
        relay_token: String::new(),
        vapid_secret: String::new(),
        enabled: false,
    });
    let (vapid, fresh) = push::vapid_key(&cfg.vapid_secret);
    if fresh {
        cfg.vapid_secret = push::vapid_secret_b64(&vapid);
    }
    if crypto::unb64_32(&cfg.host_secret).is_none() {
        cfg.host_secret = b64(&crypto::random32());
    }
    if cfg.relay_token.is_empty() {
        cfg.relay_token = b64(&crypto::random32());
    }
    if read.map(|r| {
        r.host_secret != cfg.host_secret || r.relay_token != cfg.relay_token || r.vapid_secret != cfg.vapid_secret
    }) != Some(false)
    {
        write_json("config.json", &cfg);
    }
    cfg
}

fn load_devices() -> Vec<Device> {
    std::fs::read_to_string(remote_dir().join("devices.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn host_secret(cfg: &Config) -> Key32 {
    crypto::unb64_32(&cfg.host_secret).expect("load_config guarantees a valid key")
}

/// The pairing link. Everything a phone needs rides in the **fragment** (after
/// `#`), which a browser never sends to a server: the relay serves the page
/// without ever seeing the one-time secret or which Mac it belongs to.
fn pair_url(cfg: &Config, secret: &Key32) -> String {
    format!(
        "{}/#p={}.{}.{}",
        cfg.relay_url,
        cfg.host_id,
        b64(&crypto::public_of(&host_secret(cfg))),
        b64(secret)
    )
}

fn ws_url(cfg: &Config) -> String {
    let base = if let Some(rest) = cfg.relay_url.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = cfg.relay_url.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        cfg.relay_url.clone()
    };
    format!("{base}/ws/host?id={}&token={}", cfg.host_id, cfg.relay_token)
}

fn qr_svg(text: &str) -> String {
    use qrcode::render::svg;
    qrcode::QrCode::new(text.as_bytes())
        .map(|c| {
            c.render::<svg::Color>()
                .min_dimensions(220, 220)
                .dark_color(svg::Color("#000000"))
                .light_color(svg::Color("#ffffff"))
                .build()
        })
        .unwrap_or_default()
}

/// A fresh pairing whenever there is none or it has expired, while on.
fn ensure_pairing(g: &mut Inner) {
    if !g.enabled {
        g.pairing = None;
        return;
    }
    if g.pairing.as_ref().map_or(true, |p| p.expires <= Instant::now()) {
        g.pairing = Some(Pairing { secret: crypto::random32(), expires: Instant::now() + PAIR_TTL });
    }
}

fn status_of(g: &mut Inner) -> RemoteStatus {
    ensure_pairing(g);
    let url = g.pairing.as_ref().map(|p| pair_url(&g.cfg, &p.secret)).unwrap_or_default();
    RemoteStatus {
        enabled: g.enabled,
        relay_url: g.cfg.relay_url.clone(),
        default_relay_url: DEFAULT_RELAY.into(),
        state: g.conn.word().into(),
        error: g.error.clone(),
        clients: g.online.len(),
        qr_svg: if url.is_empty() { String::new() } else { qr_svg(&url) },
        pair_url: url,
        devices: g
            .devices
            .iter()
            .map(|d| DeviceStatus {
                id: d.id.clone(),
                name: d.name.clone(),
                added: d.added,
                online: g.online.contains(&d.id),
                push: d.push.is_some(),
                kind: d.kind.clone(),
            })
            .collect(),
    }
}

/// Tell the frontend. Built under the lock, emitted outside it.
fn emit_changed() {
    let (app, st) = {
        let mut g = inner().lock().unwrap();
        (g.app.clone(), status_of(&mut g))
    };
    if let Some(app) = app {
        let _ = app.emit("remote-changed", st);
    }
}

pub fn init(app: AppHandle) {
    desktop::init_events(&app);
    let was_on = {
        let mut g = inner().lock().unwrap();
        g.app = Some(app);
        g.cfg.enabled
    };
    if was_on {
        set_enabled(true);
    }
}

/// Cheap enough for every hub tick: building a view is skipped while off.
pub fn is_enabled() -> bool {
    inner().lock().unwrap().enabled
}

/// The hub loop's latest picture of the workspace. Sent to the phones only when
/// it differs from the last one.
pub fn publish(view: Value) {
    let mut g = inner().lock().unwrap();
    if !g.enabled {
        return;
    }
    let s = view.to_string();
    if g.view.as_deref() != Some(s.as_str()) {
        g.view = Some(s);
        g.view_seq += 1;
    }
    let prev = g.last_status.take();
    let (statuses, note) = summary_for(&view, prev.as_ref(), &mut g.summary);
    g.last_status = Some(statuses);
    if let Some(note) = note {
        notify(&g, note);
    }
}

/// A phone opened the app: everything "done" has now been seen.
fn seen_done() {
    inner().lock().unwrap().summary.unseen.clear();
}

/// The one notification the phones keep: a summary of the claudes that need
/// you, and of those that finished since you last opened the app.
#[derive(Default)]
struct Summary {
    /// "handle:id" of claudes that went working → done and haven't been seen
    /// yet, newest first. Cleared when a phone opens the app (`seen_done`); a
    /// claude leaves it as soon as it's no longer done (you typed to it).
    unseen: Vec<String>,
    /// (needs, unseen) as last sent, so only a change sends again.
    last: (Vec<String>, Vec<String>),
}

/// How many claude lines the summary lists before "+N more".
const SUMMARY_LINES: usize = 6;

/// Every claude's status in `view`, and the summary notification to send, if
/// it changed. Counted: claudes the user started (no `parent`: a hub-spawned
/// worker reports to its spawner, not to the phone), never a muted one.
/// - **needs you** — every such claude on `needs` right now;
/// - **done** — those that went from working to finished and weren't seen yet.
/// It re-pops the banner (`alert`) only when one is new on either list; a
/// smaller number is a quiet edit (the phone shows every one silently). Nothing is sent when both reach zero — every push must
/// show a notification, or Android may show its own; the app clears the bar
/// when opened. Nothing at all on the first view (`prev` is `None`).
fn summary_for(
    view: &Value,
    prev: Option<&HashMap<String, String>>,
    sum: &mut Summary,
) -> (HashMap<String, String>, Option<Value>) {
    let mut now = HashMap::new();
    // key → (project, id, what), for the claudes that count.
    let mut counted: HashMap<String, (String, u64, String)> = HashMap::new();
    let mut needs = Vec::new();
    let mut alert = false;
    for p in view["projects"].as_array().into_iter().flatten() {
        for s in p["sessions"].as_array().into_iter().flatten() {
            let Some(status) = s["status"].as_str() else { continue };
            // An open async question needs you as much as an open dialog,
            // whatever the claude is doing meanwhile.
            let asks = s["questions"].as_array().is_some_and(|q| !q.is_empty());
            let status = if asks { "needs" } else { status };
            let key = format!("{}:{}", p["handle"], s["id"]);
            let before = prev.and_then(|m| m.get(&key)).map(String::as_str);
            now.insert(key.clone(), status.to_string());
            if s["muted"] == true || !s["parent"].is_null() {
                continue;
            }
            let what = s["name"].as_str().or(s["task"].as_str()).unwrap_or("").chars().take(80).collect();
            counted.insert(key.clone(), (p["name"].as_str().unwrap_or("").to_string(), s["id"].as_u64().unwrap_or(0), what));
            if prev.is_none() {
                continue;
            }
            if status == "needs" {
                alert |= before.is_some_and(|b| b != "needs");
                needs.push(key.clone());
            }
            if before == Some("working") && status == "waiting" && !sum.unseen.contains(&key) {
                sum.unseen.insert(0, key.clone());
                alert = true;
            }
        }
    }
    if prev.is_none() {
        sum.unseen.clear();
        return (now, None);
    }
    sum.unseen.retain(|k| counted.contains_key(k) && now.get(k).map(String::as_str) == Some("waiting"));
    let sig = (needs.clone(), sum.unseen.clone());
    if sig == sum.last {
        return (now, None);
    }
    sum.last = sig;
    if needs.is_empty() && sum.unseen.is_empty() {
        return (now, None);
    }
    let line = |mark: &str, k: &String| {
        let (project, id, what) = &counted[k];
        let what = if what.is_empty() { String::new() } else { format!(" · {what}") };
        format!("{mark} {project} · claude#{id}{what}")
    };
    let mut lines: Vec<String> =
        needs.iter().map(|k| line("●", k)).chain(sum.unseen.iter().map(|k| line("✓", k))).collect();
    if lines.len() > SUMMARY_LINES {
        let more = lines.len() - (SUMMARY_LINES - 1);
        lines.truncate(SUMMARY_LINES - 1);
        lines.push(format!("+{more} more"));
    }
    let mut title = Vec::new();
    if !needs.is_empty() {
        title.push(format!("{} need{} you", needs.len(), if needs.len() == 1 { "s" } else { "" }));
    }
    if !sum.unseen.is_empty() {
        title.push(format!("{} done", sum.unseen.len()));
    }
    let note = json!({
        "summary": true,
        // Which computer: a phone paired with several keeps one summary each.
        "host": view["host"],
        "title": title.join(" · "),
        "body": lines.join("\n"),
        "alert": alert,
    });
    (now, Some(note))
}

/// Push the summary to every phone that allowed notifications, off the calling
/// thread. Not to a phone with a chat open in front — it's looking (the service
/// worker also skips any push while the app is in front). A subscription the
/// push service says is gone is forgotten.
fn notify(g: &Inner, mut note: Value) {
    // The relay room, which is how the phone tells its hosts apart (the tag
    // of the notification, and which host a tap opens).
    note["host_id"] = json!(g.cfg.host_id);
    let (host_key, _) = push::vapid_key(&g.cfg.vapid_secret);
    // Each phone's pushes are signed with the key it gave us (one key per
    // phone, shared with every host it pairs — a browser subscription takes
    // exactly one), or ours for a phone from before that.
    let targets: Vec<(String, push::Subscription, p256::SecretKey)> = g
        .devices
        .iter()
        .filter(|d| !g.viewing.iter().any(|(dev, _, _)| dev == &d.id))
        .filter_map(|d| {
            let key = d.vapid.as_deref().and_then(push::vapid_key_from).unwrap_or_else(|| host_key.clone());
            d.push.clone().map(|p| (d.id.clone(), p, key))
        })
        .collect();
    if targets.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for (device, sub, key) in &targets {
            let sent = push::send(key, sub, note.to_string().as_bytes());
            if let push::Sent::Failed(why) = &sent {
                eprintln!("mulpex: push to a phone failed: {why}");
            }
            if sent == push::Sent::Gone {
                let mut g = inner().lock().unwrap();
                if let Some(d) = g.devices.iter_mut().find(|d| &d.id == device) {
                    d.push = None;
                }
                write_json("devices.json", &g.devices);
            }
        }
    });
}

/// One project as the phone draws it: its tab, and its sidebar rows.
pub fn project_view(
    handle: ProjectHandle,
    name: &str,
    state_dir: &std::path::Path,
    sessions: &[SessionInfo],
    snap: &HubSnapshot,
    board_rev: u64,
    docs_rev: u64,
) -> Value {
    // Open async questions (AskUserQuestion with `metadata.source: "async"`),
    // oldest first — the phone draws them on the row, in the chat and on top
    // of the Board, and counts them as "needs you" (docs/hub.md).
    let mut cards = mulpex_core::questions::list(state_dir);
    cards.sort_by(|a, b| (a.ts, &a.qid).cmp(&(b.ts, &b.qid)));
    let rows: Vec<Value> = sessions
        .iter()
        .map(|s| {
            let questions: Vec<Value> = cards
                .iter()
                .filter(|c| c.instance == s.id)
                .map(|c| json!({ "qid": c.qid, "rev": c.rev, "questions": c.questions }))
                .collect();
            let st = snap.statuses.iter().find(|e| e.id == s.id);
            let claude = s.kind.is_agent();
            // The open question or plan, while the claude is waiting on it. A
            // codex has no dialog: its `needs` is a question asked in text.
            let needs = matches!(s.kind, crate::snapshot::SessionKind::Claude | crate::snapshot::SessionKind::Local)
                && st.is_some_and(|e| e.status == crate::snapshot::Status::Needs);
            let dialog = if needs { dialog::read(state_dir, s.id) } else { None };
            json!({
                "dialog": dialog,
                "id": s.id,
                // Every agent row stays "claude" on the wire: an old cached
                // PWA opens anything else as a terminal. `agent` says which.
                "kind": if claude { "claude" } else { "shell" },
                "agent": s.kind.agent().map(|a| a.word()),
                "name": s.name,
                "task": snap.tasks.iter().find(|t| t.id == s.id).map(|t| t.task.clone()),
                // A terminal has no status, and a failed claude is absent from
                // `statuses` on purpose — never default either of them to one.
                "status": if claude && s.failed.is_none() {
                    st.map(|e| e.status.word())
                } else {
                    None
                },
                "ctx_pct": st.and_then(|e| e.ctx_pct),
                "compact": st.and_then(|e| e.compact_phase.clone()),
                "muted": s.muted,
                "parent": s.parent,
                "exited": s.exited,
                "failed": s.failed,
                // Typing into it draws no reaction (`typing.rs`): a warning + Restart.
                "stuck": s.stuck,
                // The Board: this claude's badge.
                "board_open": s.board_open,
                "board_unread": s.board_unread,
                "board_urgent": s.board_urgent,
                "questions": questions,
                // A saved job (docs/roles.md). `held: false`: nobody is on it,
                // so the phone offers Start instead of a chat.
                "role": s.role.as_ref().map(|r| json!({
                    "slug": r.slug, "desc": r.desc, "held": r.held, "mail": r.mail,
                    "missing": r.missing, "known_here": r.known_here,
                })),
            })
        })
        .collect();
    json!({ "handle": handle, "name": name, "sessions": rows, "board_rev": board_rev, "docs_rev": docs_rev })
}

pub fn workspace_view(active: Option<ProjectHandle>, projects: Vec<Value>) -> Value {
    // `files`: this host takes `file-put`, so the phone offers attaching.
    // `host`: what the phone calls this computer ("gidi-dev-mulpex is
    // offline"), which is not always a Mac.
    // `push_vapid`: this host signs a phone's pushes with the key the phone
    // gave it, so one phone can get notifications from several hosts.
    // `questions`: rows carry open async questions and `question-*` answers.
    json!({
        "t": "state",
        "active": active,
        "projects": projects,
        "files": true,
        "host": desktop::hostname(),
        "push_vapid": true,
        "questions": true,
    })
}

fn start_thread(g: &mut Inner) {
    g.epoch += 1;
    g.conn = Conn::Connecting;
    g.online.clear();
    g.error = None;
    let epoch = g.epoch;
    std::thread::spawn(move || run(epoch));
}

/// Hold off idle sleep while remote control is on: a sleeping Mac answers no
/// phone. `-i` only — the display still sleeps, and closing the lid still
/// sleeps the Mac. `-w` ties it to this process, so it can't outlive Mulpex.
#[cfg(target_os = "macos")]
fn keep_awake() -> Option<std::process::Child> {
    std::process::Command::new("/usr/bin/caffeinate")
        .args(["-i", "-w", &std::process::id().to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()
}

/// Linux: a systemd-logind inhibitor, held for as long as its command runs.
/// `idle:sleep` is `caffeinate -i`'s scope — the screen may still blank — and
/// `tail --pid` is `-w`: it exits when Mulpex does, releasing the lock.
#[cfg(target_os = "linux")]
fn keep_awake() -> Option<std::process::Child> {
    std::process::Command::new("systemd-inhibit")
        .args([
            "--what=idle:sleep",
            "--who=Mulpex",
            "--why=Remote Control is on",
            "--mode=block",
            "tail",
            "-f",
            "/dev/null",
            &format!("--pid={}", std::process::id()),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn keep_awake() -> Option<std::process::Child> {
    None
}

/// Turn remote control on or off.
pub fn set_enabled(on: bool) {
    {
        let mut g = inner().lock().unwrap();
        if on == g.enabled {
            return;
        }
        g.enabled = on;
        g.view = None;
        g.last_status = None;
        g.summary = Summary::default();
        if g.cfg.enabled != on {
            g.cfg.enabled = on;
            write_json("config.json", &g.cfg);
        }
        if on {
            start_thread(&mut g);
            g.awake = keep_awake();
        } else {
            g.epoch += 1;
            g.conn = Conn::Off;
            g.online.clear();
            g.error = None;
            if let Some(mut c) = g.awake.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
    emit_changed();
}

pub fn set_relay_url(url: &str) -> Result<(), String> {
    let url = url.trim().trim_end_matches('/').to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("The relay address must start with http:// or https://".into());
    }
    {
        let mut g = inner().lock().unwrap();
        if g.cfg.relay_url == url {
            return Ok(());
        }
        g.cfg.relay_url = url;
        write_json("config.json", &g.cfg);
        if g.enabled {
            start_thread(&mut g);
        }
    }
    emit_changed();
    Ok(())
}

/// Forget a phone. Its live session, if any, is cut on the connection's next
/// pass; it can only come back by scanning a new QR code.
pub fn revoke(device: &str) {
    {
        let mut g = inner().lock().unwrap();
        g.devices.retain(|d| d.id != device);
        write_json("devices.json", &g.devices);
    }
    emit_changed();
}

/// Update the connection readout, unless this thread has been superseded.
fn set_conn(epoch: u64, conn: Conn, error: Option<String>) {
    {
        let mut g = inner().lock().unwrap();
        if g.epoch != epoch {
            return;
        }
        g.conn = conn;
        g.error = error;
        g.online.clear();
    }
    emit_changed();
}

fn current(epoch: u64) -> bool {
    inner().lock().unwrap().epoch == epoch
}

type Ws = WebSocket<MaybeTlsStream<TcpStream>>;

/// The connection thread: connect, serve, and reconnect with backoff until
/// remote control is turned off or re-pointed.
fn run(epoch: u64) {
    let mut backoff = 1u64;
    loop {
        let url = {
            let g = inner().lock().unwrap();
            if g.epoch != epoch {
                return;
            }
            ws_url(&g.cfg)
        };
        match tungstenite::connect(url.as_str()) {
            Ok((mut ws, _)) => {
                set_read_timeout(&mut ws);
                set_conn(epoch, Conn::Connected, None);
                backoff = 1;
                let res = Server::new(epoch).serve(&mut ws);
                let _ = ws.close(None);
                let _ = ws.flush();
                match res {
                    Ok(()) => return,
                    Err(e) => set_conn(epoch, Conn::Connecting, Some(e)),
                }
            }
            Err(e) => set_conn(epoch, Conn::Error, Some(connect_error(&e))),
        }
        for _ in 0..backoff * 10 {
            if !current(epoch) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        backoff = (backoff * 2).min(10);
    }
}

/// A refused room claim is the one failure the user can't diagnose from the
/// raw error, so say what it means.
fn connect_error(e: &tungstenite::Error) -> String {
    if let tungstenite::Error::Http(resp) = e {
        if resp.status().as_u16() == 403 {
            return "The relay refused this Mac's id (another Mac already owns it)".into();
        }
    }
    e.to_string()
}

fn set_read_timeout(ws: &mut Ws) {
    set_read_tick(ws, READ_TICK);
}

/// How long the next read may wait; also turns Nagle off, so a keystroke's
/// echo goes out as soon as it is written rather than in a later batch.
pub(crate) fn set_read_tick(ws: &mut Ws, tick: Duration) {
    let t = Some(tick);
    match ws.get_mut() {
        MaybeTlsStream::Plain(s) => {
            let _ = s.set_read_timeout(t);
            let _ = s.set_nodelay(true);
        }
        MaybeTlsStream::Rustls(s) => {
            let _ = s.get_mut().set_read_timeout(t);
            let _ = s.get_mut().set_nodelay(true);
        }
        _ => {}
    }
}

/// `data` is already JSON. Every frame goes to one phone: anything readable is
/// sealed per session, so there is nothing to broadcast.
fn send(ws: &mut Ws, to: u64, data: &Value) -> Result<(), String> {
    let text = json!({ "to": to, "data": data }).to_string();
    ws.send(Message::Text(text.into())).map_err(|e| e.to_string())
}

/// A handshaken phone (or remote desktop) on this connection.
struct Session {
    device: String,
    ch: Channel,
    /// Set once it said `hello` as a remote desktop (`desktop.rs`). It then
    /// gets no phone view and no notifications.
    desk: Option<desktop::Desk>,
    /// A remote desktop this host refused (another wire). It stays on the link
    /// to order and follow an update, and must not get the phone view either:
    /// it reads one as a host from before Remote Hosts and gives up (seen in
    /// scripts/test-remote-update.sh, a view change mid-update).
    refused_desk: bool,
    /// The claude whose chat this phone has open, if any.
    watch: Option<Watch>,
    /// The terminal this phone has open, if any.
    term: Option<TermWatch>,
    /// The app is in front on the phone (it says so on every change).
    visible: bool,
}

/// One phone watching one shell terminal's output.
struct TermWatch {
    handle: ProjectHandle,
    id: usize,
    rx: std::sync::mpsc::Receiver<Vec<u8>>,
}

/// The most terminal output sent in one frame; the rest follows next pass.
const TERM_CHUNK: usize = 256 * 1024;

/// Terminal `id` of project `handle`: its recent output and a live tap, plus
/// the one geometry every PTY runs at (the phone's xterm must match it).
fn tap_terminal(handle: ProjectHandle, id: usize) -> Option<(Vec<u8>, std::sync::mpsc::Receiver<Vec<u8>>, (u16, u16))> {
    use tauri::Manager;
    #[cfg(test)]
    if tests::FAKE_TERM.lock().unwrap().0 {
        let (tx, rx) = std::sync::mpsc::channel();
        tests::FAKE_TERM.lock().unwrap().1 = Some(tx);
        return Some((b"\x1b[32mfake$\x1b[0m ".to_vec(), rx, (100, 30)));
    }
    let app = inner().lock().unwrap().app.clone()?;
    let state = app.state::<crate::state::AppState>();
    let ws = state.ws.lock().unwrap();
    let s = ws.project(handle)?.sessions.iter().find(|s| s.id == id)?;
    let (tail, rx) = s.tap()?;
    Some((tail, rx, ws.geometry))
}

fn geometry() -> (u16, u16) {
    use tauri::Manager;
    #[cfg(test)]
    if tests::FAKE_TERM.lock().unwrap().0 {
        return (100, 30);
    }
    let Some(app) = inner().lock().unwrap().app.clone() else { return (0, 0) };
    let state = app.state::<crate::state::AppState>();
    let g = state.ws.lock().unwrap().geometry;
    g
}

/// Type into a shell terminal. Never a claude: what reaches a claude goes
/// through the desktop's prompt checks (`on_type`).
/// Run `f` on one project's `Core`, under the workspace lock. `None` when the
/// desktop isn't up or the project is closed.
fn with_core<R>(handle: ProjectHandle, f: impl FnOnce(&mut crate::state::Core) -> R) -> Option<R> {
    use tauri::Manager;
    let app = inner().lock().unwrap().app.clone()?;
    let state = app.state::<crate::state::AppState>();
    let mut ws = state.ws.lock().unwrap();
    ws.project_mut(handle).map(f)
}

fn write_terminal(handle: ProjectHandle, id: usize, bytes: &[u8]) -> bool {
    use tauri::Manager;
    #[cfg(test)]
    if let Some(tx) = &tests::FAKE_TERM.lock().unwrap().1 {
        // The fake shell echoes what it is sent.
        let _ = tx.send(format!("\r\nyou typed: {}\r\nfake$ ", String::from_utf8_lossy(bytes).trim_end()).into_bytes());
        return true;
    }
    let Some(app) = inner().lock().unwrap().app.clone() else { return false };
    let state = app.state::<crate::state::AppState>();
    let mut ws = state.ws.lock().unwrap();
    let Some(s) = ws.project_mut(handle).and_then(|c| c.session_mut(id)) else { return false };
    if s.kind != crate::pty::SessionKind::Shell {
        return false;
    }
    s.send(bytes).is_ok()
}

/// One phone following one claude's transcript.
struct Watch {
    handle: ProjectHandle,
    id: usize,
    tail: Option<chat::Tail>,
    /// When the transcript's path was last looked up. It can change under a
    /// running claude (an in-TUI `/resume`), so it is looked up again now and
    /// then rather than once.
    resolved: Instant,
    /// Told the phone this claude is gone; don't repeat it every pass.
    gone: bool,
}

/// The most a message is typed into a claude's input box. Measured on claude
/// 2.1.292: a bracketed paste of 939 characters arrived exact; the old
/// truncation was at 1022. Longer messages go through a file.
const MAX_TYPED: usize = 900;
/// The most a phone may send at all.
const MAX_MESSAGE: usize = 200_000;

/// Where a long phone message is kept for the claude to read: the user's own
/// words, so private (0600), and outside any repo.
fn write_long_message(text: &str) -> Result<PathBuf, String> {
    let dir = remote_dir().join("inbox");
    crate::secrets::private_dir(&dir)?;
    let path = dir.join(format!("{}.md", mulpex_core::persist::new_uuid()));
    crate::secrets::write_private(&path, text)?;
    Ok(path)
}

/// The desktop frontend's answer to a `remote-type`: queue it for the phone
/// that asked.
pub fn reply(rid: &str, ok: bool, why: Option<String>, id: Option<u64>) {
    let mut g = inner().lock().unwrap();
    if let Some((epoch, cid)) = g.pending.remove(rid) {
        let msg = json!({"t": "typed", "rid": rid, "ok": ok, "why": why, "id": id}).to_string();
        g.outbox.push((epoch, cid, msg));
    }
}

/// How often a followed claude's transcript path is looked up again.
const RESOLVE_EVERY: Duration = Duration::from_secs(2);

/// Project `handle`'s scratch dir, where the hooks leave each claude's state.
fn state_dir_of(handle: ProjectHandle) -> Option<PathBuf> {
    use tauri::Manager;
    let app = inner().lock().unwrap().app.clone()?;
    let state = app.state::<crate::state::AppState>();
    let ws = state.ws.lock().unwrap();
    Some(ws.project(handle)?.state_dir.clone())
}

/// Where claude `id` of project `handle` writes its transcript, if it is a
/// live claude.
fn transcript_of(handle: ProjectHandle, id: usize) -> Option<(PathBuf, Agent)> {
    use tauri::Manager;
    #[cfg(test)]
    if let Some(p) = tests::TRANSCRIPT.lock().unwrap().clone() {
        return Some((p, Agent::Claude));
    }
    let app = inner().lock().unwrap().app.clone()?;
    let state = app.state::<crate::state::AppState>();
    let ws = state.ws.lock().unwrap();
    let core = ws.project(handle)?;
    let s = core.sessions.iter().find(|s| s.id == id && s.kind.is_agent())?;
    let agent = s.kind.agent()?;
    let path = crate::agent_transcript::path(agent, &core.project_dir, &s.session_id, &core.state_dir, id)
        // A codex writes no rollout until its first prompt (docs/codex.md
        // S10). It is still a live agent, so follow a file that doesn't exist
        // yet — an empty chat — and look again every RESOLVE_EVERY.
        .unwrap_or_else(|| core.state_dir.join("transcript").join(format!("{id}.none")));
    Some((path, agent))
}

/// One relay connection's state.
struct Server {
    epoch: u64,
    sessions: HashMap<u64, Session>,
    sent_seq: u64,
    /// The last `remote_update` progress sent (its `seq`).
    update_seq: u64,
}

impl Server {
    fn new(epoch: u64) -> Self {
        Server { epoch, sessions: HashMap::new(), sent_seq: 0, update_seq: 0 }
    }

    /// Serve one connection. `Ok` means stop for good (turned off or
    /// re-pointed); `Err` means the connection broke and the caller should
    /// reconnect.
    fn serve(&mut self, ws: &mut Ws) -> Result<(), String> {
        let mut last_ping = Instant::now();
        let mut last_heard = Instant::now();
        loop {
            let (seq, view, devices) = {
                let g = inner().lock().unwrap();
                if g.epoch != self.epoch {
                    return Ok(());
                }
                let ids: Vec<String> = g.devices.iter().map(|d| d.id.clone()).collect();
                (g.view_seq, g.view.clone(), ids)
            };
            // A revoked phone loses its session here, mid-connection.
            let revoked: Vec<u64> = self
                .sessions
                .iter()
                .filter(|(_, s)| !devices.contains(&s.device))
                .map(|(c, _)| *c)
                .collect();
            for cid in revoked {
                if let Some(s) = self.sessions.remove(&cid) {
                    if s.desk.is_some() {
                        self.desk_gone(&s.device);
                    }
                }
                send(ws, cid, &json!({"t": "denied", "why": "revoked"}))?;
                self.report();
            }
            if seq != self.sent_seq {
                if let Some(v) = &view {
                    let cids: Vec<u64> =
                        self.sessions.iter().filter(|(_, s)| s.desk.is_none() && !s.refused_desk).map(|(c, _)| *c).collect();
                    for cid in cids {
                        self.send_sealed(ws, cid, v)?;
                    }
                }
                self.sent_seq = seq;
            }
            let watching: Vec<u64> = self
                .sessions
                .iter()
                .filter(|(_, s)| s.watch.is_some())
                .map(|(c, _)| *c)
                .collect();
            for cid in watching {
                self.poll_chat(ws, cid)?;
            }
            self.pump_terminals(ws)?;
            self.pump_desktops(ws)?;
            self.pump_update(ws)?;
            self.sync_viewing();
            let replies: Vec<(u64, String)> = {
                let mut g = inner().lock().unwrap();
                let epoch = self.epoch;
                let mine = g.outbox.iter().filter(|(e, ..)| *e == epoch).map(|(_, c, m)| (*c, m.clone())).collect();
                g.outbox.clear();
                mine
            };
            for (cid, msg) in replies {
                self.send_sealed(ws, cid, &msg)?;
            }
            if last_ping.elapsed() >= PING_EVERY {
                ws.send(Message::Ping(Default::default()))
                    .map_err(|e| e.to_string())?;
                last_ping = Instant::now();
            }
            set_read_tick(ws, if self.desktops_online() { DESK_TICK } else { READ_TICK });
            match ws.read() {
                Ok(Message::Text(t)) => {
                    last_heard = Instant::now();
                    self.on_relay(ws, t.as_str())?
                }
                Ok(Message::Close(_)) => return Err("the relay closed the connection".into()),
                Ok(_) => last_heard = Instant::now(),
                Err(tungstenite::Error::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    // Judged only with nothing left to read: after this loop was
                    // held up, what the relay sent meanwhile is still waiting.
                    if last_heard.elapsed() >= SILENT {
                        return Err(SILENT_WHY.into());
                    }
                }
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    /// A remote-ordered update's progress, to every session of the device that
    /// ordered it — a reconnect gets a new session, and must still hear it.
    fn pump_update(&mut self, ws: &mut Ws) -> Result<(), String> {
        let Some((seq, device, msg)) = crate::remote_update::progress() else { return Ok(()) };
        if seq == self.update_seq {
            return Ok(());
        }
        let cids: Vec<u64> = self.sessions.iter().filter(|(_, s)| s.device == device).map(|(c, _)| *c).collect();
        if cids.is_empty() {
            // Nobody to tell yet: keep it until the device is back.
            return Ok(());
        }
        self.update_seq = seq;
        for cid in cids {
            self.send_sealed(ws, cid, &msg)?;
        }
        Ok(())
    }

    fn send_sealed(&mut self, ws: &mut Ws, cid: u64, plain: &str) -> Result<(), String> {
        let Some(s) = self.sessions.get_mut(&cid) else { return Ok(()) };
        let c = s.ch.seal(plain.as_bytes());
        send(ws, cid, &json!({"t": "sealed", "c": c}))
    }

    /// Publish which devices are online, if that changed.
    /// Which claude each phone is looking at right now (chat open, app in
    /// front), for `notify` to leave alone.
    fn sync_viewing(&self) {
        let now: std::collections::HashSet<(String, u64, usize)> = self
            .sessions
            .values()
            .filter(|s| s.visible)
            .filter_map(|s| s.watch.as_ref().map(|w| (s.device.clone(), w.handle, w.id)))
            .collect();
        let mut g = inner().lock().unwrap();
        if g.epoch == self.epoch && g.viewing != now {
            g.viewing = now;
        }
    }

    fn report(&self) {
        let mut online: Vec<String> = self.sessions.values().map(|s| s.device.clone()).collect();
        online.sort();
        online.dedup();
        let changed = {
            let mut g = inner().lock().unwrap();
            if g.epoch != self.epoch || g.online == online {
                false
            } else {
                g.online = online;
                true
            }
        };
        if changed {
            emit_changed();
        }
    }

    /// One frame from the relay: a phone left, or sent something.
    fn on_relay(&mut self, ws: &mut Ws, text: &str) -> Result<(), String> {
        let Ok(msg) = serde_json::from_str::<Value>(text) else { return Ok(()) };
        if msg.get("event").and_then(Value::as_str) == Some("leave") {
            if let Some(cid) = msg.get("cid").and_then(Value::as_u64) {
                if let Some(s) = self.sessions.remove(&cid) {
                    if s.desk.is_some() {
                        self.desk_gone(&s.device);
                    }
                    self.report();
                }
            }
            return Ok(());
        }
        let (Some(cid), Some(data)) = (msg.get("from").and_then(Value::as_u64), msg.get("data"))
        else {
            return Ok(());
        };
        let reply = match data.get("t").and_then(Value::as_str) {
            Some("pair") => Some(on_pair(data)),
            Some("hs") => Some(self.on_handshake(cid, data)),
            Some("sealed") => return self.on_sealed(ws, cid, data),
            _ => None,
        };
        if let Some(r) = reply {
            send(ws, cid, &r)?;
        }
        Ok(())
    }

    fn on_handshake(&mut self, cid: u64, data: &Value) -> Value {
        let str_of = |k: &str| data.get(k).and_then(Value::as_str).unwrap_or("");
        let device = str_of("dev").to_string();
        let (secret, known) = {
            let g = inner().lock().unwrap();
            let known = g.devices.iter().find(|d| d.id == device).map(|d| d.public.clone());
            (host_secret(&g.cfg), known)
        };
        let Some(device_pub) = known.as_deref().and_then(crypto::unb64_32) else {
            return json!({"t": "denied", "why": "not paired"});
        };
        let Some(eph) = crypto::unb64_32(str_of("ep")) else {
            return json!({"t": "denied", "why": "bad handshake"});
        };
        let Some((eh, ch)) = crypto::host_handshake(&secret, &device_pub, &eph) else {
            return json!({"t": "denied", "why": "bad handshake"});
        };
        self.sessions.insert(cid, Session { device, ch, desk: None, refused_desk: false, watch: None, term: None, visible: true });
        self.report();
        json!({"t": "hs", "eh": b64(&eh)})
    }

    fn on_sealed(&mut self, ws: &mut Ws, cid: u64, data: &Value) -> Result<(), String> {
        let c = data.get("c").and_then(Value::as_str).unwrap_or("");
        let plain = self.sessions.get_mut(&cid).and_then(|s| s.ch.open(c));
        let Some(plain) = plain else {
            // Forged, replayed, or no session: this connection is done.
            if self.sessions.remove(&cid).is_some() {
                self.report();
            }
            return send(ws, cid, &json!({"t": "denied", "why": "bad frame"}));
        };
        let Ok(req) = serde_json::from_slice::<Value>(&plain) else { return Ok(()) };
        let t = req.get("t").and_then(Value::as_str).unwrap_or("");
        if t == "hello" && req.get("kind").and_then(Value::as_str) == Some("desktop") {
            return self.desk_hello(ws, cid, &req);
        }
        // Before the desk check on purpose: a host one version behind refuses
        // the desktop's `hello`, and this is how it gets updated anyway.
        if t == "update" || t == "update-cancel" {
            let device = self.sessions.get(&cid).map(|s| s.device.clone()).unwrap_or_default();
            let app = inner().lock().unwrap().app.clone();
            match (t, app) {
                ("update", Some(app)) => {
                    let to = req.get("to").and_then(Value::as_str).unwrap_or("");
                    crate::remote_update::order(app, &device, to);
                    // A re-order of a run whose progress this device already
                    // has must still answer, or its client waits forever.
                    self.update_seq = 0;
                }
                ("update-cancel", _) => crate::remote_update::cancel(),
                _ => {}
            }
            return Ok(());
        }
        if self.desk_request(ws, cid, t, &req)? {
            return Ok(());
        }
        match req.get("t").and_then(Value::as_str) {
            Some("hello") => {
                let view = inner().lock().unwrap().view.clone();
                if let Some(v) = view {
                    self.send_sealed(ws, cid, &v)?;
                }
            }
            // Open a claude's chat: history now, then whatever it appends.
            Some("open") => {
                let handle = req.get("handle").and_then(Value::as_u64);
                let id = req.get("id").and_then(Value::as_u64);
                if let (Some(s), Some(handle), Some(id)) = (self.sessions.get_mut(&cid), handle, id) {
                    s.watch = Some(Watch {
                        handle,
                        id: id as usize,
                        tail: None,
                        resolved: Instant::now(),
                        gone: false,
                    });
                }
                self.poll_chat(ws, cid)?;
            }
            Some("type") => self.on_type(ws, cid, &req)?,
            Some("answer") => self.on_answer(ws, cid, &req)?,
            // Notifications: the key to subscribe with, then the subscription.
            Some("push-key") => {
                let key = {
                    let g = inner().lock().unwrap();
                    push::vapid_public_b64(&push::vapid_key(&g.cfg.vapid_secret).0)
                };
                self.send_sealed(ws, cid, &json!({"t": "push-key", "key": key}).to_string())?;
            }
            Some(t @ ("push-sub" | "push-off")) => {
                let sub = if t == "push-sub" {
                    serde_json::from_value::<push::Subscription>(req["sub"].clone()).ok()
                } else {
                    None
                };
                // Only an https endpoint is a push service; nothing else gets posted to.
                let sub = sub.filter(|s| s.endpoint.starts_with("https://"));
                // The phone's own VAPID key, when it subscribed with one
                // (a phone paired with several hosts). A bad one refuses the
                // subscription: signing with ours would only be refused later.
                let vapid = req.get("vapid").and_then(Value::as_str).map(String::from);
                let sub = sub.filter(|_| vapid.as_deref().map_or(true, |v| push::vapid_key_from(v).is_some()));
                if let Some(device) = self.sessions.get(&cid).map(|s| s.device.clone()) {
                    {
                        let mut g = inner().lock().unwrap();
                        if let Some(d) = g.devices.iter_mut().find(|d| d.id == device) {
                            d.push = sub.clone();
                            d.vapid = if sub.is_some() { vapid.clone() } else { None };
                        }
                        write_json("devices.json", &g.devices);
                    }
                    emit_changed();
                }
                let ok = t == "push-off" || sub.is_some();
                self.send_sealed(ws, cid, &json!({"t": "push-state", "on": t == "push-sub" && ok}).to_string())?;
            }
            // Start a claude or a terminal, or close one. The desktop does it,
            // through the same paths as ⌘T / ⌘⇧T / ⌘W, and answers like typing.
            // (Not `close`: that one closes the phone's chat view.)
            // ⌘⇧K from the phone (`compact-request`) toggles a claude's compact
            // request through the desktop's own path.
            // `restart-instance`: the Restart button on a row that is `stuck`.
            Some(t @ ("new-instance" | "close-instance" | "compact-request" | "restart-instance")) => {
                let action = match t {
                    "new-instance" => "new",
                    "close-instance" => "close",
                    "restart-instance" => "restart",
                    _ => "compact",
                };
                let rid = req.get("rid").and_then(Value::as_str).unwrap_or("").chars().take(64).collect::<String>();
                let app = {
                    let mut g = inner().lock().unwrap();
                    g.pending.insert(rid.clone(), (self.epoch, cid));
                    g.app.clone()
                };
                #[cfg(test)]
                if app.is_none() {
                    // No desktop in tests: a new instance is #9, a close works.
                    reply(&rid, true, None, (action == "new").then_some(9));
                }
                if let Some(app) = app {
                    let _ = app.emit("remote-action", json!({
                        "action": action,
                        "handle": req.get("handle"),
                        "id": req.get("id"),
                        "kind": req.get("kind"),
                        "rid": rid,
                    }));
                }
            }
            // A drag on the phone: the project tabs (`handles`), or one
            // project's sidebar rows (`handle` + `ids`, top to bottom). The
            // desktop commits it through the same path as its own drag, and the
            // next view carries it back to every phone.
            Some("reorder") => {
                let app = inner().lock().unwrap().app.clone();
                if let Some(app) = app {
                    let _ = app.emit("remote-reorder", json!({
                        "handles": req.get("handles"),
                        "handle": req.get("handle"),
                        "ids": req.get("ids"),
                    }));
                }
            }
            Some("key") => {
                let app = inner().lock().unwrap().app.clone();
                if let Some(app) = app {
                    let _ = app.emit("remote-key", json!({
                        "handle": req.get("handle"),
                        "id": req.get("id"),
                        "key": req.get("key"),
                    }));
                }
            }
            // Open a terminal: its recent output now, then a live stream.
            Some("term-open") => {
                let handle = req.get("handle").and_then(Value::as_u64);
                let id = req.get("id").and_then(Value::as_u64).map(|i| i as usize);
                let (Some(handle), Some(id)) = (handle, id) else { return Ok(()) };
                let msg = match tap_terminal(handle, id) {
                    Some((tail, rx, (cols, rows))) => {
                        if let Some(s) = self.sessions.get_mut(&cid) {
                            s.term = Some(TermWatch { handle, id, rx });
                        }
                        json!({"t": "term", "handle": handle, "id": id, "reset": true,
                               "cols": cols, "rows": rows, "data": b64(&tail)})
                    }
                    None => json!({"t": "term", "handle": handle, "id": id, "gone": true}),
                };
                self.send_sealed(ws, cid, &msg.to_string())?;
            }
            Some("term-close") => {
                if let Some(s) = self.sessions.get_mut(&cid) {
                    s.term = None;
                }
            }
            Some("input") => {
                let handle = req.get("handle").and_then(Value::as_u64);
                let id = req.get("id").and_then(Value::as_u64).map(|i| i as usize);
                let data = req.get("data").and_then(Value::as_str).unwrap_or("");
                if let (Some(handle), Some(id)) = (handle, id) {
                    if !data.is_empty() && data.len() <= MAX_MESSAGE {
                        write_terminal(handle, id, data.as_bytes());
                    }
                }
            }
            Some("close") => {
                if let Some(s) = self.sessions.get_mut(&cid) {
                    s.watch = None;
                }
            }
            // The project's Docs & Sheets (`docs.rs`), without the removed ones:
            // the phone only opens them, in its own browser.
            Some("docs-get") => {
                let handle = req.get("handle").and_then(Value::as_u64).unwrap_or(0);
                let mut docs = with_core(handle, |c| c.docs.view()).unwrap_or(Value::Null);
                if let Some(pages) = docs.get_mut("pages").and_then(Value::as_array_mut) {
                    pages.retain(|p| p.get("removed").is_none());
                }
                let msg = json!({"t": "docs", "handle": handle, "docs": docs});
                self.send_sealed(ws, cid, &msg.to_string())?;
            }
            // The Board (`board.rs`): the same `Core` methods the desktop's
            // commands call. Images go in chunks — a whole one would not fit a
            // relay frame once sealed.
            Some("board-get") => {
                let handle = req.get("handle").and_then(Value::as_u64).unwrap_or(0);
                let board = with_core(handle, |c| c.board_view()).unwrap_or(Value::Null);
                let msg = json!({"t": "board", "handle": handle, "board": board});
                self.send_sealed(ws, cid, &msg.to_string())?;
            }
            Some(t @ ("board-edit" | "board-on" | "board-update" | "board-image-get" | "board-image-put")) => {
                let rid = req.get("rid").and_then(Value::as_str).unwrap_or("").chars().take(64).collect::<String>();
                let handle = req.get("handle").and_then(Value::as_u64).unwrap_or(0);
                let closed = || Err::<Value, String>("That project is closed".into());
                let result: Result<Value, String> = match t {
                    "board-edit" => match serde_json::from_value::<crate::board::BoardEdit>(req["edit"].clone()) {
                        Ok(edit) => with_core(handle, |c| c.board_edit(edit).map(|_| Value::Null)).unwrap_or_else(closed),
                        Err(_) => Err("Bad request".into()),
                    },
                    // The phone app's old "Turn on the Board" button. There is no
                    // switch any more (a board is in use while it has columns), so
                    // it answers whether this board is in use.
                    "board-on" => with_core(handle, |c| Ok(json!(c.board.with(|b| b.active())))).unwrap_or_else(closed),
                    // An older phone app's UPDATE button. Changes go by themselves
                    // since 2026-12-02, so there is never anything left to send.
                    "board-update" => Ok(json!({ "sent": [], "refused": [] })),
                    "board-image-get" => {
                        let id = req.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                        let offset = req.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                        with_core(handle, |c| c.board.get_chunk(&id, offset)).unwrap_or_else(closed)
                    }
                    _ => {
                        let data = req.get("data").and_then(Value::as_str).unwrap_or("").to_string();
                        let upload = req.get("upload").and_then(Value::as_str).map(String::from);
                        let done = req.get("done").and_then(Value::as_bool).unwrap_or(true);
                        with_core(handle, |c| c.board.put_chunk(upload.as_deref(), &data, done)).unwrap_or_else(closed)
                    }
                };
                let (ok, why, value) = match result {
                    Ok(v) => (true, None, v),
                    Err(e) => (false, Some(e), Value::Null),
                };
                let msg = json!({"t": "typed", "rid": rid, "ok": ok, "why": why, "value": value});
                self.send_sealed(ws, cid, &msg.to_string())?;
            }
            // Start on an empty role (docs/roles.md): the desktop's own `Core`
            // call, without pulling this Mulpex's window to the new row.
            Some("role-start") => {
                let rid = req.get("rid").and_then(Value::as_str).unwrap_or("").chars().take(64).collect::<String>();
                let handle = req.get("handle").and_then(Value::as_u64).unwrap_or(0);
                let slug = req.get("slug").and_then(Value::as_str).unwrap_or("").to_string();
                let anyway = req.get("anyway").and_then(Value::as_bool).unwrap_or(false);
                let result = with_core(handle, |c| c.role_start(&slug, anyway, false))
                    .unwrap_or_else(|| Err("That project is closed".into()));
                let msg = match result {
                    Ok(info) => json!({"t": "typed", "rid": rid, "ok": true, "id": info.id}),
                    Err(why) => json!({"t": "typed", "rid": rid, "ok": false, "why": why}),
                };
                self.send_sealed(ws, cid, &msg.to_string())?;
            }
            // An async question answered or dismissed on the phone: the same
            // `Core` calls as the desktop's card (docs/hub.md "Async questions").
            Some(t @ ("question-answer" | "question-dismiss")) => {
                let rid = req.get("rid").and_then(Value::as_str).unwrap_or("").chars().take(64).collect::<String>();
                let handle = req.get("handle").and_then(Value::as_u64).unwrap_or(0);
                let id = req.get("id").and_then(Value::as_u64).unwrap_or(0) as usize;
                let qid = req.get("qid").and_then(Value::as_str).unwrap_or("").to_string();
                let result = if t == "question-answer" {
                    let rev = req.get("rev").and_then(Value::as_u64).unwrap_or(0) as u32;
                    let answers = req.get("answers").and_then(Value::as_array).cloned().unwrap_or_default();
                    with_core(handle, |c| c.question_answer(id, &qid, rev, &answers))
                } else {
                    with_core(handle, |c| c.question_dismiss(id, &qid))
                }
                .unwrap_or_else(|| Err("That project is closed".into()));
                let msg = match result {
                    Ok(()) => json!({"t": "typed", "rid": rid, "ok": true}),
                    Err(why) => json!({"t": "typed", "rid": rid, "ok": false, "why": why}),
                };
                self.send_sealed(ws, cid, &msg.to_string())?;
            }
            // The phone removed this computer from its list: forget the phone
            // too, as the dialog's Remove would. Only ever the asking device.
            Some("unpair") => {
                if let Some(device) = self.sessions.get(&cid).map(|s| s.device.clone()) {
                    revoke(&device);
                }
            }
            // A file attached to a chat message, in chunks (`files.rs`). The
            // phone types the finished paths into the message itself.
            Some("file-put") => {
                let rid = req.get("rid").and_then(Value::as_str).unwrap_or("").chars().take(64).collect::<String>();
                let name = req.get("name").and_then(Value::as_str);
                let upload = req.get("upload").and_then(Value::as_str);
                let data = req.get("data").and_then(Value::as_str).unwrap_or("");
                let done = req.get("done").and_then(Value::as_bool).unwrap_or(true);
                let msg = match files::put(name, upload, data, done) {
                    Ok(value) => json!({"t": "typed", "rid": rid, "ok": true, "value": value}),
                    Err(why) => json!({"t": "typed", "rid": rid, "ok": false, "why": why}),
                };
                self.send_sealed(ws, cid, &msg.to_string())?;
            }
            Some("visible") => {
                let on = req.get("on").and_then(Value::as_bool).unwrap_or(true);
                if let Some(s) = self.sessions.get_mut(&cid) {
                    s.visible = on;
                }
                if on {
                    seen_done();
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Type a message into a claude. The desktop frontend does the typing,
    /// because only it can see the claude's input box and refuse to type onto a
    /// draft or into an open dialog (`promptbox.ts`); it answers through
    /// `remote_reply`, which lands in `outbox`.
    ///
    /// Anything over `MAX_TYPED` bytes is written to a file and the claude is
    /// handed a short line naming it: typing into the TUI silently truncated at
    /// about 1 KB before (see the root CLAUDE.md), and a file never does.
    fn on_type(&mut self, ws: &mut Ws, cid: u64, req: &Value) -> Result<(), String> {
        let rid = req.get("rid").and_then(Value::as_str).unwrap_or("").chars().take(64).collect::<String>();
        let text = req.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let (Some(handle), Some(id)) = (req.get("handle").and_then(Value::as_u64), req.get("id").and_then(Value::as_u64))
        else {
            return Ok(());
        };
        let fail = |why: &str| json!({"t": "typed", "rid": rid, "ok": false, "why": why}).to_string();
        if text.is_empty() {
            return self.send_sealed(ws, cid, &fail("Nothing to send"));
        }
        if text.len() > MAX_MESSAGE {
            return self.send_sealed(ws, cid, &fail("That message is too long"));
        }
        let typed = if text.len() > MAX_TYPED {
            match write_long_message(&text) {
                Ok(path) => format!(
                    "My message is in {} (sent from my phone, too long to type here). Read it and treat it as my prompt.",
                    path.display()
                ),
                Err(e) => return self.send_sealed(ws, cid, &fail(&e)),
            }
        } else {
            text
        };
        let app = {
            let mut g = inner().lock().unwrap();
            g.pending.insert(rid.clone(), (self.epoch, cid));
            g.app.clone()
        };
        match app {
            Some(app) => {
                let _ = app.emit("remote-type", json!({"handle": handle, "id": id, "text": typed, "rid": rid}));
                Ok(())
            }
            #[cfg(test)]
            None => {
                tests::TYPED.lock().unwrap().push((rid, typed));
                Ok(())
            }
            #[cfg(not(test))]
            None => self.send_sealed(ws, cid, &fail("Mulpex isn't ready")),
        }
    }

    /// Forward whatever each watched terminal printed since the last pass.
    fn pump_terminals(&mut self, ws: &mut Ws) -> Result<(), String> {
        let mut out: Vec<(u64, String)> = Vec::new();
        let mut geo = None;
        for (cid, s) in self.sessions.iter_mut() {
            let Some(t) = &s.term else { continue };
            let mut buf = Vec::new();
            let mut gone = false;
            loop {
                match t.rx.try_recv() {
                    Ok(b) => {
                        buf.extend_from_slice(&b);
                        if buf.len() >= TERM_CHUNK {
                            break;
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    // The terminal was closed.
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        gone = true;
                        break;
                    }
                }
            }
            let (handle, id) = (t.handle, t.id);
            if !buf.is_empty() {
                let (cols, rows) = *geo.get_or_insert_with(geometry);
                out.push((*cid, json!({"t": "term", "handle": handle, "id": id,
                    "cols": cols, "rows": rows, "data": b64(&buf)}).to_string()));
            }
            if gone {
                s.term = None;
                out.push((*cid, json!({"t": "term", "handle": handle, "id": id, "gone": true}).to_string()));
            }
        }
        for (cid, msg) in out {
            self.send_sealed(ws, cid, &msg)?;
        }
        Ok(())
    }

    /// Answer a claude's open dialog. The keys are worked out here, against the
    /// dialog as it is on disk now (`dialog.rs`); the desktop frontend plays
    /// them, after checking the claude is still waiting on it, and answers
    /// through `remote_reply` like typing does.
    fn on_answer(&mut self, ws: &mut Ws, cid: u64, req: &Value) -> Result<(), String> {
        let rid = req.get("rid").and_then(Value::as_str).unwrap_or("").chars().take(64).collect::<String>();
        let fail = |why: &str| json!({"t": "typed", "rid": rid, "ok": false, "why": why}).to_string();
        let (Some(handle), Some(id)) = (req.get("handle").and_then(Value::as_u64), req.get("id").and_then(Value::as_u64))
        else {
            return Ok(());
        };
        let id = id as usize;
        let Some(state_dir) = state_dir_of(handle) else {
            return self.send_sealed(ws, cid, &fail("That project isn't open"));
        };
        let chunks = match dialog::keys(&state_dir, id, req.get("answer").unwrap_or(&Value::Null)) {
            Ok(k) => k,
            Err(e) => return self.send_sealed(ws, cid, &fail(&e)),
        };
        let app = {
            let mut g = inner().lock().unwrap();
            g.pending.insert(rid.clone(), (self.epoch, cid));
            g.app.clone()
        };
        if let Some(app) = app {
            let _ = app.emit("remote-keys", json!({"handle": handle, "id": id, "chunks": chunks, "rid": rid}));
        }
        Ok(())
    }

    /// Bring one phone's open chat up to date: a full reload when the
    /// transcript is new to us (or was replaced), otherwise only what was
    /// appended since the last pass.
    fn poll_chat(&mut self, ws: &mut Ws, cid: u64) -> Result<(), String> {
        let Some(w) = self.sessions.get_mut(&cid).and_then(|s| s.watch.as_mut()) else {
            return Ok(());
        };
        let (handle, id) = (w.handle, w.id);
        let recheck = w.tail.is_none() || w.resolved.elapsed() >= RESOLVE_EVERY;
        let mut reload = None;
        if recheck {
            w.resolved = Instant::now();
            match transcript_of(handle, id) {
                None => {
                    if !w.gone {
                        w.gone = true;
                        w.tail = None;
                        let msg = json!({"t": "chat", "handle": handle, "id": id, "reset": true, "items": [], "gone": true});
                        return self.send_sealed(ws, cid, &msg.to_string());
                    }
                    return Ok(());
                }
                Some((path, agent)) if w.tail.as_ref().map(|t| &t.path) != Some(&path) => reload = Some((path, agent)),
                Some(_) => {}
            }
        }
        let appended = match (&mut w.tail, reload) {
            (_, Some(path)) => Err(path),
            (Some(t), None) => match t.read_new() {
                Some(items) => Ok(items),
                None => Err((t.path.clone(), t.agent)),
            },
            (None, None) => Ok(vec![]),
        };
        let msg = match appended {
            Ok(items) if items.is_empty() => return Ok(()),
            Ok(items) => json!({"t": "chat", "handle": handle, "id": id, "items": items}),
            Err((path, agent)) => {
                let (tail, items) = chat::Tail::open_for(agent, path);
                w.tail = Some(tail);
                w.gone = false;
                json!({"t": "chat", "handle": handle, "id": id, "reset": true, "items": items})
            }
        };
        self.send_sealed(ws, cid, &msg.to_string())
    }
}

/// A new phone proving it scanned the current QR code. On success it is stored,
/// and the QR code changes so the same one can't pair a second phone.
fn on_pair(data: &Value) -> Value {
    let str_of = |k: &str| data.get(k).and_then(Value::as_str).unwrap_or("");
    let device = str_of("dev");
    let name: String = str_of("name").chars().take(40).collect();
    let (Some(device_pub), Some(proof)) = (crypto::unb64_32(str_of("dp")), crypto::unb64(str_of("proof")))
    else {
        return json!({"t": "denied", "why": "bad pairing request"});
    };
    if device.is_empty() || device.len() > 64 {
        return json!({"t": "denied", "why": "bad pairing request"});
    }
    {
        let mut g = inner().lock().unwrap();
        let valid = g
            .pairing
            .as_ref()
            .filter(|p| p.expires > Instant::now())
            .is_some_and(|p| crypto::pair_proof_ok(&p.secret, device, &device_pub, &proof));
        if !valid {
            return json!({"t": "denied", "why": "This QR code expired or was already used. Open Remote Control on the Mac and scan the new one."});
        }
        g.pairing = None;
        g.devices.retain(|d| d.id != device);
        let added = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        g.devices.push(Device {
            id: device.to_string(),
            name: if name.is_empty() { "Phone".into() } else { name },
            public: b64(&device_pub),
            added,
            push: None,
            kind: if str_of("kind") == "desktop" { "desktop".into() } else { "phone".into() },
            vapid: None,
        });
        write_json("devices.json", &g.devices);
    }
    emit_changed();
    json!({"t": "paired"})
}

/// This window's xterm answering a `host-serialize` (`desktop.rs`).
pub fn snapshot_reply(rid: &str, data: Option<String>, offset: u64, cols: u16, rows: u16) {
    desktop::snapshot_reply(rid, data, offset, cols, rows);
}

#[tauri::command]
pub fn remote_status() -> RemoteStatus {
    status_of(&mut inner().lock().unwrap())
}

#[tauri::command]
pub fn remote_set_enabled(on: bool) -> RemoteStatus {
    set_enabled(on);
    remote_status()
}

#[tauri::command]
pub fn remote_set_relay_url(url: String) -> Result<RemoteStatus, String> {
    set_relay_url(&url)?;
    Ok(remote_status())
}

#[tauri::command]
pub fn remote_reply(rid: String, ok: bool, why: Option<String>, id: Option<u64>) {
    reply(&rid, ok, why, id);
}

#[tauri::command]
pub fn remote_revoke_device(id: String) -> RemoteStatus {
    revoke(&id);
    remote_status()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::SessionKind;

    fn cfg(url: &str) -> Config {
        Config {
            host_id: "abc".into(),
            relay_url: url.into(),
            host_secret: b64(&[1u8; 32]),
            relay_token: "tok".into(),
            vapid_secret: String::new(),
            enabled: false,
        }
    }

    #[test]
    fn ws_url_follows_the_scheme() {
        assert_eq!(ws_url(&cfg("http://10.0.0.2:8787")), "ws://10.0.0.2:8787/ws/host?id=abc&token=tok");
        assert_eq!(
            ws_url(&cfg("https://mulpex.example.com")),
            "wss://mulpex.example.com/ws/host?id=abc&token=tok"
        );
    }

    #[test]
    fn the_pairing_secret_rides_in_the_fragment() {
        let url = pair_url(&cfg("https://r.example"), &[9u8; 32]);
        let (before, after) = url.split_once('#').unwrap();
        assert_eq!(before, "https://r.example/");
        assert!(after.starts_with("p=abc."));
        assert!(after.ends_with(&b64(&[9u8; 32])));
    }

    /// The real connection thread against a stand-in relay, playing a phone:
    /// pair with the QR secret, handshake, say hello, get the view sealed; get
    /// the next view too; a reused QR is refused; revoking cuts the session;
    /// turning off closes the socket. Nothing readable is ever sent.
    /// The tests below drive the one global connection state; one at a time.
    pub(super) static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn a_phone_pairs_handshakes_and_gets_sealed_views() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("mulpex-remote-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::env::set_var("MULPEX_HOME", &home);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        set_relay_url(&format!("http://127.0.0.1:{port}/")).unwrap();
        set_enabled(true);
        let saved = || -> Value {
            serde_json::from_str(&std::fs::read_to_string(home.join("remote/config.json")).unwrap()).unwrap()
        };
        assert_eq!(saved()["enabled"], true, "on survives a restart");
        publish(workspace_view(Some(1), vec![json!({"handle": 1})]));

        // What the phone gets out of the QR code.
        let st = remote_status();
        let frag = st.pair_url.split_once("#p=").unwrap().1.to_string();
        let parts: Vec<&str> = frag.split('.').collect();
        let host_pub = crypto::unb64_32(parts[1]).unwrap();
        let pair_secret = crypto::unb64_32(parts[2]).unwrap();

        let (tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut ws = tungstenite::accept_hdr(tcp, |req: &tungstenite::handshake::server::Request, resp| {
            assert!(req.uri().query().unwrap().contains("token="));
            Ok(resp)
        })
        .unwrap();
        let read = |ws: &mut tungstenite::WebSocket<TcpStream>| loop {
            if let Message::Text(t) = ws.read().unwrap() {
                let v = serde_json::from_str::<Value>(t.as_str()).unwrap();
                assert_eq!(v["to"], 5);
                return v["data"].clone();
            }
        };
        let say = |ws: &mut tungstenite::WebSocket<TcpStream>, data: Value| {
            ws.send(Message::Text(json!({"from": 5, "data": data}).to_string().into())).unwrap();
        };

        // A handshake before pairing is refused.
        let dev = crypto::random32();
        let dp = crypto::public_of(&dev);
        say(&mut ws, json!({"t": "hs", "dev": "d1", "ep": b64(&crypto::public_of(&crypto::random32()))}));
        assert_eq!(read(&mut ws)["why"], "not paired");

        let proof = crypto::pair_proof(&pair_secret, "d1", &dp);
        let pair = json!({"t": "pair", "dev": "d1", "dp": b64(&dp), "name": "iPhone", "proof": b64(&proof)});
        say(&mut ws, pair.clone());
        assert_eq!(read(&mut ws)["t"], "paired");
        // The same QR can't pair again.
        say(&mut ws, pair);
        assert_eq!(read(&mut ws)["t"], "denied");

        let eph = crypto::random32();
        say(&mut ws, json!({"t": "hs", "dev": "d1", "ep": b64(&crypto::public_of(&eph))}));
        let hs = read(&mut ws);
        assert_eq!(hs["t"], "hs");
        let eh = crypto::unb64_32(hs["eh"].as_str().unwrap()).unwrap();
        let mut ch = crypto::tests_phone_channel(&eph, &dev, &host_pub, &eh);
        assert_eq!(remote_status().clients, 1);
        // The tests share one global state: another may have paired first.
        assert!(remote_status().devices.iter().any(|d| d.id == "d1" && d.online));

        say(&mut ws, json!({"t": "sealed", "c": ch.seal(br#"{"t":"hello"}"#)}));
        let sealed = read(&mut ws);
        assert_eq!(sealed["t"], "sealed");
        let view: Value = serde_json::from_slice(&ch.open(sealed["c"].as_str().unwrap()).unwrap()).unwrap();
        assert_eq!(view["active"], 1);

        publish(workspace_view(Some(2), vec![]));
        let sealed = read(&mut ws);
        let view: Value = serde_json::from_slice(&ch.open(sealed["c"].as_str().unwrap()).unwrap()).unwrap();
        assert_eq!(view["active"], 2);

        revoke("d1");
        assert_eq!(read(&mut ws)["why"], "revoked");
        assert_eq!(remote_status().clients, 0);

        set_enabled(false);
        let closed = loop {
            match ws.read() {
                Ok(Message::Close(_)) | Err(_) => break true,
                Ok(_) => continue,
            }
        };
        assert!(closed);
        assert_eq!(remote_status().state, "off");
        assert!(remote_status().pair_url.is_empty());
        assert_eq!(saved()["enabled"], false, "and so does off");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// A real host for driving the real phone page by hand or from a headless
    /// browser: `MULPEX_TEST_RELAY=http://127.0.0.1:18788 cargo test -p mulpex
    /// --lib live_host -- --ignored --nocapture`. Prints the pairing link, then
    /// serves a fake one-project workspace for a minute.
    /// Stands in for the workspace lookup, which needs a running app.
    pub(super) static TRANSCRIPT: Mutex<Option<PathBuf>> = Mutex::new(None);
    /// A stand-in shell for `live_host`: (enabled, its output feed).
    pub(super) static FAKE_TERM: Mutex<(bool, Option<std::sync::mpsc::Sender<Vec<u8>>>)> = Mutex::new((false, None));

    /// What would have been typed, while there is no desktop frontend.
    pub(super) static TYPED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

    /// Stand-ins for the workspace while a remote desktop is tested: the
    /// geometry and its owner (`Some` turns the fakes on), and claude#1 of
    /// project 1, whose input echoes back as output.
    pub(super) static FAKE_GEO: Mutex<Option<((u16, u16), Option<(String, String)>)>> = Mutex::new(None);
    pub(super) static FAKE_SINK: Mutex<Option<std::sync::Arc<crate::pty::OutputSink>>> = Mutex::new(None);

    pub(super) fn fake_desktop_tap(h: ProjectHandle, id: usize) -> Option<crate::pty::DesktopTap> {
        FAKE_GEO.lock().unwrap().as_ref()?;
        let sink = FAKE_SINK.lock().unwrap().clone()?;
        ((h, id) == (1, 1)).then(|| sink.desktop_tap())
    }

    pub(super) fn fake_input(h: ProjectHandle, id: usize, bytes: &[u8]) -> Option<Result<u64, String>> {
        FAKE_GEO.lock().unwrap().as_ref()?;
        let (Some(sink), (1, 1)) = (FAKE_SINK.lock().unwrap().clone(), (h, id)) else {
            return Some(Err("this row is gone".into()));
        };
        let at = sink.total();
        sink.push(format!("<{}>", String::from_utf8_lossy(bytes)).as_bytes());
        Some(Ok(at))
    }

    /// A remote desktop against the real connection thread and a stand-in
    /// relay: pairs from the link as a desktop, is refused on a version
    /// mismatch, gets `welcome`, mirrors a session (raw replay of a ring that
    /// holds everything, then live bytes and resizes in order), types into it,
    /// claims the geometry, and is told a denied command is denied.
    #[test]
    fn a_desktop_pairs_mirrors_and_drives() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("mulpex-desk-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::env::set_var("MULPEX_HOME", &home);
        *FAKE_GEO.lock().unwrap() = Some(((100, 30), None));
        let sink = std::sync::Arc::new(crate::pty::OutputSink::new(false, (100, 30)));
        sink.push(b"hello");
        *FAKE_SINK.lock().unwrap() = Some(sink.clone());

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        set_relay_url(&format!("http://127.0.0.1:{port}")).unwrap();
        set_enabled(true);
        let frag = remote_status().pair_url.split_once("#p=").unwrap().1.to_string();
        let parts: Vec<&str> = frag.split('.').collect();
        let host_pub = crypto::unb64_32(parts[1]).unwrap();
        let pair_secret = crypto::unb64_32(parts[2]).unwrap();

        let (tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut ws = tungstenite::accept(tcp).unwrap();
        let read = |ws: &mut tungstenite::WebSocket<TcpStream>, cid: u64| loop {
            if let Message::Text(t) = ws.read().unwrap() {
                let v = serde_json::from_str::<Value>(t.as_str()).unwrap();
                if v["to"] == cid {
                    return v["data"].clone();
                }
            }
        };
        let say = |ws: &mut tungstenite::WebSocket<TcpStream>, cid: u64, data: Value| {
            ws.send(Message::Text(json!({"from": cid, "data": data}).to_string().into())).unwrap();
        };

        let dev = crypto::random32();
        let dp = crypto::public_of(&dev);
        let proof = crypto::pair_proof(&pair_secret, "mac1", &dp);
        say(&mut ws, 7, json!({"t": "pair", "dev": "mac1", "dp": b64(&dp), "name": "MacBook", "proof": b64(&proof), "kind": "desktop"}));
        assert_eq!(read(&mut ws, 7)["t"], "paired");
        let st = remote_status();
        let mac = st.devices.iter().find(|d| d.id == "mac1").unwrap();
        assert_eq!((mac.kind.as_str(), mac.name.as_str()), ("desktop", "MacBook"));

        let connect = |ws: &mut tungstenite::WebSocket<TcpStream>, cid: u64| {
            let eph = crypto::random32();
            say(ws, cid, json!({"t": "hs", "dev": "mac1", "ep": b64(&crypto::public_of(&eph))}));
            let hs = read(ws, cid);
            let eh = crypto::unb64_32(hs["eh"].as_str().unwrap()).unwrap();
            crypto::client_handshake(&eph, &dev, &host_pub, &eh).unwrap()
        };
        let next = |ws: &mut tungstenite::WebSocket<TcpStream>, ch: &mut Channel, cid: u64| -> Value {
            let d = read(ws, cid);
            assert_eq!(d["t"], "sealed", "{d}");
            serde_json::from_slice(&ch.open(d["c"].as_str().unwrap()).unwrap()).unwrap()
        };

        // A desktop from before the fingerprint (no `wire`) is refused, with
        // our version and wire.
        let mut old = connect(&mut ws, 8);
        say(&mut ws, 8, json!({"t": "sealed", "c": old.seal(json!({"t": "hello", "kind": "desktop", "proto": 1, "app": env!("CARGO_PKG_VERSION")}).to_string().as_bytes())}));
        let r = next(&mut ws, &mut old, 8);
        assert_eq!((r["t"].as_str(), r["app"].as_str()), (Some("refused"), Some(env!("CARGO_PKG_VERSION"))));
        assert_eq!(r["wire"].as_str(), Some(env!("MULPEX_WIRE")));

        // So is another wire, whatever its version.
        let mut other = connect(&mut ws, 7);
        say(&mut ws, 7, json!({"t": "sealed", "c": other.seal(json!({"t": "hello", "kind": "desktop", "proto": 1, "app": env!("CARGO_PKG_VERSION"), "wire": "0000000000000000"}).to_string().as_bytes())}));
        assert_eq!(next(&mut ws, &mut other, 7)["t"], "refused");

        let mut ch = connect(&mut ws, 9);
        let tell = |ws: &mut tungstenite::WebSocket<TcpStream>, ch: &mut Channel, m: Value| {
            say(ws, 9, json!({"t": "sealed", "c": ch.seal(m.to_string().as_bytes())}));
        };
        // Another app version on the same wire is welcome.
        tell(&mut ws, &mut ch, json!({"t": "hello", "kind": "desktop", "proto": desktop::PROTO, "app": "0.0.1", "wire": env!("MULPEX_WIRE"), "name": "MacBook"}));
        let w = next(&mut ws, &mut ch, 9);
        assert_eq!(w["t"], "welcome");
        assert_eq!(w["wire"].as_str(), Some(env!("MULPEX_WIRE")));
        assert_eq!((w["geo"]["cols"].as_u64(), w["device"].as_str()), (Some(100), Some("mac1")));
        assert!(!w["boot"].as_str().unwrap().is_empty());

        // Every message after this is in stream order; skip the geometry note.
        let until = |ws: &mut tungstenite::WebSocket<TcpStream>, ch: &mut Channel, t: &str| loop {
            let m = next(ws, ch, 9);
            if m["t"] == t {
                return m;
            }
        };
        let g = until(&mut ws, &mut ch, "geo");
        assert_eq!((g["cols"].as_u64(), g["mine"].as_bool()), (Some(100), Some(false)));

        tell(&mut ws, &mut ch, json!({"t": "sub", "h": 1, "id": 1}));
        let s = until(&mut ws, &mut ch, "snap");
        assert_eq!((s["cols"].as_u64(), s["rows"].as_u64(), s["partial"].as_bool()), (Some(100), Some(30), Some(false)));
        let o = until(&mut ws, &mut ch, "o");
        assert_eq!(crypto::unb64(o["d"].as_str().unwrap()).unwrap(), b"hello");

        sink.resized(90, 20);
        sink.push(b" world");
        let r = until(&mut ws, &mut ch, "r");
        assert_eq!((r["cols"].as_u64(), r["rows"].as_u64()), (Some(90), Some(20)));
        let o = until(&mut ws, &mut ch, "o");
        assert_eq!(crypto::unb64(o["d"].as_str().unwrap()).unwrap(), b" world");

        tell(&mut ws, &mut ch, json!({"t": "in", "h": 1, "id": 1, "d": b64(b"ls\r")}));
        let o = until(&mut ws, &mut ch, "o");
        assert_eq!(crypto::unb64(o["d"].as_str().unwrap()).unwrap(), b"<ls\r>");

        tell(&mut ws, &mut ch, json!({"t": "geo", "cols": 132, "rows": 41}));
        let g = until(&mut ws, &mut ch, "geo");
        assert_eq!((g["cols"].as_u64(), g["owner"].as_str(), g["mine"].as_bool()), (Some(132), Some("MacBook"), Some(true)));

        tell(&mut ws, &mut ch, json!({"t": "rpc", "rid": "r1", "cmd": "switch_project", "args": {}}));
        let res = until(&mut ws, &mut ch, "res");
        assert_eq!((res["rid"].as_str(), res["ok"].as_bool()), (Some("r1"), Some(false)));

        // Leaving gives the geometry back.
        ws.send(Message::Text(json!({"event": "leave", "cid": 9}).to_string().into())).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while FAKE_GEO.lock().unwrap().as_ref().unwrap().1.is_some() {
            assert!(Instant::now() < deadline, "the lease was not released");
            std::thread::sleep(Duration::from_millis(20));
        }

        set_enabled(false);
        *FAKE_GEO.lock().unwrap() = None;
        *FAKE_SINK.lock().unwrap() = None;
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    #[ignore]
    fn live_host() {
        let relay = std::env::var("MULPEX_TEST_RELAY").expect("MULPEX_TEST_RELAY");
        if let Ok(t) = std::env::var("MULPEX_TEST_TRANSCRIPT") {
            *TRANSCRIPT.lock().unwrap() = Some(PathBuf::from(t));
        }
        FAKE_TERM.lock().unwrap().0 = true;
        let home = std::env::temp_dir().join(format!("mulpex-remote-live-{}", std::process::id()));
        std::env::set_var("MULPEX_HOME", &home);
        set_relay_url(&relay).unwrap();
        set_enabled(true);
        if let Ok(out) = std::env::var("MULPEX_TEST_PAIR_OUT") {
            std::fs::write(out, remote_status().pair_url).unwrap();
        }
        println!("PAIR {}", remote_status().pair_url);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            let n = start.elapsed().as_secs();
            if let Some(tx) = &FAKE_TERM.lock().unwrap().1 {
                let long = "0123456789".repeat(15);
                let _ = tx.send(format!(
                    "\r\n\x1b[33mtick {n}\x1b[0m שלום עולם\r\n{long}\r\nprogress 10%\rprogress 99%\r\nfake$ "
                ).into_bytes());
            }
            // Play the desktop frontend: "type" each message by appending it to
            // the transcript as the human prompt it would become.
            for (rid, text) in TYPED.lock().unwrap().drain(..) {
                if let Some(t) = TRANSCRIPT.lock().unwrap().clone() {
                    use std::io::Write;
                    let line = json!({"type": "user", "origin": {"kind": "human"}, "message": {"content": text}});
                    let mut f = std::fs::OpenOptions::new().append(true).open(t).unwrap();
                    writeln!(f, "{line}").unwrap();
                }
                reply(&rid, true, None, None);
            }
            publish(workspace_view(
                Some(1),
                vec![json!({"handle": 1, "name": "demo", "sessions": [
                    {"id": 1, "kind": "claude", "name": "שלום world", "task": null,
                     "status": if n >= 20 { "waiting" } else { "working" },
                     "ctx_pct": n, "muted": false, "parent": null, "exited": false, "failed": null},
                    {"id": 2, "kind": "shell", "name": null, "task": null, "status": null,
                     "ctx_pct": null, "muted": false, "parent": null, "exited": false, "failed": null},
                ]})],
            ));
            std::thread::sleep(Duration::from_millis(500));
        }
        set_enabled(false);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The one summary notification: who counts, when it buzzes, when it's a
    /// silent edit, and when nothing is sent.
    #[test]
    fn the_summary_notification() {
        // #1 started by the user, #2 muted, #3 hub-spawned, #4 user's, #5 shell-like.
        let view = |a: &str, b: &str, c: &str, d: &str| json!({"projects": [{"handle": 1, "name": "cloud", "sessions": [
            {"id": 1, "status": a, "muted": false, "parent": null, "name": "Fix billing", "task": null},
            {"id": 2, "status": b, "muted": true, "parent": null, "name": null, "task": "x"},
            {"id": 3, "status": c, "muted": false, "parent": 1, "name": null, "task": "y"},
            {"id": 4, "status": d, "muted": false, "parent": null, "name": null, "task": null},
            {"id": 5, "status": null, "muted": false, "parent": null, "name": null, "task": null},
        ]}]});
        let mut sum = Summary::default();
        let (s0, note) = summary_for(&view("working", "working", "working", "needs"), None, &mut sum);
        assert!(note.is_none(), "nothing on the first view, even for what already needs you");

        // #1 finishes, #4 is (still) on needs: the first summary, and it buzzes.
        let (s1, note) = summary_for(&view("waiting", "waiting", "waiting", "needs"), Some(&s0), &mut sum);
        let n = note.expect("a summary");
        assert_eq!(n["title"], "1 needs you · 1 done", "not muted #2, not spawned #3");
        assert_eq!(n["body"], "● cloud · claude#4\n✓ cloud · claude#1 · Fix billing");
        assert_eq!(n["alert"], true);

        let (s2, note) = summary_for(&view("waiting", "waiting", "waiting", "needs"), Some(&s1), &mut sum);
        assert!(note.is_none(), "no change, nothing sent");

        // #4 answered (on the Mac): a smaller number is a silent edit.
        let (s3, note) = summary_for(&view("waiting", "waiting", "waiting", "working"), Some(&s2), &mut sum);
        let n = note.expect("an edit");
        assert_eq!((n["title"].as_str(), n["alert"].as_bool()), (Some("1 done"), Some(false)));

        // Opening the app sees the done one; with both at zero nothing is sent.
        sum.unseen.clear();
        let (s4, note) = summary_for(&view("waiting", "waiting", "waiting", "working"), Some(&s3), &mut sum);
        assert!(note.is_none(), "nothing is pushed at zero");

        // #4 asks again: back, and buzzing.
        let (s5, note) = summary_for(&view("waiting", "waiting", "waiting", "needs"), Some(&s4), &mut sum);
        assert_eq!(note.expect("needs again")["alert"], true);

        // Typing to a done claude takes it off the done list.
        let (s6, _) = summary_for(&view("working", "waiting", "waiting", "needs"), Some(&s5), &mut sum);
        let (_, note) = summary_for(&view("waiting", "waiting", "waiting", "needs"), Some(&s6), &mut sum);
        assert_eq!(note.expect("done again")["title"], "1 needs you · 1 done");
        assert_eq!(sum.unseen, vec!["1:1".to_string()]);
    }

    #[test]
    fn a_long_summary_is_cut() {
        let sessions: Vec<Value> = (1..=9)
            .map(|i| json!({"id": i, "status": "working", "muted": false, "parent": null, "name": null, "task": null}))
            .collect();
        let done: Vec<Value> = (1..=9)
            .map(|i| json!({"id": i, "status": "waiting", "muted": false, "parent": null, "name": null, "task": null}))
            .collect();
        let mut sum = Summary::default();
        let (a, _) = summary_for(&json!({"projects": [{"handle": 1, "name": "p", "sessions": sessions}]}), None, &mut sum);
        let (_, n) = summary_for(&json!({"projects": [{"handle": 1, "name": "p", "sessions": done}]}), Some(&a), &mut sum);
        let n = n.unwrap();
        assert_eq!(n["title"], "9 done");
        let body = n["body"].as_str().unwrap();
        assert_eq!(body.lines().count(), SUMMARY_LINES);
        assert_eq!(body.lines().last(), Some("+4 more"));
    }

    #[test]
    fn a_failed_claude_and_a_terminal_have_no_status() {
        use crate::snapshot::{Status, StatusEntry};
        let mk = |id, kind, failed: Option<&str>| SessionInfo {
            id,
            name: None,
            muted: false,
            parent: None,
            collapsed: false,
            auto_compact: None,
            kind,
            exited: false,
            failed: failed.map(String::from),
            board_open: 0,
            board_unread: 0,
            board_urgent: 0,
            outdated: false,
            worked: false,
            save: None,
            closing_at: None,
            closing_by: None,
            role: None,
            stuck: None,
        };
        let empty = crate::snapshot::RoleMark {
            slug: "deployer".into(),
            desc: String::new(),
            held: false,
            mail: 2,
            changed: false,
            missing: false,
            handover: None,
            known_here: true,
        };
        let sessions = vec![
            mk(1, SessionKind::Claude, None),
            mk(2, SessionKind::Claude, Some("boom")),
            mk(3, SessionKind::Shell, None),
            mk(4, SessionKind::Codex, None),
            // An empty role: a row with no process behind it.
            SessionInfo { role: Some(empty), ..mk(5, SessionKind::Claude, None) },
        ];
        let snap = HubSnapshot {
            statuses: vec![StatusEntry {
                id: 1,
                status: Status::Needs,
                watching: false,
                background_only: false,
                ctx_pct: Some(40),
                compact_phase: Some("requested".into()),
                compacting: false,
                wake: None,
                deaf: false,
            }],
            tasks: vec![],
            locks: vec![],
            waiting: vec![],
            messages: vec![],
            pending_messages: 0,
            pending: vec![],
        };
        let v = project_view(7, "p", std::path::Path::new("/nonexistent"), &sessions, &snap, 0, 0);
        assert_eq!(v["sessions"][0]["status"], "needs");
        assert_eq!(v["sessions"][0]["ctx_pct"], 40);
        assert!(v["sessions"][1]["status"].is_null());
        assert!(v["sessions"][2]["status"].is_null());
        assert_eq!(v["sessions"][2]["kind"], "shell");
        // An agent row is "claude" on the wire whatever it runs (an old cached
        // PWA opens anything else as a terminal); `agent` says which.
        assert_eq!((&v["sessions"][0]["kind"], &v["sessions"][0]["agent"]), (&json!("claude"), &json!("claude")));
        assert_eq!((&v["sessions"][3]["kind"], &v["sessions"][3]["agent"]), (&json!("claude"), &json!("codex")));
        assert!(v["sessions"][2]["agent"].is_null());
        assert_eq!(v["sessions"][0]["questions"], json!([]));
        assert!(v["sessions"][0]["role"].is_null());
        assert!(v["sessions"][4]["status"].is_null());
        assert_eq!((&v["sessions"][4]["role"]["held"], &v["sessions"][4]["role"]["mail"]), (&json!(false), &json!(2)));

        // Open async questions ride on their claude's row, oldest first.
        let dir = std::env::temp_dir().join(format!("mpx-view-q-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let q = json!([{"question": "Which?", "header": "H", "multiSelect": false,
                        "options": [{"label": "A", "description": "a"}, {"label": "B", "description": "b"}]}]);
        let c1 = mulpex_core::questions::create(&dir, 1, q.clone()).unwrap();
        let c2 = mulpex_core::questions::create(&dir, 1, q.clone()).unwrap();
        mulpex_core::questions::create(&dir, 4, q.clone()).unwrap();
        let v = project_view(7, "p", &dir, &sessions, &snap, 0, 0);
        let qs = v["sessions"][0]["questions"].as_array().unwrap();
        assert_eq!(qs.len(), 2);
        assert_eq!((&qs[0]["qid"], &qs[1]["qid"]), (&json!(c1.qid), &json!(c2.qid)));
        assert_eq!(qs[0]["rev"], c1.rev);
        assert_eq!(qs[0]["questions"], q);
        assert_eq!(v["sessions"][3]["questions"].as_array().unwrap().len(), 1);
        assert_eq!(v["sessions"][2]["questions"], json!([]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An async question counts as "needs you" in the summary, whatever the
    /// claude's own status, and a new one re-pops the banner.
    #[test]
    fn an_async_question_needs_you() {
        let view = |qs: Value| {
            json!({"host": "vm", "projects": [{"handle": 1, "name": "p", "sessions": [
                {"id": 1, "status": "working", "muted": false, "parent": null, "name": "x", "questions": qs}
            ]}]})
        };
        let mut sum = Summary::default();
        let (s0, _) = summary_for(&view(json!([])), None, &mut sum);
        let (s1, note) = summary_for(&view(json!([{"qid": "q1"}])), Some(&s0), &mut sum);
        let note = note.expect("a question is news");
        assert_eq!(note["title"], "1 needs you");
        assert_eq!(note["alert"], true);
        assert_eq!(note["host"], "vm");
        // Answered: the claude is still working, nothing needs you, nothing sent.
        let (_, note) = summary_for(&view(json!([])), Some(&s1), &mut sum);
        assert!(note.is_none());
    }
}
