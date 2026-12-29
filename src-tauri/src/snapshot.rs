//! Serializable types shared with the Svelte frontend (Tauri command returns +
//! emitted events). These mirror what the old TUI held in `App` and rendered in
//! `pane.rs`; here the frontend does the rendering, so they are plain data.

use serde::Serialize;

/// A stable, monotonically-allocated id for one open project. Never reused after a
/// project closes, so a stale frontend reference resolves to "no such project"
/// rather than aliasing a newly-opened one. Serializes to a JS number.
pub type ProjectHandle = u64;

/// What a Claude instance is doing, derived from its lifecycle hooks. Serializes
/// to the lowercase word the frontend maps to a status-dot color.
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Mid-turn: a prompt was submitted or a tool just ran. (yellow)
    Working,
    /// Finished its turn (Stop), or freshly spawned and ready. (green)
    Waiting,
    /// Blocked on the user: a question, permission, or idle wait. (red)
    Needs,
}

impl Status {
    /// Parse the single word a hook writes into the state file.
    pub fn from_word(word: &str) -> Option<Self> {
        match word {
            "working" => Some(Status::Working),
            "waiting" => Some(Status::Waiting),
            "needs" => Some(Status::Needs),
            _ => None,
        }
    }

    /// Back to that word — for the workspace registry, which another project's
    /// helper reads as plain text rather than through serde.
    pub fn word(self) -> &'static str {
        match self {
            Status::Working => "working",
            Status::Waiting => "waiting",
            Status::Needs => "needs",
        }
    }
}

/// What a session runs. Terminals share the session list, the id space and every
/// `(project, id)`-keyed mechanism with instances; they differ in what the hub
/// knows about them (nothing) and how the sidebar draws them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionKind {
    Claude,
    Codex,
    /// A local coder (`local#N`): claude on the self-hosted model.
    Local,
    Shell,
}

impl SessionKind {
    /// The coding agent this row runs, or `None` for a terminal.
    pub fn agent(self) -> Option<mulpex_core::agent::Agent> {
        use mulpex_core::agent::Agent;
        match self {
            SessionKind::Claude => Some(Agent::Claude),
            SessionKind::Codex => Some(Agent::Codex),
            SessionKind::Local => Some(Agent::Local),
            SessionKind::Shell => None,
        }
    }

    /// A claude or a codex — a hub peer, not a terminal.
    pub fn is_agent(self) -> bool {
        self != SessionKind::Shell
    }
}

impl From<mulpex_core::agent::Agent> for SessionKind {
    fn from(a: mulpex_core::agent::Agent) -> Self {
        match a {
            mulpex_core::agent::Agent::Claude => SessionKind::Claude,
            mulpex_core::agent::Agent::Codex => SessionKind::Codex,
            mulpex_core::agent::Agent::Local => SessionKind::Local,
        }
    }
}

/// A row's conversation has a ⌘S save (`saves::watch_marks`): the sidebar's disk icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct SaveMark {
    /// Unix seconds of the last ⌘S.
    pub at: u64,
    /// The conversation had a new turn since: worth saving again.
    pub changed: bool,
}

/// One session as the sidebar shows it.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct SessionInfo {
    pub id: usize,
    /// Custom name (from rename), if any — overrides the auto task line.
    pub name: Option<String>,
    /// Muted (⌘M): the frontend dims its row, sinks it below the unmuted ones,
    /// and drops it from every attention badge. Purely presentational — the
    /// instance keeps running and stays a full hub peer.
    pub muted: bool,
    /// The instance that `hub_spawn`ed this one, while it is still open — the
    /// sidebar nests the row under it. `None` for a top-level row.
    pub parent: Option<usize>,
    /// Its family is folded away in the sidebar (⌄/› on the row).
    pub collapsed: bool,
    /// Auto-compact every claude in this row's sidebar subtree at this context
    /// %. Set by the user from the context menu; `lib/compact.ts` enforces it.
    pub auto_compact: Option<u8>,
    pub kind: SessionKind,
    /// A terminal whose shell has exited. Unlike a dead instance it is *kept*,
    /// so its output stays readable until it's explicitly closed — otherwise a
    /// command's output would vanish the moment the command finished. Always
    /// false for a Claude session, which is removed the instant it dies.
    pub exited: bool,
    /// Why this instance never started, if it didn't — it died within
    /// `EARLY_DEATH_GRACE` of spawning. Such a row is kept rather than reaped,
    /// so the reason survives on screen; without it the session appeared and
    /// vanished in about 100 ms, telling the user nothing.
    ///
    /// The sidebar must key its status readout off this, because a failed
    /// instance is deliberately absent from `statuses` and would otherwise fall
    /// back to the unknown-id default and paint a green "ready" dot on a
    /// session that is dead.
    pub failed: Option<String>,
    /// The Board (`board.rs`): this claude's active cards outside the last
    /// column — the sidebar badge; 0 for a terminal.
    pub board_open: u32,
    /// Its cards a claude changed since the user last opened them.
    pub board_unread: u32,
    /// Its cards a claude marked urgent (the badge turns red).
    pub board_urgent: u32,
    /// A claude started on a build whose spawn-frozen code (rules, hub tools,
    /// listener — `spawnprint.rs`) differs from this one: the sidebar's ↻
    /// badge, cleared by ⌘⇧R. Always false for a terminal.
    pub outdated: bool,
    /// It has taken a prompt, so ⌘⇧R resumes its conversation; otherwise ⌘⇧R
    /// starts it fresh.
    pub worked: bool,
    /// Its conversation was saved with ⌘S (or loaded with ⌘L), and whether it
    /// moved on since. `None`: never saved, or the save was deleted.
    pub save: Option<SaveMark>,
    /// It closed itself (`hub_close` "self") and will be closed at this moment
    /// (epoch ms): the pane's countdown banner and the row's timer. `None`
    /// otherwise.
    pub closing_at: Option<u64>,
    /// Who closed it, when that was ANOTHER instance (`hub_close` found it busy
    /// and scheduled the close for its turn's end): its address, e.g.
    /// `claude#2`. `None` when it closed itself or no close is pending.
    #[serde(default)]
    pub closing_by: Option<String>,
    /// The saved job this row is (`roles.rs`). A role nobody is on has a row too,
    /// with `held: false` — no process, no pane.
    #[serde(default)]
    pub role: Option<RoleMark>,
    /// What is typed into it draws no reaction, and why (`typing.rs`): the
    /// pane's warning with its Restart button. Goes away when it prints.
    pub stuck: Option<crate::typing::Stuck>,
}

