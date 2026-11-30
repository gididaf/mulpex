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
export type SessionKind = "claude" | "codex" | "shell";
/** The two agent kinds. */
export type Agent = "claude" | "codex";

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

/** Bind a session's PTY output stream (base64 chunks) to its xterm. */
export const attachSession = (
  projectHandle: ProjectHandle,
  id: number,
  channel: Channel<string>,
) => invoke<void>("attach_session", { projectHandle, id, channel });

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
  choices: string[];
  chosen: string | null;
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

export interface Board {
  on: boolean;
  next: number;
  columns: BoardColumn[];
  /** In display order (per column, urgent first). Never the archived ones —
   *  those come a page at a time from `boardArchived`. */
  cards: BoardCard[];
  /** How many cards are archived. */
  archived_count: number;
  /** The user's changes waiting for UPDATE: claude id → card numbers. */
  pending: Record<string, number[]>;
  /** The user's comments UPDATE has not sent yet — still editable. */
  unsent: string[];
  /** Claudes whose message is out but that can't hear it yet. */
  sending: number[];
  /** Claudes' column changes waiting for Approve / Reject. */
  proposals: BoardProposal[];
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
  | { op: "choose"; n: number; choice: string | null }
  | { op: "comment"; n: number; text: string; images: string[] }
  | { op: "comment_edit"; n: number; id: string; text: string; images: string[] }
  | { op: "comment_delete"; n: number; id: string }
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
  other?: string;
  notes?: string;
}

export const questionsGet = (projectHandle: ProjectHandle) => call<QCard[]>("questions_get", { projectHandle });
export const questionAnswer = (projectHandle: ProjectHandle, id: number, qid: string, rev: number, answers: QAnswer[]) =>
  call<void>("question_answer", { projectHandle, id, qid, rev, answers });
export const questionDismiss = (projectHandle: ProjectHandle, id: number, qid: string) =>
  call<void>("question_dismiss", { projectHandle, id, qid });

export const boardGet = (projectHandle: ProjectHandle) => call<Board | null>("board_get", { projectHandle });
/** One page of the archive, newest archived first. */
export const boardArchived = (projectHandle: ProjectHandle, offset: number, limit: number) =>
  call<{ cards: BoardCard[]; total: number } | null>("board_archived", { projectHandle, offset, limit });

export const boardEdit = (projectHandle: ProjectHandle, edit: BoardEdit) =>
  call<Board>("board_edit", { projectHandle, edit });

export const boardUpdate = (projectHandle: ProjectHandle, ids: number[] | null = null) =>
  call<{ sent: number[]; refused: string[] }>("board_update", { projectHandle, ids });

export const boardSetOn = (projectHandle: ProjectHandle, on: boolean) =>
  call<boolean>("board_set_on", { projectHandle, on });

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

/** Keystrokes for a session; a remote one's go straight to its host's PTY. */
export const sendBytes = (
  projectHandle: ProjectHandle,
  id: number,
  data: Uint8Array,
) => {
  const slot = slotOf(projectHandle);
  if (slot > 0) return invoke<void>("host_input", { host: slot, projectHandle, id, data: Array.from(data) });
  return invoke<void>("send_bytes", { projectHandle, id, data });
};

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
}
export interface SystemReplaceSettings {
  enabled: boolean;
  rules: SystemReplaceRule[];
}
export interface SystemReplaceTestResult {
  ok: boolean;
  command: string;
  output: string;
}
export const systemReplaceGet = (host: number) => call<SystemReplaceSettings>("system_replace_get", {}, host);
export const systemReplaceSet = (host: number, settings: SystemReplaceSettings) =>
  call<SystemReplaceSettings>("system_replace_set", { settings }, host);
export const systemReplaceTest = (host: number, settings: SystemReplaceSettings) =>
  call<SystemReplaceTestResult>("system_replace_test", { settings }, host);

