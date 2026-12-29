// Typed wrappers over the Tauri command/event/channel surface. Mirrors the Rust
// `snapshot.rs` types and `commands.rs` handlers.

import { invoke, Channel } from "@tauri-apps/api/core";
import { slotOf } from "./hosts";

/**
 * Every command goes through here. A remote project's handle (`hosts.ts`)
 * sends the call to that host instead — the same command, run there by
 * `remote/rpc.rs`, with the handle translated on the way (`client.rs`) — so
 * no caller has to know whether a project is local. `host` routes a call that
 * names no project (recents, a secrets set by name) to a given host.
 */
function call<T>(cmd: string, args: Record<string, unknown> = {}, host?: number): Promise<T> {
  const h = args.projectHandle;
  const slot = host ?? (typeof h === "number" ? slotOf(h) : 0);
  if (slot > 0) return invoke<T>("host_invoke", { host: slot, cmd, args });
  return invoke<T>(cmd, args);
}

export type Status = "working" | "waiting" | "needs";

/** Stable id for one open project; matches the Rust `ProjectHandle` (u64). */
export type ProjectHandle = number;

/** What a session runs. Terminals share the list, the id space and every
 *  (project, id)-keyed mechanism with instances. A claude and a codex are both
 *  agents — hub peers sharing one number space (`agents.ts`, docs/codex.md). */
export type SessionKind = "claude" | "codex" | "local" | "shell";
/** The two agent kinds. */
export type Agent = "claude" | "codex" | "local";

export interface SessionInfo {
  id: number;
  name: string | null;
  /** Muted (⌘M): dimmed, sorted last, and left out of every attention badge.
   *  Purely presentational — the instance runs and coordinates as normal. */
  muted: boolean;
  /** The instance that `hub_spawn`ed this one, while it is open — the sidebar
   *  nests the row under it. `null` for a top-level row. */
  parent: number | null;
  /** Its family is folded away in the sidebar. */
  collapsed: boolean;
  /** Auto-compact this row and every claude in its sidebar subtree at this context %
   *  (set by the user from the row's menu; `compact.ts` enforces it). */
  auto_compact: number | null;
  kind: SessionKind;
  /** A terminal whose shell has exited. Kept in the list (unlike a dead
   *  instance, which is removed) so its output stays readable until closed. */
  exited: boolean;
  /** Why this instance never started, if it didn't (it died within seconds of
   *  spawning). Such a row is kept rather than reaped so the reason stays on
   *  screen. It is absent from `statuses`, so the sidebar MUST check this
   *  before falling back to a status dot — the unknown-id default is "ready",
   *  which would paint a dead session green. */
  failed: string | null;
  /** It does not react to typing (`src-tauri/src/typing.rs`): the process prints
   *  nothing at all, ignores keys at an open prompt, or stopped reading its
   *  terminal. Absent from an older remote host. */
  stuck?: "frozen" | "ignoring" | "not-reading" | null;
  /** The Board (`board.ts`): this claude's active cards outside the last
   *  column. 0 for a terminal. */
  board_open: number;
  /** Its cards a claude changed since the user last opened them. */
  board_unread: number;
  /** Its cards a claude marked urgent — the badge turns red. */
  board_urgent: number;
  /** A claude started on an older build's hub rules/tools (`spawnprint.rs`):
   *  the ↻ badge, cleared by ⌘⇧R. False for a terminal. */
  outdated: boolean;
  /** It has taken a prompt: ⌘⇧R resumes it rather than starting it fresh. */
  worked: boolean;
  /** Its conversation was saved with ⌘S or loaded with ⌘L: when (epoch seconds),
   *  and whether it had a new turn since. Null when it has no save; absent from
   *  an older remote host. */
  save?: { at: number; changed: boolean } | null;
  /** It closed itself (`hub_close` "self") and will be closed at this moment
   *  (epoch ms): the pane's countdown banner and the row's timer. */
  closing_at: number | null;
  /** Who closed it when that was another instance (`claude#2`), else null. */
  closing_by?: string | null;
  /** A role's row (docs/roles.md): the claude holding it, or the role with
   *  nobody on it (`held: false`), which has no process and no pane. Absent
   *  from an older remote host. */
  role?: RoleMark | null;
}

export interface RoleMark {
  slug: string;
  desc: string;
  held: boolean;
  /** Messages waiting for whoever is started on it next. */
  mail: number;
  /** Its files (but the notes) changed since the user last looked. */
  changed: boolean;
  /** Its folder is gone from the project. */
  missing: boolean;
  /** It is being handed to a fresh claude. */
  handover: "asked" | "ready" | null;
  /** It ran on this computer before, so Start need not ask. */
  known_here: boolean;
}

/** What a role runs with (`mulpex/roles/<slug>/role.json`). */
export interface RoleSettings {
  agent: "claude" | "codex";
  /** Empty: the agent's own default. */
  model: string;
  worker_agent: string | null;
  auto_compact: number | null;
}

export interface Role {
  slug: string;
  id: number;
  name: string;
  desc: string;
  settings: RoleSettings;
  mark: RoleMark;
}

/** A role a claude is writing, or wrote and the user has not answered. */
export interface RoleDraft {
  slug: string;
  name: string;
  desc: string;
  /** "Make this a role…", New role, or asked for in a chat. */
  kind: "convert" | "new" | "chat";
  ready: boolean;
  settings: RoleSettings;
  /** The claude writing it, and whether it is still open. */
  instance: number;
  open: boolean;
  can_hold: boolean;
}

export interface RoleChange {
  path: string;
  before: string | null;
  after: string | null;
  /** Not text: only that it changed is known. */
  opaque: boolean;
}