/// What the sidebar shows about a role on its row.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct RoleMark {
    pub slug: String,
    pub desc: String,
    /// A claude is on it (or its failed row is still there).
    pub held: bool,
    /// Messages waiting for the next holder.
    pub mail: usize,
    /// Its files (but the notes) changed since the user last looked.
    pub changed: bool,
    /// Its folder is gone from the project.
    pub missing: bool,
    /// `asked` / `ready` while it is being handed to a fresh claude.
    pub handover: Option<crate::roles::Handover>,
    /// It ran on this computer before: Start need not ask.
    pub known_here: bool,
}

/// A locked file → holder, for the hub panel's Locks view.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct LockEntry {
    pub path: String,
    pub holder: usize,
}

/// An instance blocked waiting on a locked file, for the ⏳ indicator.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct WaitEntry {
    pub id: usize,
    pub file: String,
    pub holder: usize,
}

/// One record from the persistent conversation log.
///
/// Both ends are *addresses*, not numbers: `claude#2` for an instance in this
/// project, `all` for a broadcast, `central-one#3` for one in another open
/// project. `from` used to be a bare `usize`, which had nowhere to put the
/// project once a sender could live in a different one. The log is written into a
/// per-pid scratch dir, so changing its shape costs no compatibility.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct MsgEntry {
    pub from: String,
    pub to: String,
    pub body: String,
    pub ts: u64,
    /// Still sitting in a live recipient's inbox — not yet `hub_inbox`ed. The log
    /// and the inbox files share no id, so this is a body + time match; see
    /// `state.rs::mark_unread`.
    pub unread: bool,
}

/// The live coordination state the backend poll loop emits to the frontend on
/// change. Everything the sidebar + hub panel render, in one payload.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct HubSnapshot {
    /// Instance id → status word, one per live instance.
    pub statuses: Vec<StatusEntry>,
    /// Instance id → current task line (empty ones omitted).
    pub tasks: Vec<TaskEntry>,
    pub locks: Vec<LockEntry>,
    pub waiting: Vec<WaitEntry>,
    /// Newest-first tail of the conversation log.
    pub messages: Vec<MsgEntry>,
    /// Total queued (unread) hub messages across all inboxes.
    pub pending_messages: usize,
    /// Per-recipient breakdown of `pending_messages` (empty inboxes omitted).
    /// The total alone can't answer "how much of this is mail for a *muted*
    /// instance", which every unread badge has to subtract out.
    pub pending: Vec<PendingEntry>,
}