export interface LiveTokenStatus {
  token_file: string;
  refresh_command: string;
  running: boolean;
  token_problem: string | null;
  /** Pasted tokens a claude can be pinned to (never the token itself). */
  tokens: LiveTokenInfo[];
  /** The proxy knows which claude calls; false for a daemon from before that
   *  (it is replaced at the next real quit). */
  routes: boolean;
}
export interface LiveTokenInfo {
  id: string;
  name: string;
  /** The token's last 4 characters. */
  tail: string;
  /** The account's organization id, from the API's check. */
  org: string | null;
}
/** What the proxy last saw for one token (`default` = the token file). */
export interface LiveTokenStat {
  at: number;
  status: number;
  org: string | null;
  fp: string | null;
  /** `anthropic-ratelimit-unified-*` headers, prefix stripped. */
  limits: Record<string, string>;
}
export interface LiveTokenLast {
  token: string;
  at: number;
  status: number;
}
export interface LiveTokenClaude {
  handle: ProjectHandle;
  project: string;
  id: number;
  label: string | null;
  /** Pinned token id, or null for the default. */
  token: string | null;
  /** Spawned with a route; false = started before, restart once to control. */
  routed: boolean;
  last: LiveTokenLast | null;
}
export interface LiveTokenClaudes {
  claudes: LiveTokenClaude[];
  tokens: Record<string, LiveTokenStat>;
  /** The last request from a claude that sends no route. */
  unrouted: LiveTokenLast | null;
}
export const liveTokenGet = (host: number) => call<LiveTokenStatus>("live_token_get", {}, host);
export const liveTokenSet = (host: number, tokenFile: string, refreshCommand: string) =>
  call<LiveTokenStatus>("live_token_set", { tokenFile, refreshCommand }, host);
export const liveTokenAddToken = (host: number, name: string, token: string) =>
  call<LiveTokenStatus>("live_token_add_token", { name, token }, host);
export const liveTokenRenameToken = (host: number, tokenId: string, name: string) =>
  call<LiveTokenStatus>("live_token_rename_token", { tokenId, name }, host);
export const liveTokenDeleteToken = (host: number, tokenId: string) =>
  call<LiveTokenStatus>("live_token_delete_token", { tokenId }, host);
export const liveTokenAssign = (projectHandle: ProjectHandle, id: number, tokenId: string | null) =>
  call<void>("live_token_assign", { projectHandle, id, tokenId });
export const liveTokenClaudes = (host: number) => call<LiveTokenClaudes>("live_token_claudes", {}, host);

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

/** Why ⌘S can't save claude#id right now, or null. Asked before the confirm. */
export const saveCheck = (projectHandle: ProjectHandle, id: number) =>
  call<string | null>("save_check", { projectHandle, id });

/** Save one claude's work as a handoff doc in the repo (⌘S, and the row's retry).
 *  Stops the claude and holds its row. Resolves once the save is under way —
 *  progress arrives as `save-progress` — and rejects with the reason it was
 *  refused (see `saveCheck`) or when one is already running. */
export const saveSession = (projectHandle: ProjectHandle, id: number) =>
  call<void>("save_session", { projectHandle, id });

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

/** Claude#id's panel closed: stop its explain and delete its fork. */
export const explainClose = (projectHandle: ProjectHandle, id: number) =>
  call<void>("explain_close", { projectHandle, id });

/** One save in the repo's `mulpex/saves/`, as the ⌘L list shows it. `file` is
 *  the bare file name — the only handle passed back to the backend. */
export interface SaveEntry {
  file: string;
  title: string;
  description: string;
  author: string;
  created: string;
  updated: string;
  /** The conversation that last saved it still exists on this machine, in this
   *  project — ⌘L offers "Continue conversation". */
  continuable: boolean;
  /** That conversation is already open as this claude; continuing focuses it. */
  open_as: number | null;
}

/** What `loadSave` did: started `info`, or (`existing`) found that conversation
 *  already open as `info` and the caller should just focus it. */
export interface LoadResult {
  info: SessionInfo;
  existing: boolean;
}