export interface RoleDetail {
  slug: string;
  dir: string;
  /** `text` null: not text, or too big to show. */
  files: { path: string; text: string | null }[];
  changes: RoleChange[];
}
export interface StatusEntry {
  id: number;
  status: Status;
  /** Ended its turn holding a watcher (hub listener, agentalk poll loop, a line
   *  of `watchers.txt`). NOT a status: such an instance is genuinely idle and
   *  `status` says `waiting`. Only the updater's busy guard reads it — a restart
   *  would kill the claude and drop whatever the watcher is attached to. */
  watching: boolean;
  /** `working` only because the turn ended with background work still running
   *  (no turn in progress). Compact treats it as a checkpoint. Absent from an
   *  older remote host's snapshot. */
  background_only?: boolean;
  /** Context window used, whole percent (Claude Code's own number, via the
   *  statusline). Null until the first reply. */
  ctx_pct: number | null;
  /** The ⌘⇧K compact request's phase, as on disk (`compactreq/<id>`). */
  compact_phase: CompactPhase | null;
  /** Between `PreCompact` and the `SessionStart` that ends it. */
  compacting: boolean;
  /** The last time the app rang this codex about unread mail, and how it went
   *  (`wake.rs`). Null for a claude — its listener wakes it — and absent from
   *  an older remote host's snapshot. */
  wake?: WakeMark | null;
  /** A claude whose hub listener has been down a minute or more: peer mail
   *  will not wake it until its next turn (`Core::refresh_deaf`). Absent from
   *  an older remote host's snapshot. */
  deaf?: boolean;
}
/** One wake attempt: `rang` (sent, no ack yet), `delivered` (the codex's own
 *  hook acked it), `unanswered` (no ack in time) or `refused` (the typed
 *  fallback found a draft in the box). */
export interface WakeMark {
  atMs: number;
  state: "rang" | "delivered" | "unanswered" | "refused";
  detail: string;
}
/** `codex-wake`: type `line` into codex#`id`'s box if it is empty, then answer
 *  with `wakeTyped`. Sent only before the codex has a thread id. */
export interface CodexWakeEvent {
  handle: ProjectHandle;
  id: number;
  line: string;
}
export type CompactPhase = "requested" | "compacting" | "resume";
export interface TaskEntry {
  id: number;
  task: string;
}
export interface LockEntry {
  path: string;
  holder: number;
}
export interface WaitEntry {
  id: number;
  file: string;
  holder: number;
}
/** Both ends are *addresses*: `claude#2` in this project, `all` for a broadcast,
 *  `central-one#3` for an instance in another open project. `from` was a bare
 *  number until a sender could live in a different project — there was nowhere
 *  to put the project. Mirrors `snapshot.rs::MsgEntry` (no codegen; keep in sync). */
export interface MsgEntry {
  from: string;
  to: string;
  body: string;
  ts: number;
  /** Still in a live recipient's inbox (not yet `hub_inbox`ed). */
  unread: boolean;
}
export interface PendingEntry {
  id: number;
  count: number;
}
export interface HubSnapshot {
  statuses: StatusEntry[];
  tasks: TaskEntry[];
  locks: LockEntry[];
  waiting: WaitEntry[];
  messages: MsgEntry[];
  pending_messages: number;
  /** Per-recipient breakdown of `pending_messages`; empty inboxes omitted. */
  pending: PendingEntry[];
}
export interface BootstrapInfo {
  handle: ProjectHandle;
  project_dir: string;
  project_name: string;
  sessions: SessionInfo[];
  active: number;
}
export interface WorkspaceInfo {
  projects: BootstrapInfo[];
  active: ProjectHandle | null;
  /** The geometry every PTY is running at. Terminals must be built at exactly
   *  this size before they are attached — see `terminals.ts::create`. */
  cols: number;
  rows: number;
  /** The remote desktop driving that geometry, or null when this window does. */
  geometry_owner?: string | null;
}

export interface ClaudeStatus {
  found: boolean;
  path: string | null;
  searched_path: string;
}

// Scoped event payloads (mirror snapshot.rs).
export interface HubUpdateEvent {
  handle: ProjectHandle;
  snapshot: HubSnapshot;
}
/** `save-progress`: one step of a ⌘S save. `detail` is the path on `done` and
 *  the reason on `error`; `title` is the save's title on `done`. */
export type SaveState = "writing" | "checking" | "fixing" | "done" | "error" | "handed-off";
export interface SaveProgressEvent {
  handle: ProjectHandle;
  id: number;
  state: SaveState;
  detail: string | null;
  title: string | null;
}
/** `explain-progress`: the next piece of an explanation (`delta`), its end
 *  (`done`), or why it failed (`error`, reason in `text`). */
export interface ExplainProgressEvent {
  handle: ProjectHandle;
  id: number;
  reqId: string;
  kind: "delta" | "done" | "error";
  text: string;
}
export interface SessionsChangedEvent {
  handle: ProjectHandle;
  sessions: SessionInfo[];
}
export interface SessionExitedEvent {
  handle: ProjectHandle;
  id: number;
}

/** Every open project + active handle, for the initial paint. */
export const bootstrap = (host = 0) => call<WorkspaceInfo>("bootstrap", {}, host);

export const listRecentProjects = (host = 0) =>
  call<string[]>("list_recent_projects", {}, host);

/** Whether the user's `claude` CLI was found (checked once, at startup). */
export const claudeStatus = (host = 0) => call<ClaudeStatus>("claude_status", {}, host);

/** Whether each agent's CLI was found on `host`. An older host has only
 *  `claude_status`; it then reports no codex. */
export async function agentStatus(host = 0): Promise<{ claude: ClaudeStatus; codex: ClaudeStatus }> {
  try {
    return await call<{ claude: ClaudeStatus; codex: ClaudeStatus }>("agent_status", {}, host);
  } catch {
    const claude = await claudeStatus(host);
    return { claude, codex: { found: false, path: null, searched_path: "" } };
  }
}

/** One folder's subfolders on `host` — the remote project picker's browser
 *  (a remote disk has no native folder dialog). Empty `path`: the home folder. */
export interface DirListing {
  path: string;
  parent: string | null;
  dirs: string[];
}
export const browseDir = (path: string, host: number) => call<DirListing>("browse_dir", { path }, host);
/** Make the folder `name` inside `path` on `host`; returns the new folder's listing. */
export const makeDir = (path: string, name: string, host: number) =>
  call<DirListing>("make_dir", { path, name }, host);

/** Whether Mulpex has Full Disk Access (applies only after a relaunch). */
export const hasFullDiskAccess = () => invoke<boolean>("has_full_disk_access");

/** Open System Settings at Privacy & Security ▸ Full Disk Access. */
export const openFullDiskAccessSettings = () =>
  invoke<void>("open_full_disk_access_settings");

/** Open (or re-activate) a project; returns its bootstrap info. */
export const openProject = (path: string, host = 0) =>
  call<BootstrapInfo>("open_project", { path }, host);

/** Close a project (kills its sessions); returns the new workspace. */
export const closeProject = (projectHandle: ProjectHandle) =>
  call<WorkspaceInfo>("close_project", { projectHandle });

