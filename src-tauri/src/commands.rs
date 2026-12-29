//! The `#[tauri::command]` surface the Svelte frontend invokes. Thin wrappers over
//! the `Workspace`; all mutation goes through the `AppState` mutex. Every
//! session-scoped command carries a `project_handle` (JS `projectHandle`) so
//! per-project instance ids (each project numbers 1,2,3…) never collide.

use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, State};

use crate::project;
use crate::snapshot::{
    AgentStatus, BootstrapInfo, ClaudeStatus, HubSnapshot, ProjectHandle, SessionInfo, WorkspaceInfo,
};
use mulpex_core::agent::Agent;
use crate::roles::Settings;
use crate::state::{AppState, Core};

/// Every open project + the active handle, for the frontend's initial paint.
/// Projects are already restored (spawned) during app `setup`. Replaces
/// `current_project`.
#[tauri::command]
pub fn bootstrap(state: State<AppState>) -> WorkspaceInfo {
    state.ws.lock().unwrap().workspace_info()
}

/// Recent project dirs, most-recent first.
#[tauri::command]
pub fn list_recent_projects() -> Vec<String> {
    project::list_recent()
}

/// Whether the user's `claude` CLI could be located, and where.
///
/// The frontend calls this on startup: without it, a missing `claude` surfaces
/// only as every `open_project` failing, which used to look like the app simply
/// ignoring the click. See `claude_bin` for why a GUI launch can miss a `claude`
/// that works fine in the user's terminal.
#[tauri::command]
pub fn claude_status() -> ClaudeStatus {
    cli_status(Agent::Claude)
}

/// `claude_status` for both agent CLIs. `claude_status` stays for remote hosts
/// that predate this.
#[tauri::command]
pub fn agent_status() -> AgentStatus {
    AgentStatus { claude: cli_status(Agent::Claude), codex: cli_status(Agent::Codex) }
}

fn cli_status(agent: Agent) -> ClaudeStatus {
    ClaudeStatus {
        found: crate::claude_bin::resolve(agent).is_some(),
        path: crate::claude_bin::resolve(agent).map(|p| p.to_string_lossy().into_owned()),
        searched_path: crate::claude_bin::merged_path().to_string(),
    }
}

/// `agent` from the frontend: `"claude"` / `"codex"`, missing means claude.
pub(crate) fn parse_agent(agent: Option<&str>) -> Result<Agent, String> {
    match agent {
        None => Ok(Agent::Claude),
        Some(a) => Agent::parse(a).ok_or_else(|| format!("unknown agent {a:?}")),
    }
}

/// Open `path` as a project (or re-activate it if already open), record it in
/// recents + the open-set, and return its session list to build xterms for. Emits
/// `projects-changed` so the tab bar updates.
#[tauri::command]
pub fn open_project(
    state: State<AppState>,
    app: AppHandle,
    path: String,
) -> Result<BootstrapInfo, String> {
    let mut ws = state.ws.lock().unwrap();
    let (handle, _newly) = ws
        .open_or_focus(&path, &state.helper_path)
        .map_err(|e| e.to_string())?;
    let info = ws.project(handle).unwrap().bootstrap_info();
    ws.persist_open();
    let wsinfo = ws.workspace_info();
    drop(ws);
    project::add_recent(&path);
    let _ = app.emit("projects-changed", wsinfo);
    Ok(info)
}

/// Close a project: kill its sessions, remove its scratch dir, drop it from the
/// open-set, and re-pick the active project. Emits `projects-changed` and returns
/// the new workspace.
#[tauri::command]
pub fn close_project(
    state: State<AppState>,
    app: AppHandle,
    project_handle: ProjectHandle,
) -> WorkspaceInfo {
    let mut ws = state.ws.lock().unwrap();
    ws.close_project(project_handle);
    ws.persist_open();
    let wsinfo = ws.workspace_info();
    drop(ws);
    let _ = app.emit("projects-changed", wsinfo.clone());
    wsinfo
}

/// Make `project_handle` the active project (tab click / ⌘P / project cycling).
#[tauri::command]
pub fn switch_project(state: State<AppState>, project_handle: ProjectHandle) {
    let mut ws = state.ws.lock().unwrap();
    if ws.project(project_handle).is_some() {
        ws.active = Some(project_handle);
    }
}

/// Commit a new tab order after the user drags a project tab. `handles` is the
/// full left-to-right order; the backend is the source of truth for persistence,
/// so this also rewrites `open.txt` (see `Workspace::reorder_projects`).
///
/// Emits `projects-changed` like open/close do: a remote desktop can reorder
/// this Mulpex's tabs too (`remote/rpc.rs`), and this window has to follow.
#[tauri::command]
pub fn reorder_projects(state: State<AppState>, app: AppHandle, handles: Vec<ProjectHandle>) {
    let wsinfo = {
        let mut ws = state.ws.lock().unwrap();
        ws.reorder_projects(&handles);
        ws.workspace_info()
    };
    let _ = app.emit("projects-changed", wsinfo);
}

/// Bind a session's frontend terminal channel: rebuild its pane from the last
/// serialized screen and the ring, then stream live PTY bytes (base64) to
/// xterm. Called every time the pane gets an xterm; `gen` numbers the attaches
/// (`pty::Pane::gen`).
#[tauri::command]
pub fn attach_session(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    channel: Channel<String>,
    gen: u64,
) {
    if let Some(core) = state.ws.lock().unwrap().project_mut(project_handle) {
        if let Some(session) = core.session_mut(id) {
            session.attach(channel, gen);
        }
    }
}

/// The pane's xterm was dropped (it left the few that stay live): keep its
/// screen and stop streaming. `snapshot` is `None` when it could not be
/// serialized — the previous one then stays.
#[tauri::command]
pub fn detach_session(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    gen: u64,
    snapshot: Option<crate::pty::Snapshot>,
) {
    if let Some(session) = state.ws.lock().unwrap().project_mut(project_handle).and_then(|c| c.session_mut(id)) {
        session.detach(gen, snapshot);
    }
}

/// This page just loaded and holds no xterm; its attaches count from `gen`.
#[tauri::command]
pub fn panes_reset(state: State<AppState>, gen: u64) {
    for core in &state.ws.lock().unwrap().projects {
        for s in &core.sessions {
            s.reset_pane(gen);
        }
    }
}

/// The window's answer to a `typing-check` event: whether the row's own input
/// box is on screen (`typing.rs`).
#[tauri::command]
pub fn typing_checked(state: State<AppState>, project_handle: ProjectHandle, id: usize, prompt_open: bool) {
    let stuck = {
        let ws = state.ws.lock().unwrap();
        let Some(s) = ws.project(project_handle).and_then(|c| c.sessions.iter().find(|s| s.id == id)) else { return };
        s.typing_checked(prompt_open).then(|| (format!("ignoring: {} #{id}, {}", s.kind.word(), s.typing_facts()), s.child_pid()))
    };
    if let Some((head, pid)) = stuck {
        crate::typing::report(&head, pid);
    }
}

/// Typing into a remote row went wrong on this side of the link: keep the facts
/// beside the host's own reports. Never what was typed.
#[tauri::command]
pub fn input_report(text: String) {
    crate::typing::report(&text.chars().take(2000).collect::<String>(), None);
}

/// Terminals with nothing running in them, in every project (`idle.rs`).
#[tauri::command]
pub async fn idle_terminals(app: AppHandle) -> Result<Vec<crate::idle::IdleTerminal>, String> {
    tauri::async_runtime::spawn_blocking(move || crate::idle::list(&app)).await.map_err(|e| e.to_string())
}