/** The saves of the project's repo, most recently updated first. */
export const listSaves = (projectHandle: ProjectHandle) =>
  call<SaveEntry[]>("list_saves", { projectHandle });

/** Delete one save file. */
export const deleteSave = (projectHandle: ProjectHandle, file: string) =>
  call<void>("delete_save", { projectHandle, file });

/** Start a claude on a save. `fresh`: it reads the doc, checks the repo, reports
 *  and waits. `continue`: resume the conversation that last saved it (or hand
 *  back its row if it is already open). Named after the save's title. */
export const loadSave = (
  projectHandle: ProjectHandle,
  file: string,
  mode: "fresh" | "continue",
) => call<LoadResult>("load_save", { projectHandle, file, mode });

/** One guide pointer in the repo's `mulpex/guides/` — a recurring-incident
 *  runbook that stays where it is (`source`, relative to the repo root). */
export interface GuideEntry {
  file: string;
  title: string;
  description: string;
  source: string;
  /** The runbook is not on disk any more. */
  missing: boolean;
}

export const listGuides = (projectHandle: ProjectHandle) =>
  call<GuideEntry[]>("list_guides", { projectHandle });

/** Retire a guide: deletes its runbook AND its pointer. */
export const deleteGuide = (projectHandle: ProjectHandle, file: string) =>
  call<void>("delete_guide", { projectHandle, file });

/** Start a claude on a guide: it reads it and asks what the user needs. */
export const loadGuide = (projectHandle: ProjectHandle, file: string) =>
  call<SessionInfo>("load_guide", { projectHandle, file });

// ---- Import Docs (docs_import.rs) ----

export type ImportKind = "save" | "guide" | "stale" | "skip";

/** One markdown file of an import. `status` is `pending` while Sonnet sorts it. */
export interface ImportItem {
  file: string;
  status: "pending" | "done" | "error";
  kind: ImportKind | "";
  slug: string;
  title: string;
  description: string;
  reason: string;
  error: string | null;
}
export interface ImportState {
  running: boolean;
  items: ImportItem[];
}
export interface ImportDecision {
  file: string;
  kind: ImportKind;
  slug: string;
  title: string;
  description: string;
}
export interface ApplyReport {
  saves: number;
  guides: number;
  deleted: number;
  skipped: number;
  errors: string[];
  /** `<short hash> <subject>` of the one commit Apply made. */
  commit: string | null;
  /** Why no commit was made (a hook failed…); the files are changed anyway. */
  commit_error: string | null;
  /** Places still naming a deleted doc that were not safe to edit. */
  leftovers: string[];
}

/** Start the project's import, or get the one already running / in review.
 *  Progress arrives as `import-update` (payload: the project handle). */
export const importStart = (projectHandle: ProjectHandle) =>
  call<ImportState>("import_start", { projectHandle });
export const importState = (projectHandle: ProjectHandle) =>
  call<ImportState | null>("import_state", { projectHandle });
export const importDiscard = (projectHandle: ProjectHandle) =>
  call<void>("import_discard", { projectHandle });
export const importApply = (projectHandle: ProjectHandle, decisions: ImportDecision[]) =>
  call<ApplyReport>("import_apply", { projectHandle, decisions });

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
export interface PaneSnapshot {
  projectHandle: ProjectHandle;
  id: number;
  data: string;
  offset: number;
  cols: number;
  rows: number;
}

export const saveSnapshots = (snapshots: PaneSnapshot[]) => invoke<void>("save_snapshots", { snapshots });

/** Whether installing a release keeps every session running: the running PTY
 * daemon is one the new app (per its latest.json `ptyd_min`/`ptyd`) drives. */
export const updateSurvives = (ptyd: number | null, ptydMin: number | null) =>
  invoke<boolean>("update_survives", { ptyd, ptydMin });

/** Quit through the normal teardown — the end of ⌘⇧Q Checkpoint & Quit. */
export const quitApp = () => invoke<void>("quit_app");

/** ⌘⇧B Ask All Claudes (`broadcast.rs`): one claude that can be asked. */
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