/** Make a project the active one on the backend. */
export const switchProject = async (projectHandle: ProjectHandle) => {
  // A remote host's own window picks what it shows; never moved from here.
  if (slotOf(projectHandle) === 0) await invoke<void>("switch_project", { projectHandle });
};

/** Commit a new tab order after a drag. The backend persists it to `open.txt`,
 *  so the arrangement survives relaunch (and ⌘1–⌘9 follow it). */
export const reorderProjects = (handles: ProjectHandle[]) =>
  call<void>("reorder_projects", { handles }, handles.length ? slotOf(handles[0]) : 0);

/** Bind a session's PTY output stream (base64 chunks) to its xterm. `gen` grows
 *  with every attach on this page, so a late one can't take the pane back. */
export const attachSession = (
  projectHandle: ProjectHandle,
  id: number,
  channel: Channel<string>,
  gen: number,
) => invoke<void>("attach_session", { projectHandle, id, channel, gen });

/** A pane's screen without its xterm (`paneSnapshot.ts`): `offset` is the
 *  stream position it shows, `notes` how many of Mulpex's own lines. */
export interface PaneScreen {
  data: string;
  offset: number;
  cols: number;
  rows: number;
  notes: number;
}

/** The xterm of attach `gen` is gone; `snapshot` is what it showed. */
export const detachSession = (projectHandle: ProjectHandle, id: number, gen: number, snapshot: PaneScreen | null) =>
  invoke<void>("detach_session", { projectHandle, id, gen, snapshot });

/** This page just loaded: no pane has an xterm, and attaches count from `gen`. */
export const panesReset = (gen: number) => invoke<void>("panes_reset", { gen });

/** The answer to `typing-check`: is the row's own prompt on screen? */
export const typingChecked = (projectHandle: ProjectHandle, id: number, promptOpen: boolean) =>
  invoke<void>("typing_checked", { projectHandle, id, promptOpen });

/** Save why typing went nowhere (`<mulpex home>/diag/input/`). Never what was typed. */
export const inputReport = (text: string) => invoke<void>("input_report", { text }).catch(() => {});

/** A terminal with nothing running in it (Close Idle Terminals, `idle.rs`). */
export interface IdleTerminal {
  handle: ProjectHandle;
  project: string;
  id: number;
  name: string | null;
  cwd: string | null;
  quiet_secs: number | null;
  /** Background jobs on it, which closing it kills. */
  jobs: number;
}

export const idleTerminals = (host: number) => call<IdleTerminal[]>("idle_terminals", {}, host);

/** Closes those still idle; answers which were left open, and why. */
export const closeIdleTerminals = (host: number, targets: { handle: ProjectHandle; id: number }[]) =>
  call<{ handle: ProjectHandle; id: number; why: string }[]>("close_idle_terminals", { targets }, host);

/** ⌘T (a claude) or ⌘⌥T (`agent: "codex"`). The field is left out for a
 *  claude, so an older remote host that doesn't know it still takes the call. */
export const createSession = (projectHandle: ProjectHandle, agent: Agent = "claude") =>
  call<SessionInfo>("create_session", agent === "claude" ? { projectHandle } : { projectHandle, agent });

/** ⌘⌥S: hand this row's work to the other agent — the row is replaced in
 *  place (same number, name, parent) once the handoff doc is written. */
export const continueInOtherAgent = (projectHandle: ProjectHandle, id: number) =>
  call<void>("continue_in_other_agent", { projectHandle, id });

/** The answer to a `codex-wake`: the line was typed (`ok`), or why not. */
export const wakeTyped = (projectHandle: ProjectHandle, id: number, ok: boolean, reason: string) =>
  call<void>("wake_typed", { projectHandle, id, ok, reason });

/** Open a plain shell terminal (⌘⇧T) in the project dir. */
export const createTerminal = (projectHandle: ProjectHandle) =>
  call<SessionInfo>("create_terminal", { projectHandle });

/** Rejects with the reason while a ⌘S save of that row is running. */
export const closeSession = (projectHandle: ProjectHandle, id: number) =>
  call<void>("close_session", { projectHandle, id });

/** ⌘⌥W: ask that instance to check nothing would be lost, then close itself or
 *  say why not. Rejects with the reason when it can't be asked. */
export const wrapUp = (projectHandle: ProjectHandle, id: number) =>
  call<void>("wrap_up", { projectHandle, id });

/** Restart one claude in place (⌘⇧R): the backend kills it and relaunches on the
 *  same row with `--resume`, so it re-reads its environment while keeping its
 *  conversation, number, name and inbox. Rejects (having killed nothing) when
 *  that instance has no transcript to resume yet — the caller shows the reason.
 *  The PTY behind the row is a different process afterwards, so the pane has to
 *  be rebound with `terminals.reattach`. */
export const restartSession = (projectHandle: ProjectHandle, id: number) =>
  call<void>("restart_session", { projectHandle, id });

/** Commit a new sidebar order after a session-row drag. The backend persists it
 *  to the session store, so the arrangement survives relaunch (and ⌘[ / ⌘]
 *  follow it). */
export const reorderSessions = (projectHandle: ProjectHandle, ids: number[]) =>
  call<void>("reorder_sessions", { projectHandle, ids });

/** Drag-to-nest: move a claude (with its family) under `parent`, or to the top
 *  level with `null`, committing the sidebar order `ids` with it. Resolves
 *  false when the backend refused (a terminal, or a cycle). */
export const reparentSession = (
  projectHandle: ProjectHandle,
  id: number,
  parent: number | null,
  ids: number[],
) => call<boolean>("reparent_session", { projectHandle, id, parent, ids });

export const renameSession = (
  projectHandle: ProjectHandle,
  id: number,
  name: string,
) => call<void>("rename_session", { projectHandle, id, name });

/** Keep open: stop the countdown of a claude that closed itself. */
export const cancelSelfClose = (projectHandle: ProjectHandle, id: number) =>
  call<void>("cancel_self_close", { projectHandle, id });

/** Fold/unfold a row's `hub_spawn` family in the sidebar; persists. */
export const setSessionCollapsed = (
  projectHandle: ProjectHandle,
  id: number,
  collapsed: boolean,
) => call<void>("set_session_collapsed", { projectHandle, id, collapsed });

/** Set or (null) clear a row's auto-compact rule; persists, and the backend
 *  tells that claude once. False if nothing changed. */