/// Close those of them the user ticked; answers which were left open, and why.
#[tauri::command]
pub async fn close_idle_terminals(
    app: AppHandle,
    targets: Vec<crate::idle::IdleTarget>,
) -> Result<Vec<crate::idle::Skipped>, String> {
    tauri::async_runtime::spawn_blocking(move || crate::idle::close(&app, &targets)).await.map_err(|e| e.to_string())
}

/// Spawn a fresh agent instance in the given project and return its info: a
/// claude (⌘T, `agent` missing) or a codex (⌘⌥T, `agent: "codex"`).
#[tauri::command]
pub fn create_session(
    state: State<AppState>,
    project_handle: ProjectHandle,
    agent: Option<String>,
) -> Result<SessionInfo, String> {
    let agent = parse_agent(agent.as_deref())?;
    let mut ws = state.ws.lock().unwrap();
    let core = ws.project_mut(project_handle).ok_or("no such project")?;
    core.spawn_agent(agent).map_err(|e| e.to_string())
}

/// The frontend's answer to a `codex-wake` event: it typed the wake line into
/// codex#`id`'s empty box (`ok`), or refused and says why (a draft was there).
#[tauri::command]
pub fn wake_typed(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    ok: bool,
    reason: String,
) {
    if let Some(core) = state.ws.lock().unwrap().project_mut(project_handle) {
        core.wake_typed(id, ok, &reason);
    }
}

/// Open a plain shell terminal (⌘⇧T) in the given project and focus it.
#[tauri::command]
pub fn create_terminal(
    state: State<AppState>,
    project_handle: ProjectHandle,
) -> Result<SessionInfo, String> {
    let mut ws = state.ws.lock().unwrap();
    let core = ws.project_mut(project_handle).ok_or("no such project")?;
    core.spawn_terminal(None, None, true).map_err(|e| e.to_string())
}

/// Close a session (⌘W) — kills its process group and reaps. Works for both
/// kinds; for a terminal this is also what removes an already-exited row.
#[tauri::command]
pub fn close_session(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
) -> Result<(), String> {
    // A row ⌘S holds stays until its save ends: the result shows there.
    if crate::handoff_doc::is_running(project_handle, id) {
        return Err(format!("claude#{id} is being handed off — wait for it to finish"));
    }
    if let Some(core) = state.ws.lock().unwrap().project_mut(project_handle) {
        core.close(id);
    }
    Ok(())
}

/// ⌘⌥W: ask one instance to check it can be closed, then close itself or say
/// why not (`Core::wrap_up`).
#[tauri::command]
pub fn wrap_up(state: State<AppState>, project_handle: ProjectHandle, id: usize) -> Result<(), String> {
    let ws = state.ws.lock().unwrap();
    ws.project(project_handle).ok_or("no such project")?.wrap_up(id)
}

/// Restart one claude in place (⌘⇧R): kill it and relaunch on the same row with
/// `--resume`, so it re-reads its environment (a rotated auth token, a newly
/// installed skill) without the user losing the conversation, the instance number
/// or its undelivered mail. Refuses — killing nothing — when that instance has no
/// transcript to resume yet; the frontend shows the reason.
///
/// Emits `session-restarted`: whichever window asked (this one, or a remote
/// desktop through `remote/rpc.rs`), every frontend holding an xterm for the
/// row rebinds it to the new PTY from that one event.
#[tauri::command]
pub fn restart_session(
    state: State<AppState>,
    app: AppHandle,
    project_handle: ProjectHandle,
    id: usize,
) -> Result<(), String> {
    {
        let mut ws = state.ws.lock().unwrap();
        let core = ws.project_mut(project_handle).ok_or("no such project")?;
        core.restart_instance(id).map_err(|e| e.to_string())?;
    }
    let _ = app.emit("session-restarted", crate::snapshot::SessionExited { handle: project_handle, id });
    Ok(())
}

/// Commit a new sidebar order after the user drags a session row. `ids` is the
/// full top-to-bottom order within that project; the backend is the source of
/// truth for persistence, so this also rewrites the session store (see
/// `Core::reorder_sessions`).
#[tauri::command]
pub fn reorder_sessions(state: State<AppState>, project_handle: ProjectHandle, ids: Vec<usize>) {
    if let Some(core) = state.ws.lock().unwrap().project_mut(project_handle) {
        core.reorder_sessions(&ids);
    }
}

/// Drag-to-nest: move a claude (with its family) under another claude, or to the
/// top level with `parent: None`, committing the sidebar order `ids` with it
/// (`Core::reparent`). Refused for terminals and for cycles.
#[tauri::command]
pub fn reparent_session(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    parent: Option<usize>,
    ids: Vec<usize>,
) -> bool {
    match state.ws.lock().unwrap().project_mut(project_handle) {
        Some(core) => core.reparent(id, parent, &ids),
        None => false,
    }
}

/// Rename an instance (⌘R). Empty name clears it (auto task line returns).
#[tauri::command]
pub fn rename_session(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    name: String,
) {
    if let Some(core) = state.ws.lock().unwrap().project_mut(project_handle) {
        core.rename(id, &name);
    }
}

/// Keep open: stop the countdown of a claude that closed itself.
#[tauri::command]
pub fn cancel_self_close(state: State<AppState>, project_handle: ProjectHandle, id: usize) {
    if let Some(core) = state.ws.lock().unwrap().project_mut(project_handle) {
        core.cancel_self_close(id);
    }
}

/// ⌘⇧K: set or clear a claude's compact-request phase (`lib/compact.ts`).
#[tauri::command]
pub fn set_compact_phase(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    phase: Option<String>,
) {
    if let Some(core) = state.ws.lock().unwrap().project(project_handle) {
        core.set_compact_phase(id, phase.as_deref());
    }
}

/// ⌘⇧K could not type into the instance's box: clear the phase and tell the
/// instance, which stopped at a checkpoint, to carry on (`lib/compact.ts`).
/// `compacted`: the compaction did happen, and only the resume prompt is left.
#[tauri::command]
pub fn compact_give_up(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    compacted: bool,
    reason: String,
) {
    if let Some(core) = state.ws.lock().unwrap().project(project_handle) {
        core.give_up_compact(id, compacted, &reason);
    }
}

/// The project's saved ⌘⇧P pins, by instance id (`pins.rs`).
#[tauri::command]
pub fn get_pins(
    state: State<AppState>,
    project_handle: ProjectHandle,
) -> std::collections::BTreeMap<usize, serde_json::Value> {
    match state.ws.lock().unwrap().project(project_handle) {
        Some(core) => core.pin_store().load(),
        None => Default::default(),
    }
}

/// Save (`Some`, the whole list) or remove (`None`) one instance's pins.
///
/// Emits `pins-changed`, so a pin added from a remote desktop reaches this
/// window's panel (and the other way round).
#[tauri::command]
pub fn set_pin(
    state: State<AppState>,
    app: AppHandle,
    project_handle: ProjectHandle,
    id: usize,
    pin: Option<serde_json::Value>,
) {
    if let Some(core) = state.ws.lock().unwrap().project(project_handle) {
        core.pin_store().set(id, pin);
    }
    let _ = app.emit("pins-changed", crate::snapshot::SessionExited { handle: project_handle, id });
}