/// Queued (unread) hub messages sitting in one instance's inbox.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct PendingEntry {
    pub id: usize,
    pub count: usize,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct StatusEntry {
    pub id: usize,
    pub status: Status,
    /// The instance ended its turn holding a **watcher** (its hub listener, an
    /// agentalk poll loop, anything in `watchers.txt`). Not a status word: such
    /// an instance genuinely IS idle and reads `waiting`. It rides alongside
    /// because a restart would still kill the `claude` and drop whatever the
    /// watcher is attached to, which is the updater's business and nobody
    /// else's. → `mulpex_core::WATCHING_DIR`.
    pub watching: bool,
    /// `working` only because the turn ended with background work still running
    /// (a `run_in_background` shell, a background agent) — no turn is in
    /// progress (`mulpex_core::only_background_work`). Lets ⌘⇧K / auto-compact
    /// treat it as a checkpoint: waiting for `waiting` there never ends while a
    /// long test run is up, and the claude has already stopped for the compact.
    pub background_only: bool,
    /// How full the context window is, whole percent, as Claude Code reports
    /// it to the statusline (`mulpex_core::CTX_DIR`). `None` until the first
    /// reply. Rounded so the snapshot only changes when the number shown does.
    pub ctx_pct: Option<u8>,
    /// Where this instance's ⌘⇧K compact request stands (`requested` /
    /// `compacting` / `resume`), or `None`. → `mulpex_core::COMPACTREQ_DIR`.
    pub compact_phase: Option<String>,
    /// Between `PreCompact` and the `SessionStart` that ends it — the hook's own
    /// flag. Lets the app tell a `/compact` that ran from one that was refused.
    pub compacting: bool,
    /// The last time the app rang this codex about unread mail (`wake.rs`), and
    /// how that went. Always `None` for a claude, whose listener wakes it.
    pub wake: Option<WakeMark>,
    /// A claude whose hub listener has been down for `DEAF_AFTER_SECS`: peer
    /// mail will not wake it until its next turn (`Core::refresh_deaf`). The
    /// sidebar's red `deaf` tag. Always false for a codex.
    pub deaf: bool,
}

/// One wake attempt as the row shows it. `state` is `rang` (sent, ack not seen
/// yet), `delivered` (the codex's own hook acked it), `unanswered` (no ack in
/// time, or `codex queue` failed) or `refused` (the typed fallback found a
/// draft in the box). `at_ms` is wall-clock milliseconds.
#[derive(Clone, PartialEq, Eq, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WakeMark {
    pub at_ms: u64,
    pub state: String,
    pub detail: String,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct TaskEntry {
    pub id: usize,
    pub task: String,
}

/// One open project as the frontend needs it to build a tab + one xterm per
/// restored session.
#[derive(Clone, Serialize)]
pub struct BootstrapInfo {
    pub handle: ProjectHandle,
    pub project_dir: String,
    pub project_name: String,
    pub sessions: Vec<SessionInfo>,
    /// Index into `sessions` of the initially focused instance.
    pub active: usize,
}

/// What `bootstrap` returns (and `projects-changed` carries): every open project
/// plus which one is active. Replaces the single-project startup payload.
#[derive(Clone, Serialize)]
pub struct WorkspaceInfo {
    pub projects: Vec<BootstrapInfo>,
    pub active: Option<ProjectHandle>,
    /// The geometry **every** PTY in the workspace currently has. The frontend
    /// must build each xterm at exactly this size *before* attaching its channel:
    /// a terminal fed bytes that were rendered for a different size is corrupted
    /// permanently, not transiently — see `terminals.ts::create`.
    pub cols: u16,
    pub rows: u16,
    /// The remote desktop driving that geometry, by name, or `None` when this
    /// window does (`Workspace::geometry_owner`).
    pub geometry_owner: Option<String>,
}

/// Result of the startup `claude_status` probe: whether the user's `claude` CLI
/// was found, and the `PATH` we looked along (shown in the error so the user can
/// see what we searched).
#[derive(Clone, Serialize)]
pub struct ClaudeStatus {
    pub found: bool,
    pub path: Option<String>,
    pub searched_path: String,
}

/// `agent_status`: the same probe for each agent CLI.
#[derive(Clone, Serialize)]
pub struct AgentStatus {
    pub claude: ClaudeStatus,
    pub codex: ClaudeStatus,
}

/// `codex-wake` event payload: type `line` into codex#`id`'s box if it is
/// empty, and answer with `wake_typed` (`wake.rs`).
#[derive(Clone, Serialize)]
pub struct CodexWake {
    pub handle: ProjectHandle,
    pub id: usize,
    pub line: String,
}

/// `save-progress` event payload (⌘S, `saves.rs`). `state` is one of
/// `writing` / `checking` / `fixing` (in flight), `done` (`detail` = the path
/// written) or `error` (`detail` = the reason).
#[derive(Clone, Serialize)]
pub struct SaveProgress {
    pub handle: ProjectHandle,
    pub id: usize,
    pub state: String,
    pub detail: Option<String>,
    /// On `done`: the save's title, for the locked pane's card.
    pub title: Option<String>,
}

/// `hub-update` event payload, now scoped to the project it describes.
#[derive(Clone, Serialize)]
pub struct HubUpdate {
    pub handle: ProjectHandle,
    pub snapshot: HubSnapshot,
}

/// `sessions-changed` event payload, scoped to its project.
#[derive(Clone, Serialize)]
pub struct SessionsChanged {
    pub handle: ProjectHandle,
    pub sessions: Vec<SessionInfo>,
}

/// `session-exited` event payload, scoped to its project.
#[derive(Clone, Serialize)]
pub struct SessionExited {
    pub handle: ProjectHandle,
    pub id: usize,
}