export const setAutoCompact = (projectHandle: ProjectHandle, id: number, pct: number | null) =>
  call<boolean>("set_auto_compact", { projectHandle, id, pct });

/** Mute/unmute a session (⌘M or the sidebar 🔇); persists across restarts. */
export const setSessionMuted = (
  projectHandle: ProjectHandle,
  id: number,
  muted: boolean,
) => call<void>("set_session_muted", { projectHandle, id, muted });

/** The project's saved ⌘⇧P pins, by instance id (`pins.rs`). Pin data is the
 *  frontend's own (`pins.ts`); the backend stores it opaque. */
export const getPins = (projectHandle: ProjectHandle) =>
  call<Record<string, unknown>>("get_pins", { projectHandle });

export const setPin = (projectHandle: ProjectHandle, id: number, pin: unknown | null) =>
  call<void>("set_pin", { projectHandle, id, pin });

// ── The Board (src-tauri/src/board.rs) ──────────────────────────────────────

export interface BoardColumn {
  id: number;
  name: string;
  /** What goes here — the rule every claude reads. */
  desc: string;
}

export interface BoardComment {
  /** Empty on comments saved before ids existed. */
  id: string;
  by: "claude" | "user";
  /** Which claude, when `by` is claude. */
  who: number | null;
  text: string;
  images: string[];
  at: number;
}

export interface BoardCard {
  n: number;
  title: string;
  detail: string | null;
  images: string[];
  col: number;
  assignee: number | null;
  /** Set by a claude only; pinned on top, in red. */
  urgent: boolean;
  /** AskUserQuestion's own `questions` array, when the card asks something. */
  questions: QItem[] | null;
  /** Bumped each time a claude sets the questions; an answer names the version it saw. */
  qrev: number;
  /** What the user answered (or dismissed) — sent at once, locked after. */
  answer: BoardAnswer | null;
  comments: BoardComment[];
  archived: boolean;
  /** When it was archived (unix seconds); absent on older archived cards. */
  archived_at?: number;
  author: "claude" | "user";
  by: number | null;
  /** A claude changed it since the user last opened it. */
  unread: boolean;
  created: number;
  updated: number;
}

export interface BoardAnswer {
  /** Index-aligned with the card's questions; empty when dismissed. */
  answers: QAnswer[];
  dismissed: boolean;
  at: number;
}

export interface Board {
  on: boolean;
  next: number;
  columns: BoardColumn[];
  /** In display order (per column, urgent first). Never the archived ones —
   *  those come a page at a time from `boardArchived`. */
  cards: BoardCard[];
  /** How many cards are archived. */
  archived_count: number;
  /** Claudes with changes queued: sent once the user pauses (~2 s) and the
   *  claude can hear them. */
  sending: number[];
  /** Claudes' column changes waiting for Approve / Reject. */
  proposals: BoardProposal[];
  /** Claudes told about changes to a column (`col`) or the whole board
   *  (`col` null) — `hub_board` watch. Absent when nobody watches. */
  watches?: BoardWatch[];
}

export interface BoardWatch {
  by: number;
  col: number | null;
}

/** A column on the board (`id`), or one an earlier change of the same proposal adds (`new`, its name). */
export type BoardColRef = { id: number } | { new: string };

export type BoardColChange =
  | { op: "add"; name: string; desc: string; before: BoardColRef | null }
  | { op: "edit"; col: BoardColRef; name: string | null; desc: string | null }
  | { op: "move"; col: BoardColRef; before: BoardColRef | null }
  | { op: "delete"; col: BoardColRef; to: BoardColRef | null };

export interface BoardProposal {
  id: number;
  /** The claude that proposed it. */
  by: number;
  why: string;
  changes: BoardColChange[];
  at: number;
}

export type BoardEdit =
  | { op: "add"; title: string; detail?: string | null; col: number; assignee: number | null; images?: string[] }
  | { op: "edit"; n: number; title?: string; detail?: string; images?: string[] }
  | { op: "move"; n: number; col: number; before: number | null }
  | { op: "assign"; n: number; to: number | null }
  | { op: "answer"; n: number; qrev: number; answers: QAnswer[] }
  | { op: "dismiss"; n: number; qrev: number }
  | { op: "comment"; n: number; text: string; images: string[] }
  | { op: "archive"; n: number; on: boolean }
  | { op: "archive_column"; col: number }
  | { op: "delete"; n: number }
  | { op: "clear_archive" }
  | { op: "seen"; n: number }
  | { op: "col_add"; name: string; desc?: string }
  | { op: "col_edit"; col: number; name?: string; desc?: string }
  | { op: "col_move"; col: number; before: number | null }
  | { op: "col_delete"; col: number; to: number | null }
  | { op: "approve"; proposal: number }
  | { op: "reject"; proposal: number; reason: string };

/** One option of an async question — AskUserQuestion's own shape. */
export interface QOption {
  label: string;
  description?: string;
  preview?: string;
}
export interface QItem {
  question: string;
  header?: string;
  multiSelect?: boolean;
  options: QOption[];
}
/** An open async question card (`mulpex_core::questions::Card`). */
export interface QCard {
  qid: string;
  instance: number;
  ts: number;
  rev: number;
  questions: QItem[];
}
export interface QAnswer {
  picks: string[];
  other?: string | null;
  notes?: string | null;
}

export const questionsGet = (projectHandle: ProjectHandle) => call<QCard[]>("questions_get", { projectHandle });
export const questionAnswer = (projectHandle: ProjectHandle, id: number, qid: string, rev: number, answers: QAnswer[]) =>
  call<void>("question_answer", { projectHandle, id, qid, rev, answers });
export const questionDismiss = (projectHandle: ProjectHandle, id: number, qid: string) =>
  call<void>("question_dismiss", { projectHandle, id, qid });

/** A Docs or Sheets page on the project's list (`src-tauri/src/docs.rs`). */
export interface DocPage {
  kind: "doc" | "sheet";
  /** The link, and the page's identity. */
  url: string;
  /** Empty until the service has told it. */
  name: string;
  /** "you", or an instance's address. */
  by: string;
  added: number;
  used: number;
  removed?: boolean;
}

export const docsGet = (projectHandle: ProjectHandle) => call<{ pages: DocPage[] } | null>("docs_get", { projectHandle });
export const docsCreate = (projectHandle: ProjectHandle, kind: DocPage["kind"], name: string) =>
  call<DocPage>("docs_create", { projectHandle, kind, name });