/// The project's Docs & Sheets store, taken out from under the workspace lock:
/// most of what is done with it waits on the network.
fn docs_of(state: &State<AppState>, handle: ProjectHandle) -> Result<std::sync::Arc<crate::docs::DocStore>, String> {
    let ws = state.ws.lock().unwrap();
    ws.project(handle).map(|c| c.docs.clone()).ok_or_else(|| "that project is closed".into())
}

/// The project's Docs & Sheets (`docs.rs`): `{pages}`, or null.
#[tauri::command]
pub fn docs_get(state: State<AppState>, project_handle: ProjectHandle) -> serde_json::Value {
    docs_of(&state, project_handle).map(|d| d.view()).unwrap_or(serde_json::Value::Null)
}

/// Make a page and list it. `docs-changed` follows from the poll loop.
#[tauri::command(async)]
pub fn docs_create(
    state: State<AppState>,
    project_handle: ProjectHandle,
    kind: String,
    name: String,
) -> Result<crate::docs::Page, String> {
    let kind = mulpex_core::doclink::Kind::from_word(&kind).ok_or("kind must be doc or sheet")?;
    docs_of(&state, project_handle)?.create(kind, &name, None, "you")
}

/// List a page by its link, once the service confirms it is there.
#[tauri::command(async)]
pub fn docs_add(state: State<AppState>, project_handle: ProjectHandle, url: String) -> Result<crate::docs::Page, String> {
    docs_of(&state, project_handle)?.add(&url, "you", crate::docs::Via::User)
}

/// Hide a page (`removed`), or bring it back. The page stays online.
#[tauri::command]
pub fn docs_remove(state: State<AppState>, project_handle: ProjectHandle, url: String, removed: bool) -> Result<(), String> {
    docs_of(&state, project_handle)?.set_removed(&url, removed);
    Ok(())
}

/// Delete a removed page from the service itself, for everyone.
#[tauri::command(async)]
pub fn docs_delete(state: State<AppState>, project_handle: ProjectHandle, url: String) -> Result<(), String> {
    docs_of(&state, project_handle)?.delete(&url)
}

/// Re-read the pages' names; the store limits how often it really asks.
#[tauri::command(async)]
pub fn docs_refresh(state: State<AppState>, project_handle: ProjectHandle) -> Result<(), String> {
    docs_of(&state, project_handle)?.refresh();
    Ok(())
}

/// Run `f` on the project's `Core`, under the workspace lock.
fn on_core<T>(
    state: &State<AppState>,
    handle: ProjectHandle,
    f: impl FnOnce(&mut crate::state::Core) -> Result<T, String>,
) -> Result<T, String> {
    f(state.ws.lock().unwrap().project_mut(handle).ok_or("that project is closed")?)
}

/// The project's roles and role drafts (`roles.rs`); null when it is closed.
/// `roles-changed` follows any change from the poll loop.
#[tauri::command]
pub fn roles_get(state: State<AppState>, project_handle: ProjectHandle) -> serde_json::Value {
    on_core(&state, project_handle, |c| Ok(c.roles_view())).unwrap_or(serde_json::Value::Null)
}

/// One role or draft: its files, and what changed since the user last looked.
#[tauri::command]
pub fn role_read(state: State<AppState>, project_handle: ProjectHandle, slug: String) -> Result<serde_json::Value, String> {
    on_core(&state, project_handle, |c| c.role_detail(&slug))
}

/// "Make this a role…": the claude on `id` drafts its own job. Returns the slug.
#[tauri::command]
pub fn role_from_row(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    name: String,
    words: String,
    settings: Settings,
) -> Result<String, String> {
    on_core(&state, project_handle, |c| c.role_from_row(id, &name, &words, settings))
}

/// New role: a fresh claude asks what it needs and drafts it.
#[tauri::command]
pub fn role_new(
    state: State<AppState>,
    project_handle: ProjectHandle,
    name: String,
    words: String,
    settings: Settings,
) -> Result<SessionInfo, String> {
    on_core(&state, project_handle, |c| c.role_new(&name, &words, settings))
}

/// Create the role a draft holds: `{id, held, ignored}`.
#[tauri::command]
pub fn role_create(
    state: State<AppState>,
    project_handle: ProjectHandle,
    slug: String,
    name: String,
    desc: String,
    settings: Settings,
    take: bool,
) -> Result<serde_json::Value, String> {
    on_core(&state, project_handle, |c| c.role_create(&slug, &name, &desc, settings, take))
}

/// Send a draft back to the claude that wrote it.
#[tauri::command]
pub fn role_ask_changes(state: State<AppState>, project_handle: ProjectHandle, slug: String, text: String) -> Result<(), String> {
    on_core(&state, project_handle, |c| c.role_ask_changes(&slug, &text))
}

#[tauri::command]
pub fn role_discard(state: State<AppState>, project_handle: ProjectHandle, slug: String) -> Result<(), String> {
    on_core(&state, project_handle, |c| c.role_discard(&slug))
}

/// Put a fresh claude on an empty role. `anyway`: the user was asked about
/// another computer running it.
#[tauri::command]
pub fn role_start(state: State<AppState>, project_handle: ProjectHandle, slug: String, anyway: bool) -> Result<SessionInfo, String> {
    on_core(&state, project_handle, |c| c.role_start(&slug, anyway, true))
}

/// `action`: `start` (save the notes first), `now`, `cancel`.
#[tauri::command]
pub fn role_handover(state: State<AppState>, project_handle: ProjectHandle, slug: String, action: String) -> Result<(), String> {
    on_core(&state, project_handle, |c| c.role_handover(&slug, &action))
}

#[tauri::command]
pub fn role_settings(
    state: State<AppState>,
    project_handle: ProjectHandle,
    slug: String,
    name: String,
    desc: String,
    settings: Settings,
) -> Result<(), String> {
    on_core(&state, project_handle, |c| c.role_settings(&slug, &name, &desc, settings))
}

/// The user has seen the role's changes (OK).
#[tauri::command]
pub fn role_seen(state: State<AppState>, project_handle: ProjectHandle, slug: String) -> Result<(), String> {
    on_core(&state, project_handle, |c| c.role_seen(&slug))
}

/// Put one file of the role back as the user last saw it.
#[tauri::command]
pub fn role_undo(state: State<AppState>, project_handle: ProjectHandle, slug: String, path: String) -> Result<(), String> {
    on_core(&state, project_handle, |c| c.role_undo(&slug, &path))
}

#[tauri::command]
pub fn role_delete(state: State<AppState>, project_handle: ProjectHandle, slug: String) -> Result<(), String> {
    on_core(&state, project_handle, |c| c.role_delete(&slug))
}

/// The project's Board (`board.rs`), plus `sending`: the claudes a message
/// is waiting for.
#[tauri::command]
pub fn board_get(state: State<AppState>, project_handle: ProjectHandle) -> serde_json::Value {
    match state.ws.lock().unwrap().project(project_handle) {
        Some(core) => core.board_view(),
        None => serde_json::Value::Null,
    }
}

/// One page of the Board's archive (`board_get` leaves archived cards out).
#[tauri::command]
pub fn board_archived(state: State<AppState>, project_handle: ProjectHandle, offset: usize, limit: usize) -> serde_json::Value {
    match state.ws.lock().unwrap().project(project_handle) {
        Some(core) => core.board_archived(offset, limit),
        None => serde_json::Value::Null,
    }
}

/// Every open async question in the project (`mulpex_core::questions`).
/// `questions-changed` follows any change from the poll loop.
#[tauri::command]
pub fn questions_get(state: State<AppState>, project_handle: ProjectHandle) -> serde_json::Value {
    match state.ws.lock().unwrap().project(project_handle) {
        Some(core) => core.questions_view(),
        None => serde_json::Value::Array(vec![]),
    }
}

/// Submit a card: `answers` is index-aligned with its questions, each
/// `{picks: [labels], other?: text, notes?: text}`.
#[tauri::command]
pub fn question_answer(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    qid: String,
    rev: u32,
    answers: Vec<serde_json::Value>,
) -> Result<(), String> {
    match state.ws.lock().unwrap().project(project_handle) {
        Some(core) => core.question_answer(id, &qid, rev, &answers),
        None => Err("that project is closed".into()),
    }
}

/// Close a card unanswered; the claude is told to use its own judgment.
#[tauri::command]
pub fn question_dismiss(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    qid: String,
) -> Result<(), String> {
    match state.ws.lock().unwrap().project(project_handle) {
        Some(core) => core.question_dismiss(id, &qid),
        None => Err("that project is closed".into()),
    }
}

/// The user's edit to the board. Returns the board as it now stands;
/// `board-changed` follows from the poll loop, which is what reaches a remote
/// desktop and the phone.
#[tauri::command]
pub fn board_edit(
    state: State<AppState>,
    project_handle: ProjectHandle,
    edit: crate::board::BoardEdit,
) -> Result<serde_json::Value, String> {
    match state.ws.lock().unwrap().project_mut(project_handle) {
        Some(core) => core.board_edit(edit),
        None => Err("that project is closed".into()),
    }
}

/// Store a pasted image for a card or comment, in base64 chunks (a whole 10 MB
/// image would not fit one relay frame from a remote desktop). The first call
/// has no `upload`; each reply names it; the call with `done` returns the id.
#[tauri::command]
pub fn board_image_put(
    state: State<AppState>,
    project_handle: ProjectHandle,
    data: String,
    upload: Option<String>,
    done: bool,
) -> Result<serde_json::Value, String> {
    match state.ws.lock().unwrap().project(project_handle) {
        Some(core) => core.board.put_chunk(upload.as_deref(), &data, done),
        None => Err("that project is closed".into()),
    }
}

/// Copy image files (picked, dropped, or uploaded to this host) into the
/// board's store; returns their ids, all or nothing.
#[tauri::command]
pub fn board_image_import(
    state: State<AppState>,
    project_handle: ProjectHandle,
    paths: Vec<String>,
) -> Result<Vec<String>, String> {
    if paths.len() > crate::board::MAX_IMAGES {
        return Err(format!("at most {} images at once", crate::board::MAX_IMAGES));
    }
    match state.ws.lock().unwrap().project(project_handle) {
        Some(core) => paths.iter().map(|p| core.board.import_image(p)).collect(),
        None => Err("that project is closed".into()),
    }
}

/// Part of one stored image, base64, from byte `offset` — `{data, total}`;
/// the caller asks again until it has `total` bytes.
#[tauri::command]
pub fn board_image_get(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: String,
    offset: Option<usize>,
) -> Result<serde_json::Value, String> {
    match state.ws.lock().unwrap().project(project_handle) {
        Some(core) => core.board.get_chunk(&id, offset.unwrap_or(0)),
        None => Err("that project is closed".into()),
    }
}

/// Mute or unmute a session (⌘M / the sidebar's 🔇). Presentation only — the
/// instance is untouched; only how the sidebar and tab badges treat it changes.
#[tauri::command]
pub fn set_session_muted(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    muted: bool,
) {
    if let Some(core) = state.ws.lock().unwrap().project_mut(project_handle) {
        core.set_muted(id, muted);
    }
}

/// Fold or unfold a row's `hub_spawn` family in the sidebar; persisted.
#[tauri::command]
pub fn set_session_collapsed(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    collapsed: bool,
) {
    if let Some(core) = state.ws.lock().unwrap().project_mut(project_handle) {
        core.set_collapsed(id, collapsed);
    }
}

/// Set or clear a row's auto-compact rule (context menu); persisted, and the
/// orchestrator is told. False if nothing changed.
#[tauri::command]
pub fn set_auto_compact(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    pct: Option<u8>,
) -> bool {
    match state.ws.lock().unwrap().project_mut(project_handle) {
        Some(core) => core.set_auto_compact(id, pct),
        None => false,
    }
}

/// Sync the "Mute Session" menu tick to the focused session's state. Called by
/// the frontend whenever focus or the flag moves — the menu has no view of which
/// session is active, so the tick has to be pushed to it.
#[tauri::command]
pub fn set_mute_menu_checked(app: AppHandle, checked: bool) {
    crate::menu::set_mute_checked(&app, checked);
}

/// Forward raw bytes to a session's PTY (from xterm `onData`), or say why
/// nobody received them.
#[tauri::command]
pub fn send_bytes(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    data: Vec<u8>,
) -> Result<(), String> {
    let mut ws = state.ws.lock().unwrap();
    let session = ws.project_mut(project_handle).and_then(|c| c.session_mut(id)).ok_or("this row is gone")?;
    session.send(&data).map(|_| ())
}

/// Resize **every** session in **every** open project to the center pane's
/// geometry, and record it as the size later spawns start at.
///
/// One call for the whole workspace, not one per project: all PTYs share a single
/// size, and the frontend builds every xterm at that same size, so the two must
/// be updated together or not at all. A project left at the old size would spawn
/// its next session there and hand the frontend a PTY whose emulator is a
/// different shape — which corrupts the session permanently, not transiently
/// (see `WorkspaceInfo::cols`).
///
/// Ignored while a remote desktop holds the geometry lease (`Workspace::
/// geometry_owner`): it is driving every PTY at its own window's size, and this
/// window shows those panes at that size until the user takes it back.
#[tauri::command]
pub fn resize_terminals(state: State<AppState>, cols: u16, rows: u16) {
    let mut ws = state.ws.lock().unwrap();
    if ws.geometry_owner.is_none() {
        ws.resize_all(cols, rows);
    }
}

/// "Take back" on the banner a remote desktop's lease puts up: this window's
/// own size wins again (until the remote desktop claims it again — its window
/// regaining focus does). The frontend refits right after, which resizes.
#[tauri::command]
pub fn geometry_take_back(state: State<AppState>, app: AppHandle) {
    let geo = {
        let mut ws = state.ws.lock().unwrap();
        ws.geometry_owner = None;
        ws.geometry
    };
    emit_geometry(&app, geo, None);
}

/// Tell this window the PTYs' geometry and who drives it (`None`: itself).
pub fn emit_geometry(app: &AppHandle, geo: (u16, u16), owner: Option<String>) {
    let _ = app.emit(
        "geometry-changed",
        serde_json::json!({"cols": geo.0, "rows": geo.1, "owner": owner}),
    );
}

/// One folder's subfolders, for opening a project on this machine from a
/// remote desktop (it has no native folder dialog onto this disk). An empty
/// `path` means the home folder.
#[derive(serde::Serialize)]
pub struct DirListing {
    pub path: String,
    pub parent: Option<String>,
    pub dirs: Vec<String>,
}

#[tauri::command]
pub fn browse_dir(path: String) -> Result<DirListing, String> {
    let path = if path.trim().is_empty() {
        std::env::var("HOME").unwrap_or_else(|_| "/".into())
    } else {
        path
    };
    let dir = std::fs::canonicalize(&path).map_err(|e| format!("{path}: {e}"))?;
    let mut dirs: Vec<String> = std::fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().to_str().map(String::from))
        .filter(|n| !n.starts_with('.'))
        .collect();
    dirs.sort_by_key(|n| n.to_lowercase());
    Ok(DirListing {
        parent: dir.parent().map(|p| p.display().to_string()),
        path: dir.display().to_string(),
        dirs,
    })
}