export const docsAdd = (projectHandle: ProjectHandle, url: string) => call<DocPage>("docs_add", { projectHandle, url });
export const docsRemove = (projectHandle: ProjectHandle, url: string, removed: boolean) =>
  call<void>("docs_remove", { projectHandle, url, removed });
/** Deletes the page itself, for everyone. Only for one in the Removed list. */
export const docsDelete = (projectHandle: ProjectHandle, url: string) =>
  call<void>("docs_delete", { projectHandle, url });
export const docsRefresh = (projectHandle: ProjectHandle) => call<void>("docs_refresh", { projectHandle });

// ---- roles (docs/roles.md) ----

export const rolesGet = (projectHandle: ProjectHandle) =>
  call<{ roles: Role[]; drafts: RoleDraft[] } | null>("roles_get", { projectHandle });
export const roleRead = (projectHandle: ProjectHandle, slug: string) => call<RoleDetail>("role_read", { projectHandle, slug });
/** "Make this a role…": the claude on row `id` drafts its own job. */
export const roleFromRow = (projectHandle: ProjectHandle, id: number, name: string, words: string, settings: RoleSettings) =>
  call<string>("role_from_row", { projectHandle, id, name, words, settings });
/** New role: a fresh claude asks what it needs and drafts it. */
export const roleNew = (projectHandle: ProjectHandle, name: string, words: string, settings: RoleSettings) =>
  call<SessionInfo>("role_new", { projectHandle, name, words, settings });
export const roleCreate = (
  projectHandle: ProjectHandle,
  slug: string,
  name: string,
  desc: string,
  settings: RoleSettings,
  take: boolean,
) => call<{ id: number; held: boolean; ignored: boolean }>("role_create", { projectHandle, slug, name, desc, settings, take });
export const roleAskChanges = (projectHandle: ProjectHandle, slug: string, text: string) =>
  call<void>("role_ask_changes", { projectHandle, slug, text });
export const roleDiscard = (projectHandle: ProjectHandle, slug: string) => call<void>("role_discard", { projectHandle, slug });
/** `anyway`: the user was asked about another computer running it. */
export const roleStart = (projectHandle: ProjectHandle, slug: string, anyway: boolean) =>
  call<SessionInfo>("role_start", { projectHandle, slug, anyway });
export const roleHandover = (projectHandle: ProjectHandle, slug: string, action: "start" | "now" | "cancel") =>
  call<void>("role_handover", { projectHandle, slug, action });
export const roleSettings = (projectHandle: ProjectHandle, slug: string, name: string, desc: string, settings: RoleSettings) =>
  call<void>("role_settings", { projectHandle, slug, name, desc, settings });
export const roleSeen = (projectHandle: ProjectHandle, slug: string) => call<void>("role_seen", { projectHandle, slug });
export const roleUndo = (projectHandle: ProjectHandle, slug: string, path: string) =>
  call<void>("role_undo", { projectHandle, slug, path });
export const roleDelete = (projectHandle: ProjectHandle, slug: string) => call<void>("role_delete", { projectHandle, slug });

export const boardGet = (projectHandle: ProjectHandle) => call<Board | null>("board_get", { projectHandle });
/** One page of the archive, newest archived first. */
export const boardArchived = (projectHandle: ProjectHandle, offset: number, limit: number) =>
  call<{ cards: BoardCard[]; total: number } | null>("board_archived", { projectHandle, offset, limit });

export const boardEdit = (projectHandle: ProjectHandle, edit: BoardEdit) =>
  call<Board>("board_edit", { projectHandle, edit });


/** One chunk of a pasted image; the reply names the upload, or (with `done`) the id. */
export const boardImagePut = (projectHandle: ProjectHandle, data: string, upload: string | null, done: boolean) =>
  call<{ upload?: string; id?: string }>("board_image_put", { projectHandle, data, upload, done });

/** Copy image files that exist on the project's host into the board. */
export const boardImageImport = (projectHandle: ProjectHandle, paths: string[]) =>
  call<string[]>("board_image_import", { projectHandle, paths });

export const boardImageGet = (projectHandle: ProjectHandle, id: string, offset: number) =>
  call<{ data: string; total: number }>("board_image_get", { projectHandle, id, offset });

/** Tick/untick the "Mute Session" menu item for the focused session. */
export const setMuteMenuChecked = (checked: boolean) =>
  invoke<void>("set_mute_menu_checked", { checked });

/** ⌘⇧K: set or (null) clear claude#id's compact-request phase on disk. */
export const setCompactPhase = async (
  projectHandle: ProjectHandle,
  id: number,
  phase: CompactPhase | null,
) => {
  // A remote host's ⌘⇧K runs in its own window (`compact.ts` there).
  if (slotOf(projectHandle) === 0) await invoke<void>("set_compact_phase", { projectHandle, id, phase });
};

/** ⌘⇧K couldn't type into claude#id's box: clear the phase and tell it, by hub
 *  message, to carry on. `compacted`: only the resume prompt was left. */
export const compactGiveUp = async (projectHandle: ProjectHandle, id: number, compacted: boolean, reason: string) => {
  if (slotOf(projectHandle) === 0) await invoke<void>("compact_give_up", { projectHandle, id, compacted, reason });
};

/** Keystrokes for a session, straight to its PTY; rejects with why nobody got
 *  them. Use `typing.ts::sendBytes`, which tells the user. For a remote one the
 *  host's answer to `n` comes on the pane's channel. */
export const sendInput = (projectHandle: ProjectHandle, id: number, data: Uint8Array, n: number) => {
  const slot = slotOf(projectHandle);
  if (slot > 0) return invoke<void>("host_input", { host: slot, projectHandle, id, data: Array.from(data), n });
  return invoke<void>("send_bytes", { projectHandle, id, data });
};

/** Drop a remote host's link and dial again: it no longer answers. */
export const hostReconnect = (host: number) => invoke<void>("host_reconnect", { host });

export interface SecretRow {
  key: string;
  value: string;
}

/** ⌘K: write a one-off 0600 secrets file for claude#id; resolves to its path. */
export const secretsCreateEphemeral = (
  projectHandle: ProjectHandle,
  id: number,
  rows: SecretRow[],
) => call<string>("secrets_create_ephemeral", { projectHandle, id, rows });

/** A saved set as listed: never its values. */
export interface SavedSet {
  name: string;
  keys: string[];
  project_only: boolean;
}

/** Saved sets usable in this project (untagged ones + this project's). */
export const secretsList = (projectHandle: ProjectHandle) =>
  call<SavedSet[]>("secrets_list", { projectHandle });

/** Save a new set and, if `send`, hand it to claude#id; resolves to its keys. */
export const secretsSave = (
  projectHandle: ProjectHandle,
  id: number,
  name: string,
  projectOnly: boolean,
  rows: SecretRow[],
  send: boolean,
) => call<string[]>("secrets_save", { projectHandle, id, name, projectOnly, rows, send });

/** A saved set's rows, values included — only for the edit form. */
/** Mulpex ▸ Live Token… (`live_token.rs`). `host` is the machine whose
 *  settings these are: 0 for this one, a slot for a remote host. */
export interface SystemReplaceRule {
  old: string;
  new: string;
  enabled: boolean;
  /** Applies to claudes (missing from an older host's file: yes). */
  claude: boolean;
  /** Applies to codexes (missing: no). */
  codex: boolean;
}
export interface SystemReplaceSettings {
  enabled: boolean;
  rules: SystemReplaceRule[];
}
/** One rule's use by the daemon's proxy since it started (real claudes). */
export interface SystemReplaceRuleStat {
  /** "claude" | "codex" */
  agent: string;
  old: string;
  new: string;
  changed: number;
  /** ms since the epoch */
  at: number;
}
export interface SystemReplaceStats {
  /** false = the running daemon is older than this feature: quit Mulpex once. */
  supported: boolean;
  /** false = the daemon cannot serve codexes yet: quit Mulpex once. */
  codex?: boolean;
  rules: SystemReplaceRuleStat[];
  /** Per agent ("claude", "codex"): its last captured prompt. Only from a
   *  daemon that keeps no capture per row yet (`per_row` false). */
  last?: Record<string, SystemReplaceLastSent>;
  /** false = the daemon can't tell rows apart yet: quit Mulpex once. */
  per_row?: boolean;
  /** Open rows with a captured prompt; `systemReplaceSent` has the text. */
  rows?: SystemReplaceRow[];
}
export interface SystemReplaceRow {
  agent: string;
  /** Its conversation id. */
  session: string;
  project: string;
  id: number;
  name: string | null;
  at: number;
  via: string;
  changed_by: { old: string; new: string }[];
}
export interface SystemReplaceLastSent {
  /** ms since the epoch */
  at: number;
  /** "http" | "websocket" */
  via: string;
  changed_by: { old: string; new: string }[];
  /** Every system text block, as it went out. */
  system: string[];
  /** The same, as the agent sent it (empty from an older daemon). */
  before: string[];
}
export const systemReplaceGet = (host: number) => call<SystemReplaceSettings>("system_replace_get", {}, host);
export const systemReplaceSet = (host: number, settings: SystemReplaceSettings) =>
  call<SystemReplaceSettings>("system_replace_set", { settings }, host);
export const systemReplaceStats = (host: number) => call<SystemReplaceStats>("system_replace_stats", {}, host);
/** One open row's captured system text. */
export const systemReplaceSent = (host: number, agent: string, session: string) =>
  call<SystemReplaceLastSent>("system_replace_sent", { agent, session }, host);
/** The system prompt a new agent in this project would send, from a hidden
 *  one that is stopped before anything goes out. Takes a few seconds. */
export const systemReplaceView = (projectHandle: ProjectHandle, agent: string) =>
  call<SystemReplaceLastSent>("system_replace_view", { projectHandle, agent });

/** Mulpex ▸ Live Token… (`live_token.rs`): this machine's Claude Token Manager
 *  accounts. `host` is the machine (0 = this one, else a remote host's slot). */
export interface LiveTokenAccount {
  id: string;
  label: string;
  email: string | null;
  expiresAt: number | null;
  status: string | null;
}
export interface LiveTokenUsage {
  five_hour: number | null;
  seven_day: number | null;
  five_hour_reset: number | null;
  seven_day_reset: number | null;
}
export interface LiveTokenStatus {
  state: "ready" | "not-installed" | "not-allowed" | "suspended" | "error";
  message: string | null;
  server: string;
  accounts: LiveTokenAccount[];
  current: string | null;
  usage: LiveTokenUsage | null;
  running: boolean;
}
export const liveTokenGet = (host: number) => call<LiveTokenStatus>("live_token_get", {}, host);
/** Move this machine to Token Manager account `id`; every claude uses it from its next request. */
export const liveTokenSwitch = (host: number, id: string) => call<LiveTokenStatus>("live_token_switch", { id }, host);

export const secretsGet = (name: string, projectHandle: ProjectHandle) =>
  call<{ rows: SecretRow[]; project_only: boolean }>("secrets_get", { name }, slotOf(projectHandle));

/** Replace a saved set's rows; `projectOnly` re-tags it to this project. */
export const secretsUpdate = (
  projectHandle: ProjectHandle,
  name: string,
  projectOnly: boolean,
  rows: SecretRow[],
) => call<void>("secrets_update", { projectHandle, name, projectOnly, rows });

export const secretsDelete = (name: string, projectHandle: ProjectHandle) =>
  call<void>("secrets_delete", { name }, slotOf(projectHandle));

/** Hand saved set `name` to claude#id; resolves to its keys. */
export const secretsAttach = (projectHandle: ProjectHandle, id: number, name: string) =>
  call<string[]>("secrets_attach", { projectHandle, id, name });

/** Bring every PTY in every open project to the center pane's geometry. One call
 *  for the whole workspace — see `resize_terminals` in commands.rs. */
export const resizeTerminals = (cols: number, rows: number) =>
  invoke<void>("resize_terminals", { cols, rows });

export const focusSession = async (projectHandle: ProjectHandle, id: number) => {
  if (slotOf(projectHandle) === 0) await invoke<void>("focus_session", { projectHandle, id });
};

/** "Take back" on the banner a remote desktop's geometry lease puts up. */
export const geometryTakeBack = () => invoke<void>("geometry_take_back");

/** This window's xterm answering a `host-serialize` (`remote/desktop.rs`). */
export const remoteSnapshotReply = (rid: string, data: string | null, offset: number, cols: number, rows: number) =>
  invoke<void>("remote_snapshot_reply", { rid, data, offset, cols, rows });

export const getHubSnapshot = (projectHandle: ProjectHandle) =>
  call<HubSnapshot | null>("get_hub_snapshot", { projectHandle });