/// Make the folder `name` inside `path`, for the same picker; returns the new
/// folder's own listing, so the picker can step into it. `name` is one folder,
/// never a path, and one that exists already is an error, not a success.
#[tauri::command]
pub fn make_dir(path: String, name: String) -> Result<DirListing, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Type a name for the folder.".into());
    }
    if name == "." || name == ".." || name.contains(['/', '\0']) {
        return Err(format!("\"{name}\" can't be a folder name."));
    }
    let dir = std::path::Path::new(&path).join(name);
    std::fs::create_dir(&dir).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => format!("\"{name}\" already exists here."),
        _ => format!("{}: {e}", dir.display()),
    })?;
    browse_dir(dir.display().to_string())
}

#[cfg(test)]
mod make_dir_tests {
    use super::make_dir;

    #[test]
    fn makes_one_folder_and_lists_it() {
        let root = std::env::temp_dir().join(format!("mulpex-mkdir-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let at = root.display().to_string();

        let made = make_dir(at.clone(), " משחק new ".into()).unwrap();
        assert!(made.path.ends_with("/משחק new") && made.dirs.is_empty());
        assert!(root.join("משחק new").is_dir());
        assert!(make_dir(at.clone(), "משחק new".into()).is_err(), "already there");
        for bad in ["", "  ", ".", "..", "a/b", "/tmp/x", "../x"] {
            assert!(make_dir(at.clone(), bad.into()).is_err(), "{bad:?}");
        }
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        std::fs::remove_dir_all(&root).unwrap();
    }
}

/// The frontend's answer to a `host-serialize` (`remote/desktop.rs`): one
/// xterm's screen and scrollback, serialized at stream offset `offset`.
#[tauri::command]
pub fn remote_snapshot_reply(rid: String, data: Option<String>, offset: u64, cols: u16, rows: u16) {
    crate::remote::snapshot_reply(&rid, data, offset, cols, rows);
}

/// Set the focused instance (⌘1–9 / ⌘[ ⌘] / sidebar click); also makes its project
/// active.
#[tauri::command]
pub fn focus_session(state: State<AppState>, project_handle: ProjectHandle, id: usize) {
    let mut ws = state.ws.lock().unwrap();
    if ws.project(project_handle).is_some() {
        ws.active = Some(project_handle);
        if let Some(core) = ws.project_mut(project_handle) {
            core.set_active(id);
        }
    }
}

/// Relaunch Mulpex — the second half of applying an update, called once the
/// updater has swapped the bundle on disk.
///
/// This deliberately does NOT use `@tauri-apps/plugin-process`'s `relaunch`: we
/// need the restart to run our teardown, which only happens if the restart fires
/// `RunEvent::ExitRequested`/`Exit` on the way out. That routes through `lib.rs`'s
/// handler, so every project's `claude` process group is killed and the scratch
/// root removed before the new binary starts — without it an update would orphan
/// process groups and leak a scratch dir on every single release.
///
/// `request_restart`, NOT `restart`: `AppHandle::restart` documents that when it
/// is called *on the main thread* it "cannot guarantee the delivery of those
/// events, so we skip them" and re-execs immediately — which would silently skip
/// teardown. Whether a command body lands on the main thread is Tauri's
/// scheduling choice, not ours (measured today: it does not, and the events do
/// fire), so relying on it would be a latent bug one runtime update away.
/// `request_restart` always goes through `request_exit(RESTART_EXIT_CODE)`.
///
/// `detach`: keep every claude and terminal running through the restart (an
/// update the running PTY daemon survives — `ptyd::restart_detached`). Without
/// it this is a quit and a relaunch, as it always was.
#[tauri::command]
pub fn restart_app(app: AppHandle, detach: Option<bool>) {
    if detach.unwrap_or(false) {
        crate::ptyd::restart_detached(app)
    } else {
        app.request_restart()
    }
}

/// The frontend's pane snapshots for a detached restart (`ptyd-snapshot`).
#[tauri::command]
pub fn save_snapshots(state: State<AppState>, snapshots: Vec<crate::ptyd::PaneSnapshot>) {
    let ws = state.ws.lock().unwrap();
    // Most rows have no xterm: their screens are the stored ones.
    for core in &ws.projects {
        for s in &core.sessions {
            if let Some(snap) = s.snapshot() {
                crate::ptyd::write_snapshot(&core.state_dir, s.id, &snap);
            }
        }
    }
    for s in &snapshots {
        if let Some(core) = ws.project(s.project_handle) {
            crate::ptyd::write_snapshot(&core.state_dir, s.id, &s.snap);
        }
    }
    crate::ptyd::snapshots_saved();
}

/// Whether installing a release keeps every session running: its
/// `latest.json` says which daemon protocols the new app drives.
#[tauri::command]
pub fn update_survives(ptyd: Option<u32>, ptyd_min: Option<u32>) -> bool {
    crate::ptyd::update_survives(ptyd, ptyd_min)
}

/// Quit Mulpex — the end of ⌘⇧Q Checkpoint & Quit. `exit` goes through
/// `RunEvent::ExitRequested`/`Exit`, so teardown runs exactly as for ⌘Q.
#[tauri::command]
pub fn quit_app(app: AppHandle) {
    app.exit(0)
}

/// ⌘⇧D: every claude that can be asked, in every project.
#[tauri::command]
pub fn broadcast_targets(state: State<AppState>) -> Vec<crate::broadcast::Target> {
    state.ws.lock().unwrap().broadcast_targets()
}

/// ⌘⇧D: ask the picked claudes, replacing any earlier round. Returns its id.
#[tauri::command]
pub fn broadcast_send(
    state: State<AppState>,
    message: String,
    targets: Vec<crate::broadcast::Pick>,
) -> Result<String, String> {
    state.ws.lock().unwrap().broadcast_send(&message, &targets)
}

/// The current round, with every row re-checked, or `null` when none.
#[tauri::command]
pub fn broadcast_progress(state: State<AppState>) -> Option<crate::broadcast::RoundView> {
    state.ws.lock().unwrap().broadcast_progress()
}

/// Summarize the answers in so far; streams `broadcast-summary` events.
#[tauri::command]
pub fn broadcast_summarize(app: AppHandle, state: State<AppState>, req_id: String) -> Result<(), String> {
    let (_, prompt) = state.ws.lock().unwrap().broadcast_summary_prompt()?;
    crate::broadcast::summarize(app, req_id, prompt)
}

/// End the round: take back unread questions, refuse late answers.
#[tauri::command]
pub fn broadcast_cancel(state: State<AppState>) {
    state.ws.lock().unwrap().broadcast_cancel()
}

/// ⌘⇧Q: ask every live claude in every project to stop at a checkpoint.
#[tauri::command]
pub fn checkpoint_stop(state: State<AppState>, app: AppHandle) -> Vec<crate::checkpoint::Target> {
    let targets = state.ws.lock().unwrap().checkpoint_stop();
    crate::checkpoint::changed(&app, true);
    targets
}

/// Per claude asked to stop: alive, stop message still unread, listener up.
#[tauri::command]
pub fn checkpoint_progress(state: State<AppState>) -> Vec<crate::checkpoint::Progress> {
    state.ws.lock().unwrap().checkpoint_progress()
}

/// ⌘⇧Q's Cancel: take back unread stop messages, tell the rest to carry on.
#[tauri::command]
pub fn checkpoint_cancel(state: State<AppState>, app: AppHandle) {
    state.ws.lock().unwrap().checkpoint_cancel();
    crate::checkpoint::changed(&app, false);
}

/// Record who was asked to stop, right before quitting or restarting.
#[tauri::command]
pub fn checkpoint_commit(state: State<AppState>) -> Result<(), String> {
    state
        .ws
        .lock()
        .unwrap()
        .checkpoint_commit(false)
        .map_err(|e| e.to_string())
}

/// On launch: the claudes from the last checkpoint that are back.
#[tauri::command]
pub fn checkpoint_pending(state: State<AppState>) -> Vec<crate::checkpoint::Target> {
    state.ws.lock().unwrap().checkpoint_pending()
}

/// "Wake all": queue "Mulpex is back" for every checkpointed claude.
#[tauri::command]
pub fn checkpoint_wake(state: State<AppState>, app: AppHandle) -> usize {
    let n = state.ws.lock().unwrap().checkpoint_wake();
    crate::checkpoint::changed(&app, false);
    n
}

/// "Not now": forget the checkpoint.
#[tauri::command]
pub fn checkpoint_dismiss(app: AppHandle) {
    crate::checkpoint::dismiss();
    crate::checkpoint::changed(&app, false);
}

/// A project's current hub snapshot for the initial HubPanel paint (thereafter
/// pushed via the scoped `hub-update` event from the poll loop).
#[tauri::command]
pub fn get_hub_snapshot(
    state: State<AppState>,
    project_handle: ProjectHandle,
) -> Option<HubSnapshot> {
    state
        .ws
        .lock()
        .unwrap()
        .project(project_handle)
        .map(Core::hub_snapshot)
}

/// Why ⌘⌥S can't hand claude#`id` off right now (`Core::save_refusal`), or
/// null. Asked before the confirm, so the user isn't asked a question only to
/// be refused after answering it.
#[tauri::command]
pub fn save_check(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
) -> Option<String> {
    let ws = state.ws.lock().unwrap();
    match ws.project(project_handle) {
        Some(core) => core.save_refusal(id),
        None => Some("no such project".into()),
    }
}

/// ⌘S: copy claude#`id`'s conversation into the repo (`saves.rs`), named after
/// its row. Instant, and the claude keeps running; a second ⌘S updates the copy.
/// `description` is what [`describe_session`] said; without it an earlier save's stays.
#[tauri::command]
pub fn save_session(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    description: Option<crate::saves::Description>,
) -> Result<crate::saves::SavedSession, String> {
    let (dir, uuid, title, agent) = {
        let ws = state.ws.lock().unwrap();
        let core = ws.project(project_handle).ok_or("no such project")?;
        let s = core.sessions.iter().find(|s| s.id == id).ok_or(format!("#{id} is not open"))?;
        // A local coder's transcript is a claude's; it is saved the same way
        // and marked so ⌘L resumes it on the local model.
        let agent = match s.kind.agent() {
            Some(a @ (mulpex_core::agent::Agent::Claude | mulpex_core::agent::Agent::Local)) => a,
            Some(_) => return Err("saving a codex conversation isn't supported yet".into()),
            None => return Err(format!("term#{id} is a terminal — only a claude can be saved")),
        };
        let title = core.names.get(&id).cloned().unwrap_or_else(|| format!("{}#{id}", agent.word()));
        (core.project_dir.clone(), s.session_id.clone(), title, agent)
    };
    crate::saves::save(&dir, &uuid, &title, agent, description)
}

/// ⌘S's popup: Sonnet reads claude#`id`'s conversation, names and describes it
/// and says whether it is unfinished (`saves::describe`). Takes seconds, so it
/// runs off the main thread; [`cancel_describe`] with `req_id` stops it.
#[tauri::command]
pub async fn describe_session(
    app: AppHandle,
    project_handle: ProjectHandle,
    id: usize,
    req_id: String,
) -> Result<crate::saves::Description, String> {
    use tauri::Manager as _;
    tauri::async_runtime::spawn_blocking(move || {
        describe_session_blocking(&app.state::<AppState>(), project_handle, id, &req_id)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// [`describe_session`] on the caller's thread (a remote host's RPC thread).
pub fn describe_session_blocking(
    state: &AppState,
    project_handle: ProjectHandle,
    id: usize,
    req_id: &str,
) -> Result<crate::saves::Description, String> {
    let (dir, uuid, name) = {
        let ws = state.ws.lock().unwrap();
        let core = ws.project(project_handle).ok_or("no such project")?;
        let s = core.sessions.iter().find(|s| s.id == id).ok_or(format!("#{id} is not open"))?;
        match s.kind.agent() {
            Some(mulpex_core::agent::Agent::Claude | mulpex_core::agent::Agent::Local) => {}
            Some(_) => return Err("saving a codex conversation isn't supported yet".into()),
            None => return Err(format!("term#{id} is a terminal — only a claude can be saved")),
        }
        (core.project_dir.clone(), s.session_id.clone(), core.names.get(&id).cloned())
    };
    crate::saves::describe_as(req_id, &dir, &uuid, name)
}

/// The ⌘S popup closed before `req_id`'s [`describe_session`] answered.
/// Takes the project only so a remote one's reaches its own host.
#[tauri::command]
pub fn cancel_describe(project_handle: ProjectHandle, req_id: String) {
    let _ = project_handle;
    crate::saves::cancel_describe(&req_id);
}

/// ⌘⇧E Explain: the first `question` of claude#`id`'s side chat
/// (`explain.rs`), answered in a fresh fork that replaces the panel's last one. The
/// answer streams as `explain-progress` events tagged with the caller's `req_id`.
#[tauri::command]
pub fn explain_start(
    app: AppHandle,
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    req_id: String,
    question: String,
) -> Result<(), String> {
    let (dir, uuid) = {
        let ws = state.ws.lock().unwrap();
        let core = ws.project(project_handle).ok_or("no such project")?;
        core.explain_target(id)?
    };
    crate::explain::start(app, project_handle, id, req_id, dir, uuid, question)
}

/// A follow-up question in claude#`id`'s explain panel, answered by resuming
/// that panel's fork.
#[tauri::command]
pub fn explain_followup(
    app: AppHandle,
    project_handle: ProjectHandle,
    id: usize,
    req_id: String,
    question: String,
) -> Result<(), String> {
    crate::explain::followup(app, project_handle, id, req_id, question)
}

/// Explain's "Send to claude": the line to type for `text`. Short text comes
/// back as is; longer text is written to a private file and the line names it
/// (`explain::long_prompt_line`).
#[tauri::command]
pub fn explain_prompt_line(text: String) -> Result<String, String> {
    let text = text.trim().to_string();
    if text.len() <= crate::explain::MAX_TYPED {
        return Ok(text);
    }
    crate::explain::long_prompt_line(&text)
}

/// Claude#`id`'s explain panel closed (or its instance is gone): stop it and
/// delete its fork.
#[tauri::command]
pub fn explain_close(project_handle: ProjectHandle, id: usize) {
    crate::explain::discard(project_handle, id);
}

/// ⌘K: write a one-off secrets file for claude#`id` and return its path. The
/// frontend types the reference line itself (`App.svelte::sendSecretsRef`).
#[tauri::command]
pub fn secrets_create_ephemeral(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    rows: Vec<crate::secrets::SecretRow>,
) -> Result<String, String> {
    let (state_dir, _) = secrets_target(&state, project_handle, id)?;
    crate::secrets::create_ephemeral(&state_dir, id, &rows).map(|p| p.to_string_lossy().into_owned())
}

/// The scratch dir and project dir behind claude#`id`, refusing a terminal.
fn secrets_target(
    state: &State<AppState>,
    h: ProjectHandle,
    id: usize,
) -> Result<(std::path::PathBuf, String), String> {
    let ws = state.ws.lock().unwrap();
    let core = ws.project(h).ok_or("no such project")?;
    let s = core.sessions.iter().find(|s| s.id == id).ok_or(format!("claude#{id} is not open"))?;
    if s.is_shell() {
        return Err(format!("term#{id} is a terminal — secrets go to a claude"));
    }
    Ok((core.state_dir.clone(), core.project_dir.to_string_lossy().into_owned()))
}

/// ⌘K: the saved sets usable in this project — names and keys, never values.
#[tauri::command]
pub fn secrets_list(state: State<AppState>, project_handle: ProjectHandle) -> Vec<crate::secrets::SavedSet> {
    match project_dir(&state, project_handle) {
        Ok(dir) => crate::secrets::list_saved(&mulpex_core::mulpex_home(), &dir.to_string_lossy()),
        Err(_) => Vec::new(),
    }
}

/// ⌘K with "Save for reuse": save a new set and, if `send`, hand it to
/// claude#`id`. `project_only` limits it to this project. Returns the keys, for
/// the tag.
#[tauri::command]
pub fn secrets_save(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    name: String,
    project_only: bool,
    rows: Vec<crate::secrets::SecretRow>,
    send: bool,
) -> Result<Vec<String>, String> {
    let (state_dir, project) = secrets_target(&state, project_handle, id)?;
    let home = mulpex_core::mulpex_home();
    let tag = project_only.then_some(project.as_str());
    crate::secrets::save(&home, &name, tag, &rows)?;
    if !send {
        return Ok(Vec::new());
    }
    crate::secrets::attach(&home, &project, &state_dir, id, name.trim())
}

/// ⌘K ✎: a saved set's rows, values included, for the edit form.
#[tauri::command]
pub fn secrets_get(name: String) -> Result<crate::secrets::SavedDetail, String> {
    crate::secrets::get_saved(&mulpex_core::mulpex_home(), &name)
}

/// Mulpex ▸ System Text Replacements…: the saved settings.
#[tauri::command]
pub fn system_replace_get() -> crate::system_replace::Settings {
    crate::system_replace::settings()
}

/// System Text Replacements… Save. Used from the next claude launch on.
#[tauri::command]
pub fn system_replace_set(
    settings: crate::system_replace::Settings,
) -> Result<crate::system_replace::Settings, String> {
    crate::system_replace::set_settings(settings)
}

/// System Text Replacements…: per rule and agent, how many requests the
/// daemon's proxy has changed and when last, and which open rows it has a
/// captured prompt of (`system_replace_sent` has the text) — since the daemon
/// started. (A shape change here is a wire change, so a remote host updates
/// before its dialog is read.)
#[tauri::command]
pub fn system_replace_stats(state: State<AppState>) -> crate::system_replace::Stats {
    // The daemon first: nothing waits on it with the workspace locked.
    let mut s = crate::system_replace::Stats::read();
    let ws = state.ws.lock().unwrap();
    s.name_rows(ws.projects.iter().flat_map(|c| {
        c.sessions.iter().filter(|r| !r.session_id.is_empty()).filter_map(|r| {
            Some(crate::system_replace::Row {
                agent: r.kind.agent()?.word().to_string(),
                session: r.session_id.clone(),
                project: c.project_name.clone(),
                id: r.id,
                name: c.label_of(r.id),
            })
        })
    }));
    s
}

/// The system text one open row last sent through its rules, in full.
#[tauri::command(async)]
pub fn system_replace_sent(agent: String, session: String) -> Result<crate::system_replace::LastSent, String> {
    crate::system_replace::sent(&agent, &session)
}

/// "View system prompt": what a new `agent` in this project would send, caught
/// from a hidden one (`system_view.rs`). Takes a few seconds, no tokens.
#[tauri::command(async)]
pub fn system_replace_view(
    state: State<AppState>,
    project_handle: ProjectHandle,
    agent: String,
) -> Result<crate::system_replace::LastSent, String> {
    use mulpex_core::agent::Agent;
    let agent = [Agent::Claude, Agent::Codex].into_iter().find(|a| a.word() == agent).ok_or("no such agent")?;
    let dir = {
        let ws = state.ws.lock().unwrap();
        ws.project(project_handle).ok_or("no such project")?.project_dir.clone()
    };
    crate::system_view::view(agent, &dir, &state.helper_path)
}

/// Local Coder ▸ Connect…: what this Mulpex is connected to (host-scoped: a
/// remote host's tab asks that host). Never the key itself.
#[tauri::command]
pub fn local_coder_get() -> crate::local_coder::Status {
    crate::local_coder::status()
}

/// Local Coder ▸ Connect…: paste an invite code; checked with `/whoami`
/// before it is saved.
#[tauri::command(async)]
pub fn local_coder_connect(code: String) -> Result<crate::local_coder::Status, String> {
    crate::local_coder::connect(&code)
}

#[tauri::command]
pub fn local_coder_disconnect() -> Result<crate::local_coder::Status, String> {
    crate::local_coder::disconnect()
}

/// Whether the saved key still works (`false` only when the server refused it).
#[tauri::command(async)]
pub fn local_coder_verify() -> bool {
    crate::local_coder::verify()
}

/// Before ⌘⌥L: connected and the model serving, else the reason
/// (`local_coder::NOT_CONNECTED` makes the frontend open Connect…).
#[tauri::command(async)]
pub fn local_coder_ready() -> Result<(), String> {
    crate::local_coder::ready()
}

/// Local Coder ▸ Invite… (admin Mac only): mint a key, return its invite code.
#[tauri::command(async)]
pub fn local_coder_invite(label: String) -> Result<crate::local_coder::Invite, String> {
    crate::local_coder::invite(&label)
}

/// Local Coder ▸ Manage Keys… (admin Mac only): the server's key list.
#[tauri::command(async)]
pub fn local_coder_keys() -> Result<serde_json::Value, String> {
    crate::local_coder::list_keys()
}

#[tauri::command(async)]
pub fn local_coder_revoke(id: String) -> Result<(), String> {
    crate::local_coder::revoke(&id)
}

/// Mulpex ▸ Live Token…: this machine's Token Manager accounts, the one in
/// use, and its limits (`live_token.rs`). `async` so the call to Token Manager
/// (up to 8 s) runs off the main thread.
#[tauri::command(async)]
pub fn live_token_get() -> crate::live_token::Status {
    crate::live_token::status()
}

/// Live Token: move this machine to Token Manager account `id`. Every claude
/// uses it from its next request.
#[tauri::command(async)]
pub fn live_token_switch(id: String) -> Result<crate::live_token::Status, String> {
    crate::live_token::switch(&id)
}

/// ⌘K ✎ Save: replace a saved set's rows; `project_only` re-tags it to this project.
#[tauri::command]
pub fn secrets_update(
    state: State<AppState>,
    project_handle: ProjectHandle,
    name: String,
    project_only: bool,
    rows: Vec<crate::secrets::SecretRow>,
) -> Result<(), String> {
    let project = project_dir(&state, project_handle)?.to_string_lossy().into_owned();
    let tag = project_only.then_some(project.as_str());
    crate::secrets::update(&mulpex_core::mulpex_home(), &name, tag, &rows)
}

/// ⌘K 🗑: delete a saved set.
#[tauri::command]
pub fn secrets_delete(name: String) -> Result<(), String> {
    crate::secrets::delete(&mulpex_core::mulpex_home(), &name)
}

/// ⌘K: hand saved set `name` to claude#`id`. Returns its keys, for the tag.
#[tauri::command]
pub fn secrets_attach(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: usize,
    name: String,
) -> Result<Vec<String>, String> {
    let (state_dir, project) = secrets_target(&state, project_handle, id)?;
    crate::secrets::attach(&mulpex_core::mulpex_home(), &project, &state_dir, id, &name)
}

fn project_dir(state: &State<AppState>, h: ProjectHandle) -> Result<std::path::PathBuf, String> {
    let ws = state.ws.lock().unwrap();
    Ok(ws.project(h).ok_or("no such project")?.project_dir.clone())
}

/// The ⌘L list: the project repo's saved sessions, newest first, each marked
/// with the row already running it, if any.
#[tauri::command]
pub fn list_saves(
    state: State<AppState>,
    project_handle: ProjectHandle,
) -> Result<Vec<crate::saves::SavedSession>, String> {
    let dir = project_dir(&state, project_handle)?;
    let mut all = crate::saves::list(&dir);
    for e in &mut all {
        e.open_as = open_row_for(&state, project_handle, &e.id);
    }
    Ok(all)
}

/// The open claude row already running conversation `uuid`, if any.
fn open_row_for(state: &State<AppState>, h: ProjectHandle, uuid: &str) -> Option<usize> {
    let ws = state.ws.lock().unwrap();
    let core = ws.project(h)?;
    core.sessions.iter().find(|s| !s.is_shell() && s.session_id == uuid).map(|s| s.id)
}

/// Delete one saved session (the ⌘L list's trash icon, after its confirm).
#[tauri::command]
pub fn delete_save(state: State<AppState>, project_handle: ProjectHandle, id: String) -> Result<(), String> {
    crate::saves::delete(&project_dir(&state, project_handle)?, &id)
}

/// Mark one saved session unfinished or done (D in the ⌘T offer).
#[tauri::command]
pub fn set_save_in_progress(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: String,
    in_progress: bool,
) -> Result<(), String> {
    crate::saves::set_in_progress(&project_dir(&state, project_handle)?, &id, in_progress)
}

/// What `load_save` did: started a new row, or (`existing`) found the
/// conversation already open and is handing back that row to focus.
#[derive(serde::Serialize)]
pub struct LoadResult {
    pub info: SessionInfo,
    pub existing: bool,
}

/// ⌘L ▸ Enter: continue saved session `id`. Already open as a row → that row
/// (two claudes on one transcript would corrupt it). Otherwise the copy is put
/// back where Claude Code looks (`saves::restore`, never over a longer local
/// copy) and a new row resumes it, named after the save.
#[tauri::command]
pub fn load_save(
    state: State<AppState>,
    project_handle: ProjectHandle,
    id: String,
) -> Result<LoadResult, String> {
    let dir = project_dir(&state, project_handle)?;
    {
        let mut ws = state.ws.lock().unwrap();
        let core = ws.project_mut(project_handle).ok_or("no such project")?;
        if let Some(open) = core.sessions.iter().find(|s| !s.is_shell() && s.session_id == id) {
            let row = open.id;
            let info = core.session_infos().into_iter().find(|i| i.id == row).ok_or("row vanished")?;
            core.set_active(row);
            return Ok(LoadResult { info, existing: true });
        }
    }
    let title = crate::saves::restore(&dir, &id)?;
    let agent = crate::saves::agent_of(&dir, &id);
    let mut ws = state.ws.lock().unwrap();
    let core = ws.project_mut(project_handle).ok_or("no such project")?;
    let title = (!title.is_empty()).then_some(title);
    let info = core
        .spawn_instance_resuming(agent, id, title)
        .map_err(|e| e.to_string())?;
    Ok(LoadResult { info, existing: false })
}

/// Headless testing (`docs/remote-hosts.md`): with `MULPEX_DEBUG_DUMP` set, the
/// frontend writes every pane's buffer to `<mulpex home>/dump/`, so a run with
/// its window hidden can still be checked. A no-op otherwise.
#[tauri::command]
pub fn debug_dump_enabled() -> bool {
    std::env::var_os("MULPEX_DEBUG_DUMP").is_some()
}

/// Headless testing: the next UI action a test left in `<mulpex home>/drive/`
/// (`scripts/test-remote-hosts.sh`), oldest first, taken off the queue.
#[tauri::command]
pub fn debug_drive_take() -> Option<String> {
    if !debug_dump_enabled() {
        return None;
    }
    let dir = mulpex_core::mulpex_home().join("drive");
    let mut files: Vec<_> = std::fs::read_dir(&dir).ok()?.flatten().map(|e| e.path())
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("json")).collect();
    files.sort();
    let f = files.into_iter().next()?;
    let body = std::fs::read_to_string(&f).ok();
    let _ = std::fs::remove_file(&f);
    body
}

#[tauri::command]
pub fn debug_dump(name: String, text: String) {
    if !debug_dump_enabled() {
        return;
    }
    let name: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let dir = mulpex_core::mulpex_home().join("dump");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(format!("{name}.txt")), text);
}

/// An error nothing in the page caught (`src/lib/uiErrors.ts`), appended to
/// `<mulpex home>/diag/ui-errors.log` (1 MB, then `.log.1`). Always on: such an
/// error can freeze part of the page for good, and an app started from Finder
/// has no console to show it on.
#[tauri::command]
pub fn ui_error(text: String) {
    ui_error_in(&mulpex_core::mulpex_home().join("diag"), &text);
}

fn ui_error_in(dir: &std::path::Path, text: &str) {
    use std::io::Write as _;
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join("ui-errors.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::rename(&path, path.with_extension("log.1"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "v{} {text}", env!("CARGO_PKG_VERSION"));
    }
}

/// A prompt check refused to type (`promptbox.ts::promptBoxReport`): what that
/// window's xterm held, to `<mulpex home>/diag/promptbox/`, newest 20 kept.
/// Not gated: it fires only on a refusal, and the refusal is the bug report.
/// Returns the file's path.
#[tauri::command]
pub fn promptbox_diag(text: String) -> Result<String, String> {
    let dir = mulpex_core::mulpex_home().join("diag").join("promptbox");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = dir.join(format!("{ms}.txt"));
    std::fs::write(&path, text).map_err(|e| e.to_string())?;
    let mut old: Vec<_> = std::fs::read_dir(&dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("txt"))
        .collect();
    old.sort();
    for p in old.iter().rev().skip(20) {
        let _ = std::fs::remove_file(p);
    }
    Ok(path.display().to_string())
}

#[cfg(test)]
mod ui_error_tests {
    use super::ui_error_in;

    #[test]
    fn appends_and_starts_over_past_a_megabyte() {
        let dir = std::env::temp_dir().join(format!("mulpex-ui-error-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        ui_error_in(&dir, "first");
        ui_error_in(&dir, "second");
        let log = dir.join("ui-errors.log");
        let text = std::fs::read_to_string(&log).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(text.starts_with('v') && text.ends_with("second\n"));
        std::fs::write(&log, vec![b'x'; (1 << 20) + 1]).unwrap();
        ui_error_in(&dir, "third");
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
        assert!(dir.join("ui-errors.log.1").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