/** Why ⌘⌥S can't hand claude#id off right now, or null. Asked before the confirm. */
export const saveCheck = (projectHandle: ProjectHandle, id: number) =>
  call<string | null>("save_check", { projectHandle, id });

/** ⌘S: copy claude#id's conversation into the repo's `mulpex/sessions/`
 *  (`saves.rs`), named after its row. Instant; the claude keeps running.
 *  Without a `description` an earlier save's is kept. */
export const saveSession = (projectHandle: ProjectHandle, id: number, description: SessionDescription | null) =>
  call<SavedSession>("save_session", { projectHandle, id, description });

/** What Sonnet made of a conversation (`saves::describe`). */
export interface SessionDescription {
  name: string;
  /** Always Hebrew. */
  description: string;
  /** Unfinished work the user has to come back to. */
  in_progress: boolean;
  /** Hebrew; empty unless `in_progress`. */
  waiting_for: string;
}

/** ⌘S's popup: Sonnet reads claude#id's prompts and replies, names and
 *  describes the session and says whether it is unfinished. Takes seconds. */
export const describeSession = (projectHandle: ProjectHandle, id: number, reqId: string) =>
  call<SessionDescription>("describe_session", { projectHandle, id, reqId });

/** The popup closed first: kill that `describeSession`. */
export const cancelDescribe = (projectHandle: ProjectHandle, reqId: string) =>
  call<void>("cancel_describe", { projectHandle, reqId });

/** ⌘⇧E Explain: the first `question` of claude#id's side chat, answered in a
 *  fresh fork of its conversation (`explain.rs`). Resolves once the fork is running;
 *  the answer streams as `explain-progress` events carrying `reqId`. Rejects
 *  when there is no conversation to fork yet. */
export const explainStart = (
  projectHandle: ProjectHandle,
  id: number,
  reqId: string,
  question: string,
) => call<void>("explain_start", { projectHandle, id, reqId, question });

/** A follow-up question in claude#id's panel, answered by its fork. */
export const explainFollowup = (
  projectHandle: ProjectHandle,
  id: number,
  reqId: string,
  question: string,
) => call<void>("explain_followup", { projectHandle, id, reqId, question });

/** Explain's "Send to claude": the line to type for `text` — itself, or, over
 *  900 bytes, a line naming a private file that holds it (`explain.rs`). */
export const explainPromptLine = (projectHandle: ProjectHandle, text: string) =>
  call<string>("explain_prompt_line", { projectHandle, text });

/** Claude#id's panel closed: stop its explain and delete its fork. */
export const explainClose = (projectHandle: ProjectHandle, id: number) =>
  call<void>("explain_close", { projectHandle, id });

/** One saved session (`saves.rs`): a conversation ⌘S copied into the repo. */
export interface SavedSession {
  /** The conversation id. */
  id: string;
  /** The row's name when it was saved. */
  title: string;
  /** What it is about, in Hebrew; empty for an old save. */
  description: string;
  /** Unfinished: ⌘L lists these first. */
  in_progress: boolean;
  /** What an unfinished one waits for, in Hebrew; may be empty. */
  waiting_for: string;
  /** Unix seconds of the last ⌘S. */
  saved_at: number;
  size: number;
  branch: string;
  /** What the user first typed — what the session was for. */
  first_prompt: string;
  /** The last thing typed, and the start of the claude's reply after it. */
  last_prompt: string;
  last_reply: string;
  /** The row already running this conversation; loading focuses it. */
  open_as: number | null;
}

/** What `loadSave` did: started `info`, or (`existing`) found that conversation
 *  already open as `info` and the caller should just focus it. */
export interface LoadResult {
  info: SessionInfo;
  existing: boolean;
}

/** The repo's saved sessions, most recently saved first. */
export const listSaves = (projectHandle: ProjectHandle) =>
  call<SavedSession[]>("list_saves", { projectHandle });

/** Delete one saved session. */
export const deleteSave = (projectHandle: ProjectHandle, id: string) =>
  call<void>("delete_save", { projectHandle, id });

/** Mark a saved session unfinished or done (the ⌘T offer's D key). */
export const setSaveInProgress = (projectHandle: ProjectHandle, id: string, inProgress: boolean) =>
  call<void>("set_save_in_progress", { projectHandle, id, inProgress });

/** Continue a saved session: resume it in a new row named after it, or hand
 *  back the row already running it. */
export const loadSave = (projectHandle: ProjectHandle, id: string) =>
  call<LoadResult>("load_save", { projectHandle, id });

/** Relaunch the app through `AppHandle::restart` — the only restart path that
 * runs teardown before re-execing. Used to apply a downloaded update.
 *
 * `detach`: leave every claude and terminal running in the PTY daemon for the
 * relaunched app to adopt (`ptyd.rs`) — for an update the running daemon
 * survives (`updateSurvives`). Without it, teardown kills them all, as ⌘Q does. */
export const restartApp = (host = 0, detach = false) =>
  call<void>("restart_app", detach ? { detach: true } : {}, host);

/** One local pane's serialized screen at its exact stream offset, for the app
 * after a detached restart to repaint from (`ptyd-snapshot`). */
export interface PaneSnapshot extends PaneScreen {
  projectHandle: ProjectHandle;
  id: number;
}

export const saveSnapshots = (snapshots: PaneSnapshot[]) => invoke<void>("save_snapshots", { snapshots });

/** Whether installing a release keeps every session running: the running PTY
 * daemon is one the new app (per its latest.json `ptyd_min`/`ptyd`) drives. */
export const updateSurvives = (ptyd: number | null, ptydMin: number | null) =>
  invoke<boolean>("update_survives", { ptyd, ptydMin });

/** Quit through the normal teardown — the end of ⌘⇧Q Checkpoint & Quit. */
export const quitApp = () => invoke<void>("quit_app");

/** ⌘⇧D Ask All Claudes (`broadcast.rs`): one claude that can be asked. */
export interface BroadcastTarget {
  handle: ProjectHandle;
  project: string;
  id: number;
  name: string | null;
  status: Status;
}
/** A row's state: `sent` (unread), `busy` (read, still working or asking),
 *  `read` (read, idle, settling), then a final one — `replied` (via the tool),
 *  `fallback` (its last message, it never called the tool), `noanswer`, `gone`. */
export type BroadcastRowState = "sent" | "busy" | "read" | "replied" | "fallback" | "noanswer" | "gone";
export interface BroadcastRow {
  handle: ProjectHandle;
  project: string;
  id: number;
  name: string | null;
  state: BroadcastRowState;
  reply: string | null;
}
export interface BroadcastRound {
  bid: string;
  message: string;
  rows: BroadcastRow[];
  complete: boolean;
}
/** `broadcast-summary`: the next piece of the summary, its end, or why it failed. */
export interface BroadcastSummaryEvent {
  reqId: string;
  kind: "delta" | "done" | "error";
  text: string;
}
// `host` 0 is this Mulpex; a remote host's round runs there (its summary too).
export const broadcastTargets = (host = 0) => call<BroadcastTarget[]>("broadcast_targets", {}, host);
export const broadcastSend = (message: string, targets: { handle: ProjectHandle; id: number }[], host = 0) =>
  call<string>("broadcast_send", { message, targets }, host);
export const broadcastProgress = (host = 0) => call<BroadcastRound | null>("broadcast_progress", {}, host);
export const broadcastSummarize = (reqId: string, host = 0) => call<void>("broadcast_summarize", { reqId }, host);
export const broadcastCancel = (host = 0) => call<void>("broadcast_cancel", {}, host);

/** ⌘⇧Q Checkpoint & Quit (`checkpoint.rs`): one claude asked to stop, or to wake. */
export interface CheckpointTarget {
  handle: ProjectHandle;
  project: string;
  id: number;
  name: string | null;
}

/** What only the backend knows about a claude asked to stop; its status word
 * comes from the hub snapshot like everywhere else. */
export interface CheckpointProgress {
  handle: ProjectHandle;
  id: number;
  /** Still running. One that exited has stopped, trivially. */
  alive: boolean;
  /** The stop message is still in its inbox. */
  unread: boolean;
  /** Its hub listener is running — an idle claude without one never reads it. */
  listener: boolean;
}

// `host` 0 is this Mulpex; a remote host's checkpoint runs there, and its
// `checkpoint_commit` always records an auto-wake (it ends in a restart nobody
// at that screen answers).
export const checkpointStop = (host = 0) => call<CheckpointTarget[]>("checkpoint_stop", {}, host);
export const checkpointProgress = (host = 0) => call<CheckpointProgress[]>("checkpoint_progress", {}, host);
export const checkpointCancel = (host = 0) => call<void>("checkpoint_cancel", {}, host);
export const checkpointCommit = (host = 0) => call<void>("checkpoint_commit", {}, host);
export const checkpointPending = (host = 0) => call<CheckpointTarget[]>("checkpoint_pending", {}, host);
export const checkpointWake = (host = 0) => call<number>("checkpoint_wake", {}, host);
export const checkpointDismiss = (host = 0) => call<void>("checkpoint_dismiss", {}, host);

/** ⌘⇧O Remote Control (`remote.rs`). Also the `remote-changed` event payload. */
export interface RemoteStatus {
  enabled: boolean;
  relay_url: string;
  /** What the dialog's Reset button puts back. */
  default_relay_url: string;
  state: "off" | "connecting" | "connected" | "error";
  error: string | null;
  /** Phones connected right now. */
  clients: number;
  /** What a NEW phone opens to pair (one use, 10 minutes); the QR code
   *  encodes exactly this. Empty while off. */
  pair_url: string;
  qr_svg: string;
  devices: RemoteDevice[];
  /** Only when read from a remote desktop: the asking computer's own device id
   *  there, which it must not remove (`rpc.rs`). */
  you?: string;
}
export interface RemoteDevice {
  id: string;
  name: string;
  /** Unix seconds. */
  added: number;
  online: boolean;
  /** Gets notifications. */
  push: boolean;
  /** `desktop`: another Mulpex that paired to drive this one. */
  kind: "phone" | "desktop";
}
/** Answer a phone's typing request (`remote-type`). */
export const remoteReply = (rid: string, ok: boolean, why: string | null, id: number | null = null) =>
  invoke<void>("remote_reply", { rid, ok, why, id });
export const remoteRevokeDevice = (id: string, host = 0) =>
  call<RemoteStatus>("remote_revoke_device", { id }, host);
export const remoteStatus = (host = 0) => call<RemoteStatus>("remote_status", {}, host);
export const remoteSetEnabled = (on: boolean) =>
  invoke<RemoteStatus>("remote_set_enabled", { on });
export const remoteSetRelayUrl = (url: string) =>
  invoke<RemoteStatus>("remote_set_relay_url", { url });

export { Channel };

// ---------- Local Coder (docs/local-coder.md) ----------

export interface LocalCoderStatus {
  connected: boolean;
  url: string;
  label: string;
  /** `lc_abc…wxyz`, never the key. */
  keyHint: string;
  model: string;
  /** This machine holds the admin key (Invite…, Manage Keys…). */
  admin: boolean;
  /** This machine's name — the label of a key an admin makes for it. */
  machine: string;
}
export interface LocalCoderInvite {
  id: string;
  label: string;
  code: string;
}
export interface LocalCoderKey {
  id: string | number;
  label: string;
  prefix: string;
  created_at: number | null;
  last_used_at: number | null;
  revoked_at: number | null;
  requests: number | null;
  input_tokens: number | null;
  output_tokens: number | null;
}
/** The backend's "not connected" error starts with this; it opens Connect…. */
export const LOCAL_CODER_NOT_CONNECTED = "Local Coder is not connected";
export const localCoderGet = (host: number) => call<LocalCoderStatus>("local_coder_get", {}, host);
export const localCoderConnect = (host: number, code: string) =>
  call<LocalCoderStatus>("local_coder_connect", { code }, host);
export const localCoderDisconnect = (host: number) => call<LocalCoderStatus>("local_coder_disconnect", {}, host);
export const localCoderReady = (host: number) => call<void>("local_coder_ready", {}, host);
/** Admin only, always this Mac. */
export const localCoderInvite = (label: string) => call<LocalCoderInvite>("local_coder_invite", { label }, 0);
export const localCoderKeys = () => call<{ keys: LocalCoderKey[] }>("local_coder_keys", {}, 0);
export const localCoderRevoke = (id: string) => call<void>("local_coder_revoke", { id }, 0);
/** Admin Mac only: make a key for `host` (0 = this Mac) and connect it with it.
 *  `label` names the key on the server — the machine it is for. */
export async function localCoderSelfConnect(host: number, label: string): Promise<LocalCoderStatus> {
  const inv = await localCoderInvite(label);
  return localCoderConnect(host, inv.code);
}
