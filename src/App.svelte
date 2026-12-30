<script lang="ts">
  import { onMount, tick } from "svelte";
  import { get } from "svelte/store";
  import { listen } from "@tauri-apps/api/event";
  import { invoke } from "@tauri-apps/api/core";
  import { open as openFolder, confirm, message } from "@tauri-apps/plugin-dialog";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import { getCurrentWindow } from "@tauri-apps/api/window";

  import {
    bootstrap,
    listRecentProjects,
    openProject,
    closeProject,
    switchProject,
    reorderProjects,
    reorderSessions,
    createSession,
    listSaves,
    localCoderReady,
    localCoderGet,
    localCoderSelfConnect,
    LOCAL_CODER_NOT_CONNECTED,
    agentStatus,
    continueInOtherAgent,
    wakeTyped,
    createTerminal,
    closeSession,
    restartSession,
    wrapUp,
    saveCheck,
    focusSession,
    getHubSnapshot,
    hostReconnect,
    remoteReply,
    setSessionMuted,
    setSessionCollapsed,
    setAutoCompact,
    reparentSession,
    setMuteMenuChecked,
    quitApp,
    restartApp,
    saveSnapshots,
    remoteSnapshotReply,
    typingChecked,
    type BootstrapInfo,
    type WorkspaceInfo,
    type ClaudeStatus,
    type HubUpdateEvent,
    type SaveProgressEvent,
    type ExplainProgressEvent,
    type BroadcastSummaryEvent,
    type SessionsChangedEvent,
    type SessionExitedEvent,
    type ProjectHandle,
  } from "./lib/ipc";
  import type { Agent, CodexWakeEvent, LoadResult, SavedSession, SessionInfo } from "./lib/ipc";
  import { addr, addrIn, agentOf, agentTitle, isAgent, otherAgent, rowLabel } from "./lib/agents";
  import {
    projects,
    activeProjectHandle,
    sessions,
    activeId,
    showMessages,
    showPalette,
    rename,
    saveDialog,
    addProject,
    removeProject,
    setActiveProject,
    setActiveSession,
    setSessionsFor,
    putSession,
    setSessionMutedLocal,
    setSessionCollapsedLocal,
    setAutoCompactLocal,
    hiddenIds,
    collapsedAncestors,
    descendantsOf,
    applyHubFor,
    applySaveProgress,
    clearSaveState,
    saves,
    saveStatusOf,
    displayOrder,
    isEmptyRole,
    stepSlot,
    dragOrder,
    nestOrder,
    unnestOrder,
    setSessionParentLocal,
    claudeInAnotherProject,
    flashNotice,
    flashToast,
    showDaemonLost,
    reorderProjects as reorderProjectsLocal,
    reorderSessions as reorderSessionsLocal,
  } from "./lib/stores";
  import { hostProjects } from "./lib/stores";
  import { terminals } from "./lib/terminals";
  import { inOrder, sendBytes } from "./lib/typing";
  import type { PromptBoxReport } from "./lib/promptbox";
  import {
    activeHost,
    appVersion,
    geometryDriver,
    hostBehind,
    hostFrontendAction,
    hostName,
    hostOnline,
    hostUpdate,
    hostUpload,
    hosts,
    isRemote,
    slotOf,
  } from "./lib/hosts";
  import { applyWorkspace, connectHost, initHosts, landingProject, removeHost, renameHost } from "./lib/remoteHosts";
  import { pastePaths } from "./lib/paths";
  import { IS_LINUX } from "./lib/platform";
  import { addPin, dropPins, loadPins, reloadPins } from "./lib/pins";
  import { openPanel, panelTab } from "./lib/rightPanel";
  import { dropBoard, loadBoard, takeDrop } from "./lib/board";
  import { closePage, dropDocs, loadDocs } from "./lib/docs";
  import { dropQuestions, loadQuestions, showQuestion } from "./lib/questions";
  import { deleteRole, dropRoles, handOver, loadRoles, roleDialog, roles, setRoleStarter, showRole, startRole } from "./lib/roles";
  import { roleStart } from "./lib/ipc";
  import { autoCompactTick, dropCompact, toggleCompact } from "./lib/compact";
  import { applyExplainProgress, addQuote, dropExplains, focusExplain, takeChatSelection, setPromptTyper } from "./lib/explain";
  import { initAttention } from "./lib/attention";

  import ProjectPicker from "./lib/components/ProjectPicker.svelte";
  import ProjectTabBar from "./lib/components/ProjectTabBar.svelte";
  import MenuBar from "./lib/components/MenuBar.svelte";
  import TopBar from "./lib/components/TopBar.svelte";
  import UpdateBanner from "./lib/components/UpdateBanner.svelte";
  import CheckpointPanel from "./lib/components/CheckpointPanel.svelte";
  import ResumeDialog from "./lib/components/ResumeDialog.svelte";
  import { checkpointOpen, checkResume, compactsHeld, initCheckpointEvents } from "./lib/checkpoint";
  import FdaBanner from "./lib/components/FdaBanner.svelte";
  import { checkFda, openFda } from "./lib/fda";
  import { checkForUpdate, startUpdateChecks } from "./lib/updater";
  import BottomBar from "./lib/components/BottomBar.svelte";
  import InstanceList from "./lib/components/InstanceList.svelte";
  import HubPanel from "./lib/components/HubPanel.svelte";
  import TerminalPane from "./lib/components/TerminalPane.svelte";
  import MessageReader from "./lib/components/MessageReader.svelte";
  import CommandPalette from "./lib/components/CommandPalette.svelte";
  import RenameDialog from "./lib/components/RenameDialog.svelte";
  import SaveDialog from "./lib/components/SaveDialog.svelte";
  import RoleDialog from "./lib/components/RoleDialog.svelte";
  import IdleTerminalsDialog from "./lib/components/IdleTerminalsDialog.svelte";
  import LoadDialog from "./lib/components/LoadDialog.svelte";
  import NewClaudeDialog from "./lib/components/NewClaudeDialog.svelte";
  import SecretsDialog from "./lib/components/SecretsDialog.svelte";
  import LiveTokenDialog from "./lib/components/LiveTokenDialog.svelte";
  import SystemReplaceDialog from "./lib/components/SystemReplaceDialog.svelte";
  import LocalCoderDialog from "./lib/components/LocalCoderDialog.svelte";
  import RemoteDialog from "./lib/components/RemoteDialog.svelte";
  import BroadcastDialog from "./lib/components/BroadcastDialog.svelte";
  import { applySummaryEvent } from "./lib/broadcast";
  import ConnectHostDialog from "./lib/components/ConnectHostDialog.svelte";
  import RemoteProjectPicker from "./lib/components/RemoteProjectPicker.svelte";
  import ContextMenu from "./lib/components/ContextMenu.svelte";
  import type { CtxItem } from "./lib/components/ContextMenu.svelte";

  let recents: string[] = $state([]);
  let ready = $state(false);
  let claude: ClaudeStatus | null = $state(null);
  /** Whether `codex` was found here: the picker notes when it isn't (⌘⌥T then
   *  says so too). */
  let codex: ClaudeStatus | null = $state(null);
  let openError: string | null = $state(null);

  /** Build one project's UI state + xterms, then activate it if asked. */
  async function bootstrapProject(info: BootstrapInfo, makeActive: boolean) {
    // Built already — `projects-changed` (this Mulpex's, or a host's) and the
    // call that opened it can both get here; the second only selects.
    if (get(projects).has(info.handle)) {
      if (makeActive) selectProject(info.handle);
      return;
    }
    addProject({
      handle: info.handle,
      dir: info.project_dir,
      name: info.project_name,
      sessions: info.sessions,
      statuses: new Map(),
      watching: new Set(),
      ctx: new Map(),
      wake: new Map(),
      deaf: new Set(),
      tasks: new Map(),
      hub: null,
      activeSessionId: info.sessions[info.active]?.id ?? null,
    });
    void loadPins(info.handle);
    void loadBoard(info.handle);
    void loadDocs(info.handle);
    void loadQuestions(info.handle, true);
    void loadRoles(info.handle);
    await tick(); // let TerminalView children mount + create their terminals
    const snap = await getHubSnapshot(info.handle).catch(() => null);
    if (snap) applyHubFor(info.handle, snap);
    if (makeActive) selectProject(info.handle);
  }

  /** The session in `handle` with this id, if it is still there. */
  const rowOf = (handle: ProjectHandle, id: number | null | undefined): SessionInfo | undefined =>
    id == null ? undefined : get(projects).get(handle)?.sessions.find((s) => s.id === id);

  /** Show row `id`'s pane and give it the keyboard. A role with nobody on it has
   *  no process: its card shows instead (TerminalPane), and no terminal. */
  function focusPane(handle: ProjectHandle, id: number) {
    if (isEmptyRole(rowOf(handle, id))) {
      terminals.focus(handle, -1);
      // Reached by key (⌘]), the keyboard would stay in the pane just hidden.
      const el = document.activeElement as HTMLElement | null;
      if (el?.classList.contains("xterm-helper-textarea")) el.blur();
      return;
    }
    focusSession(handle, id);
    terminals.focus(handle, id);
  }

  /** The project last in front on each host, to come back to (`selectHost`). */
  const lastProject = new Map<number, ProjectHandle>();

  /** Switch which project is front-most: visible terminal, WebGL, backend active.
   *  Its host comes to the front with it (the tab bar shows that host's tabs). */
  function selectProject(handle: ProjectHandle) {
    const slot = slotOf(handle);
    activeHost.set(slot);
    lastProject.set(slot, handle);
    setActiveProject(handle);
    switchProject(handle);
    const p = get(projects).get(handle);
    const aid = p?.activeSessionId ?? null;
    if (aid != null) {
      focusPane(handle, aid);
    } else {
      // Project with no sessions: hide every terminal (no key matches).
      terminals.focus(handle, -1);
    }
  }

  /**
   * Bring host `slot` to the front (the host switcher, ⌘⌥[ / ⌘⌥]): the first of
   * its projects with a claude that needs you, else the one last in front there.
   * A host with no project (or none known yet) shows its empty state.
   */
  function selectHost(slot: number) {
    activeHost.set(slot);
    const h = landingProject(slot, lastProject.get(slot));
    if (h != null) {
      selectProject(h);
    } else {
      setActiveProject(null);
      terminals.focus(-1, -1);
    }
  }

  /** ⌘⌥] / ⌘⌥[: the next/previous host, Local first. */
  function cycleHost(delta: number) {
    const slots = [0, ...[...get(hosts).keys()].sort((a, b) => a - b)];
    if (slots.length < 2) return;
    const at = slots.indexOf(get(activeHost));
    selectHost(slots[(at + delta + slots.length) % slots.length]);
  }

  /** Forget one project's UI (it closed, or its host's tabs are being rebuilt). */
  function dropProject(handle: ProjectHandle) {
    terminals.disposeProject(handle);
    dropPins(handle);
    dropBoard(handle);
    dropDocs(handle);
    dropQuestions(handle);
    dropRoles(handle);
    dropExplains(handle);
    removeProject(handle);
  }

  /** After a host's tabs changed: if the host in front lost the project in
   *  front, land on another of ITS projects — never jump to another host. */
  function afterHostChange(slot: number) {
    if (get(activeHost) !== slot) return;
    const cur = get(activeProjectHandle);
    if (cur != null && slotOf(cur) === slot && get(projects).has(cur)) return;
    const next = landingProject(slot, lastProject.get(slot));
    if (next != null) selectProject(next);
    else {
      setActiveProject(null);
      terminals.focus(-1, -1);
    }
  }

  /** The host switcher's right-click menu. */
  function openHostMenu(e: MouseEvent, slot: number) {
    const st = get(hosts).get(slot);
    if (!st) return;
    const connected = st.state === "connected";
    const updateRunning = !!st.update && !["done", "error", "cancelled"].includes(st.update.step);
    ctx = {
      x: e.clientX,
      y: e.clientY,
      items: [
        { label: "Rename…", run: () => (renameHostFor = { slot, value: st.name }) },
        st.enabled
          ? { label: "Disconnect", run: () => void connectHost(slot, false) }
          : { label: "Connect", run: () => void connectHost(slot, true) },
        // Also while connected, for a link that looks fine and isn't. Not while
        // it carries an update order: `host_reconnect` would refuse.
        ...(st.enabled && !(connected && updateRunning)
          ? [{ label: "Reconnect now", run: () => void (connected ? hostReconnect(slot) : connectHost(slot, true)) }]
          : []),
        ...(connected ? [{ label: "Restart Mulpex…", run: () => void restartHost(slot) }] : []),
        ...(hostBehind(st, get(appVersion))
          ? [{ label: `Update to v${get(appVersion)}…`, run: () => void updateHostByHand(slot) }]
          : []),
        { sep: true },
        {
          label: "Remove…",
          danger: true,
          run: async () => {
            const ok = await confirm(
              `Remove ${st.name}? Its projects keep running there; this Mac just stops showing them. ` +
                `Connecting again needs a new pairing link.`,
              { title: "Remove Remote Mulpex", kind: "warning", okLabel: "Remove", cancelLabel: "Cancel" },
            );
            if (ok) await removeHost(slot);
          },
        },
      ],
    };
  }

  /** The host menu's "Update to v…": a host on this Mulpex's wire but an older
   *  version, which nothing forces to update. The same order Update & Restart
   *  sends; its progress shows in the update card. */
  async function updateHostByHand(slot: number) {
    const st = get(hosts).get(slot);
    const mine = get(appVersion);
    if (!st || !mine) return;
    const ok = await confirm(
      `Update ${st.name} from v${st.version} to v${mine}? Mulpex restarts there and its claudes ` +
        `normally keep running. If this update can't keep them running, they stop at a checkpoint first ` +
        `and wake by themselves after.`,
      { title: "Update Remote Mulpex", okLabel: "Update", cancelLabel: "Cancel" },
    );
    if (!ok) return;
    try {
      await hostUpdate(slot, mine);
    } catch (e) {
      await message(String(e), { title: "Update Remote Mulpex", kind: "error" });
    }
  }

  /** The host menu's "Restart Mulpex…": no checkpoint, so a claude mid-turn is
   *  cut off (it resumes after the restart, minus that turn) — say who first. */
  async function restartHost(slot: number) {
    const name = hostName(slot);
    const busy: string[] = [];
    for (const p of get(projects).values()) {
      if (slotOf(p.handle) !== slot) continue;
      for (const [id, status] of p.statuses) if (status === "working") busy.push(`${p.name} ${addrIn(p.sessions, id)}`);
    }
    const msg = busy.length
      ? `${busy.length} ${busy.length === 1 ? "claude is" : "claudes are"} working on ${name}: ${busy.join(", ")}. ` +
        `Restarting now cuts ${busy.length === 1 ? "it" : "them"} off mid-turn.`
      : `Restart Mulpex on ${name}? Its claudes come back as they were.`;
    const ok = await confirm(msg, {
      title: `Restart ${name}`,
      kind: busy.length ? "warning" : "info",
      okLabel: busy.length ? "Restart anyway" : "Restart",
      cancelLabel: "Cancel",
    });
    if (!ok) return;
    try {
      await restartApp(slot);
      flashToast(`Restarting ${name}…`);
    } catch (e) {
      flashToast(String(e));
    }
  }

  /** Focus a session within the active project. */
  /**
   * Commit a dragged tab order: reorder locally for an immediate repaint, then
   * tell the backend, which persists it to `open.txt` so it survives relaunch.
   *
   * Tab order is also what ⌘1–⌘9 index into (see `handleMenu`), so a drag
   * remaps those shortcuts too — intentionally, since they're documented as
   * "the Nth open project, in tab-bar order".
   */
  function applyProjectOrder(order: ProjectHandle[]) {
    reorderProjectsLocal(order);
    reorderProjects(order);
  }

  /**
   * Commit a dragged sidebar order: reorder locally for an immediate repaint,
   * then tell the backend, which rewrites the session store so the arrangement
   * survives relaunch (and echoes the same order back on the next poll).
   *
   * Sidebar order is also what ⌘[ / ⌘] cycle, so a drag remaps those too — the
   * "what you see is what you cycle" rule the muted-sinking sort already follows.
   */
  function applySessionOrder(ids: number[], h = get(activeProjectHandle)) {
    if (h == null) return;
    reorderSessionsLocal(h, ids);
    reorderSessions(h, ids);
  }

  /** Remote Control: a drag on the phone, committed exactly like one here —
   *  tabs, or one project's rows (which need not be the project in front). The
   *  phone keeps the desktop's sibling rules, and the backend appends anything
   *  missing, so a stale list can't drop a tab or a row. */
  type RemoteReorderEvent = { handles?: ProjectHandle[] | null; handle?: ProjectHandle | null; ids?: number[] | null };
  function remoteReorder({ handles, handle, ids }: RemoteReorderEvent) {
    if (Array.isArray(handles)) {
      const open = get(projects);
      const order = handles.filter((h) => open.has(h));
      if (order.length) applyProjectOrder(order);
    } else if (handle != null && Array.isArray(ids) && get(projects).has(handle)) {
      applySessionOrder(ids, handle);
    }
  }

  /**
   * Drag-to-nest: row `from` (with its family) becomes the last child of row
   * `target` — indexes into the displayed list. Applied locally only once the
   * backend accepts: a refusal changes nothing there, so it would echo nothing
   * back to undo an optimistic repaint.
   */
  async function nestSession(from: number, target: number) {
    const h = get(activeProjectHandle);
    if (h == null) return;
    const list = get(sessions);
    const row = list[from];
    const parent = list[target];
    if (!row || !parent) return;
    const ids = nestOrder(list, from, target);
    if (!(await reparentSession(h, row.id, parent.id, ids))) return;
    setSessionParentLocal(h, row.id, parent.id);
    reorderSessionsLocal(h, ids);
  }

  /** Drag-to-nest's inverse: nested row `from` (with its family) becomes
   *  top-level, before row `at` or at the end. Same accept-then-apply rule. */
  async function unnestSession(from: number, at: number) {
    const h = get(activeProjectHandle);
    if (h == null) return;
    const list = get(sessions);
    const row = list[from];
    if (!row) return;
    const ids = unnestOrder(list, from, at);
    if (!(await reparentSession(h, row.id, null, ids))) return;
    setSessionParentLocal(h, row.id, null);
    reorderSessionsLocal(h, ids);
  }

  // ---- sidebar context menu (right-click) ----
  //
  // The menu acts on the row you clicked, NOT on the focused one — right-clicking
  // a background instance to rename or close it must not yank the center pane
  // away from whatever you were reading. That is also why the ⌘R/⌘M/⌘W hints are
  // conditional below: those keys act on the *focused* row, so printing them
  // beside an item aimed at a different one would advertise a key that does
  // something else.

  /** ⌘L: the project whose saves the Load list is showing, or null when closed. */
  let loadFor = $state<ProjectHandle | null>(null);
  /** ⌘T: the unfinished saves offered before a new claude starts, or null when closed. */
  let offer = $state<{ handle: ProjectHandle; saves: SavedSession[] } | null>(null);
  // It belongs to the project it opened over, and the palette takes the keyboard.
  $effect(() => {
    if (offer && (offer.handle !== $activeProjectHandle || $showPalette)) offer = null;
  });
  /** ⌘K: the claude the Secrets dialog is for, or null when closed. */
  let secretsFor = $state<{ handle: ProjectHandle; id: number } | null>(null);
  /** Mulpex ▸ Live Token…: the host (0 = this machine) whose settings are open. */
  let liveTokenHost = $state<number | null>(null);
  let systemReplaceHost = $state<number | null>(null);
  /** The machine whose idle terminals are being listed. */
  let idleHost = $state<number | null>(null);
  // Where its "View system prompt" looks: the active project, if on that machine.
  const systemReplaceProject = $derived.by(() => {
    const p = $activeProjectHandle == null ? undefined : $projects.get($activeProjectHandle);
    return p && slotOf(p.handle) === systemReplaceHost ? { handle: p.handle, name: p.name } : null;
  });
  /** Local Coder ▸ Connect… / Invite… / Manage Keys…: which, on which host
   *  (Connect is host-scoped; the admin two are always this Mac). `retry`: a
   *  ⌘⌥L found no connection — start the local coder once Connect succeeds. */
  let localCoderDialog = $state<{ mode: "connect" | "invite" | "keys"; host: number; retry: boolean } | null>(null);
  /** ⌘⇧O: the Remote Control dialog is open. */
  /** ⌘⇧O is open on this host's Remote Control (0 = this Mulpex), or closed. */
  let remoteFor = $state<number | null>(null);
  /** ⌘⇧D: the Ask All Claudes popup is open (the round itself outlives it). */
  /** ⌘⇧D is open, for this host's claudes (0 = this Mulpex). */
  let askAllHost = $state<number | null>(null);
  /** Mulpex ▸ Connect to Remote Mulpex…: the pairing dialog is open. */
  let showConnect = $state(false);
  /** ⌘O on a remote host: the host whose folders the picker browses. */
  let pickerHost = $state<number | null>(null);
  /** The host switcher's Rename…: which host, and the name being typed. */
  let renameHostFor = $state<{ slot: number; value: string } | null>(null);
  let ctx = $state<{ x: number; y: number; items: CtxItem[] } | null>(null);

  /** Copy without a plugin: `navigator.clipboard` where the webview allows it,
   *  the execCommand path otherwise. WKWebView has historically refused the
   *  async API off a secure-context check, and a silently empty clipboard is
   *  exactly the kind of failure that gets blamed on the user's fingers. */
  async function copyText(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      return;
    } catch {
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      try {
        document.execCommand("copy");
      } finally {
        ta.remove();
      }
    }
  }

  /**
   * What Copy address puts on the clipboard for `s`.
   *
   * With no claude in any other project, `claude#3` / `term#5` — the hub's own
   * local form, pasteable straight into a hub_send or a prompt.
   *
   * Once another project has a claude, a *bare* `claude#3` is the dangerous
   * string: it is a valid LOCAL address in every project, so a claude reading it
   * elsewhere sends to its own instance 3 and the message is silently delivered
   * to the wrong one. `<project>#<n>` cannot do that — and it is not a
   * cross-project-only form: `mcp.rs::send_foreign` resolves a qualifier naming
   * the sender's own project back to a local send, so one string is exact from
   * everywhere, and is the same one `hub_instances` reports.
   *
   * Terminals invert that. There is no cross-project address for one at all, and
   * `registry::parse_address` refuses every `term#…` outright (pointing at
   * hub_terminal_send), so nothing here can mis-deliver and the project is free
   * to be a readable parenthetical rather than an address that doesn't exist.
   */
  function instanceAddress(s: SessionInfo): string {
    const h = get(activeProjectHandle);
    const shell = s.kind === "shell";
    const bare = addr(s.kind, s.id);
    if (h == null || !claudeInAnotherProject(h)) return bare;
    const name = get(projects).get(h)?.name;
    if (!name) return bare;
    return shell ? `${bare} (in ${name})` : `${name}#${s.id}`;
  }

  /** Context-menu thresholds for auto-compact; the backend accepts only these. */
  const AUTO_COMPACT_CHOICES = [50, 60, 70, 80];

  async function applyAutoCompact(h: ProjectHandle, id: number, pct: number | null) {
    try {
      if (await setAutoCompact(h, id, pct)) {
        setAutoCompactLocal(h, id, pct);
        autoCompactTick(h); // a child already over the line goes now
      }
    } catch (e) {
      flashToast(String(e));
    }
  }

  /** Right-click on a project tab: Close. (Its Board On/Off went on 2026-11-30:
   *  a board is in use while it has columns.) */
  function openProjectMenu(e: MouseEvent, h: ProjectHandle) {
    ctx = {
      x: e.clientX,
      y: e.clientY,
      items: [
        { label: "Close Project", hint: h === get(activeProjectHandle) ? "⌘⇧W" : undefined, danger: true, run: () => closeProjectHandle(h) },
      ],
    };
  }

  async function openRowMenu(e: MouseEvent, s: SessionInfo) {
    const h = get(activeProjectHandle);
    if (h == null) return;
    const shell = s.kind === "shell";
    const agent = agentOf(s.kind);
    // Only the focused row's menu carries key hints (see above).
    const key = (k: string) => (get(activeId) === s.id ? k : undefined);
    const role = s.role;
    const name = s.name ?? role?.slug ?? "";
    if (role && !role.held) {
      ctx = {
        x: e.clientX,
        y: e.clientY,
        items: [
          { label: "Start", run: () => void startRole(h, role.slug) },
          { label: "Show role", run: () => showRole(h, role.slug) },
          { label: "Role settings…", run: () => roleDialog.set({ mode: "settings", handle: h, slug: role.slug }) },
          { label: "Rename…", hint: key("⌘R"), run: () => rename.set({ handle: h, id: s.id, value: name }) },
          { label: "Copy address", run: () => copyText(instanceAddress(s)) },
          { sep: true },
          { label: "Delete role…", danger: true, run: () => void deleteRole(h, role.slug, name, false) },
        ],
      };
      return;
    }
    const draft = get(roles).get(h)?.drafts.find((d) => d.instance === s.id);
    const roleItems: CtxItem[] = role
      ? [
          ...(role.handover ? [] : [{ label: "Hand over to a fresh claude…", run: () => void handOver(h, role.slug, name) }]),
          { label: "Show role", run: () => showRole(h, role.slug) },
          { label: "Role settings…", run: () => roleDialog.set({ mode: "settings", handle: h, slug: role.slug }) },
          { sep: true },
        ]
      : draft
        ? [{ label: draft.ready ? "Review role draft" : "Show role draft", run: () => showRole(h, draft.slug) }, { sep: true }]
        : (agent === "claude" || agent === "codex") && !s.failed
          ? [{ label: "Make this a role…", run: () => roleDialog.set({ mode: "convert", handle: h, id: s.id }) }, { sep: true }]
          : [];
    const items: CtxItem[] = [
      ...roleItems,
      {
        label: "Rename…",
        hint: key("⌘R"),
        run: () => rename.set({ handle: h, id: s.id, value: s.name ?? "" }),
      },
      // Terminals can't be muted — the backend drops the flag for a shell — so
      // the item is absent rather than present-and-dead.
      ...(shell
        ? []
        : [
            {
              label: s.muted ? "Unmute" : "Mute",
              hint: key("⌘M"),
              run: () => muteSession(s.id, !s.muted),
            },
          ]),
      {
        // The address the hub itself uses, qualified with the project as soon as
        // another project has a claude in it — see `instanceAddress`.
        label: "Copy address",
        run: () => copyText(instanceAddress(s)),
      },
      { sep: true },
      // Terminals have no conversation to resume, so the item is absent rather
      // than present-and-refused (same reasoning as Mute above).
      ...(shell
        ? []
        : [
            {
              label: "Restart…",
              hint: key("⌘⇧R"),
              run: () => void restartInstance(h, s.id),
            },
            {
              label: "Save",
              hint: key("⌘S"),
              run: () => void saveInstance(h, s.id),
            },
            {
              label: `Continue in ${agentTitle(otherAgent(agent ?? "claude"))}`,
              hint: key("⌘⌥S"),
              run: () => void continueInOther(h, s.id),
            },
            {
              label: "Secrets…",
              hint: key("⌘K"),
              run: () => openSecrets(h, s.id),
            },
            // Auto-compact this row and its claudes (`compact.ts`). Only ever set here,
            // by the user — no model can turn it on. A submenu; the current
            // choice carries a ✓.
            {
              label:
                agent === "codex"
                  ? "Auto-compact (claudes only — codex compacts itself)"
                  : "Auto-compact (self + claudes, not codex)",
              hint: s.auto_compact != null ? `${s.auto_compact}%` : undefined,
              sub: ([null, ...AUTO_COMPACT_CHOICES] as (number | null)[]).map((pct) => ({
                label: pct == null ? "Off" : `${pct}%`,
                checked: s.auto_compact === pct,
                run: () => void applyAutoCompact(h, s.id, pct),
              })),
            },
            {
              label: "Wrap up, then close",
              hint: key("⌘⌥W"),
              run: () => wrapUpInstance(h, s.id),
            },
          ]),
      {
        label: role ? "Close (the role stays)" : "Close",
        hint: key("⌘W"),
        danger: true,
        run: () => closeInstance(h, s.id),
      },
    ];
    ctx = { x: e.clientX, y: e.clientY, items };
  }

  /** The gap below the last row. These two act on the active project rather than
   *  on any row, so their hints are unconditional. */
  function openEmptyMenu(e: MouseEvent) {
    const h = get(activeProjectHandle);
    if (h == null) return;
    ctx = {
      x: e.clientX,
      y: e.clientY,
      items: [
        { label: "New Session", hint: "⌘T", run: () => void newClaude() },
        { label: "New Codex Session", hint: "⌘⌥T", run: () => void newSession("codex") },
        { label: "New Terminal", hint: "⌘⇧T", run: () => void newTerminal() },
        { label: "New Role…", run: () => roleDialog.set({ mode: "new", handle: h }) },
      ],
    };
  }

  function closeContextMenu(chosen?: CtxItem) {
    ctx = null;
    chosen?.run?.();
    // Rename opens a dialog that wants the keyboard; everything else should hand
    // it straight back to the terminal, which the menu took focus from.
    if (!get(rename) && !get(saveDialog) && !get(roleDialog)) terminals.refocus();
  }

  /**
   * Focus can land on a row folded away under its parent — from a
   * notification, the palette, a reap picking the next row. Unfold whatever
   * hides it, so the visible terminal always has its row on screen.
   */
  function unfoldTo(h: ProjectHandle, id: number) {
    for (const up of collapsedAncestors(get(projects).get(h)?.sessions ?? [], id)) {
      setSessionCollapsedLocal(h, up, false);
      setSessionCollapsed(h, up, false);
    }
  }

  /** Bring one instance of any project to the front — a notification click, or
   * a row in the checkpoint panel. Same path as clicking the sidebar row. */
  function focusInstance(handle: ProjectHandle, id: number) {
    selectProject(handle);
    unfoldTo(handle, id);
    setActiveSession(handle, id);
    focusPane(handle, id);
  }

  function selectSession(id: number) {
    const h = get(activeProjectHandle);
    if (h == null) return;
    unfoldTo(h, id);
    setActiveSession(h, id);
    focusPane(h, id);
  }

  /**
   * Mute or unmute one session of the active project (⌘M, or the row's 🔇).
   *
   * Mute never moves focus: the muted session's terminal stays visible and
   * typeable, its row just dims and sinks. Muting is a statement about how loudly
   * the sidebar should talk about an instance, not about whether you're done
   * with it.
   */
  function muteSession(id: number, muted: boolean) {
    const h = get(activeProjectHandle);
    if (h == null) return;
    setSessionMutedLocal(h, id, muted);
    setSessionMuted(h, id, muted); // persists; fire-and-forget
    syncMuteMenu();
  }

  /**
   * Fold or unfold a row's `hub_spawn` family. Folding away the focused row
   * hands focus to the parent, so the visible terminal always has its row on
   * screen.
   */
  function collapseSession(id: number, collapsed: boolean) {
    const h = get(activeProjectHandle);
    if (h == null) return;
    const list = get(projects).get(h)?.sessions ?? [];
    if (collapsed && descendantsOf(list, id).some((s) => s.id === get(activeId))) {
      selectSession(id);
    }
    setSessionCollapsedLocal(h, id, collapsed);
    setSessionCollapsed(h, id, collapsed); // persists; fire-and-forget
  }

  /** Push the focused session's muted state into the menu's check item — the
   *  native menu has no view of which session is active.
   *
   *  Deduped: the trigger below re-runs on every hub poll that changes anything
   *  (statuses churn at 200 ms), and the tick almost never moves with it.
   *
   *  `force` defeats the dedup for the one case where the item's real state and
   *  our last-pushed value have diverged: muda ticks a check item *itself* before
   *  firing the event, so a click that resolves to "no session to mute" leaves a
   *  tick we never wrote and would otherwise never clear. */
  let lastMuteChecked: boolean | null = null;
  function syncMuteMenu(force = false) {
    const cur = get(activeId);
    const s = cur == null ? undefined : get(sessions).find((x) => x.id === cur);
    const checked = s?.muted ?? false;
    if (checked === lastMuteChecked && !force) return;
    lastMuteChecked = checked;
    setMuteMenuChecked(checked);
  }

  // Focus and the flag both move the tick, and both land here as a store change.
  $effect(() => {
    void $activeId;
    void $sessions;
    syncMuteMenu();
  });

  /** Open a project by path, or focus it if already open (picker/+/palette/drop). */
  async function openOrFocusProject(path: string, host: number = 0) {
    const existing = [...get(projects).values()].find((p) => p.dir === path && slotOf(p.handle) === host);
    if (existing) {
      selectProject(existing.handle);
      return;
    }
    try {
      openError = null;
      const info = await openProject(path, host);
      await bootstrapProject(info, true);
    } catch (e) {
      // Surfaced in the picker: this is how a missing `claude` used to present
      // itself as the app silently ignoring the click.
      openError = e instanceof Error ? e.message : String(e);
      // The picker isn't on screen once anything is open.
      if (host || get(projects).size > 0) flashNotice(`Could not open ${path}: ${openError}`, 8000);
      console.error("open project failed:", e);
    }
  }

  /**
   * A drop puts the absolute path(s) at the focused session's prompt — files
   * and folders alike, since a folder is a legitimate argument to hand Claude.
   *
   * The paths go over as a single **bracketed paste** (`ESC[200~ … ESC[201~`),
   * not as typed keystrokes, because that is the channel Claude Code inspects
   * for attachments: a pasted image path becomes an `[Image #N]` attachment it
   * can actually see, while a non-image path stays as text. Typed keystrokes
   * get no such treatment — measured, that was the whole reason dropping a
   * screenshot only ever produced a path string. One paste holding every
   * dropped path is the right shape: Claude extracts each image and leaves the
   * rest as text.
   *
   * The trailing space goes *inside* the paste, which looks wrong and isn't:
   * a space typed after `ESC[201~` **wipes the prompt** for any non-image path
   * (measured — the path renders, then Claude erases the line; presumably the
   * keystroke races its async paste handling). Inside the markers both text
   * paths and image attachments survive.
   *
   * With no session to type into (the picker, or a project sitting at zero
   * sessions) a drop falls back to opening the path as a project; the backend
   * rejects non-directories.
   */
  async function dropPaths(paths: string[]) {
    if (!paths.length) return;
    const h = get(activeProjectHandle);
    const id = h == null ? null : (get(projects).get(h)?.activeSessionId ?? null);
    if (h == null || id == null) {
      if (get(activeHost)) {
        flashToast("Drop files onto a claude or a terminal");
        return;
      }
      for (const path of paths) openOrFocusProject(path);
      return;
    }
    if (isEmptyRole(rowOf(h, id))) {
      nobodyOn(rowOf(h, id));
      return;
    }
    // A remote host's claude can't read this Mac's disk: the files (folders
    // too) go there first, and their paths THERE are what get pasted.
    if (isRemote(h)) {
      const slot = slotOf(h);
      flashNotice(`Uploading to ${hostName(slot)}…`, 30000);
      try {
        paths = await hostUpload(slot, paths);
        flashNotice(`Uploaded to ${hostName(slot)}`, 1500);
      } catch (e) {
        flashNotice(`Upload failed: ${e}`, 8000);
        return;
      }
    }
    // One write: split across reads, Claude can consume a lone ESC and lose
    // the paste framing (same hazard as the Shift+Enter carve-out).
    sendBytes(h, id, pastePaths(paths));
    terminals.refocus();
  }

  async function pickAndOpen() {
    // A remote host's disk has no native dialog: its own picker browses it.
    const slot = get(activeHost);
    if (slot) {
      if (!hostOnline(slot)) {
        flashToast(`${hostName(slot)} is offline`);
        return;
      }
      pickerHost = slot;
      return;
    }
    const dir = await openFolder({ directory: true, title: "Open Project" });
    if (typeof dir === "string") await openOrFocusProject(dir);
  }

  /** A close dialog is up: a second ✕ / ⌘⇧W must not stack another. */
  let confirmingClose = false;

  /** Every way to close a project (tab ✕, ⌘⇧W, right-click, menu, ⌘P) lands
   *  here, and every one asks first, an empty project included. */
  async function closeProjectHandle(handle: ProjectHandle) {
    const p = get(projects).get(handle);
    if (!p || confirmingClose) return;
    const running = p.sessions.filter((s) => !isEmptyRole(s));
    const agents = running.filter((s) => isAgent(s.kind)).length;
    const shells = running.length - agents;
    const working = p.sessions.filter((s) => p.statuses.get(s.id) === "working").length;
    const count = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;
    const open = [
      agents ? count(agents, "agent") + (working ? ` (${working} working now)` : "") : "",
      shells ? count(shells, "terminal") : "",
    ].filter(Boolean);
    const where = slotOf(handle) ? ` on ${hostName(slotOf(handle))}` : "";
    confirmingClose = true;
    let ok = false;
    try {
      ok = await confirm(
        open.length
          ? `Close "${p.name}"${where}?\n\nThis stops ${open.join(" and ")}.`
          : `Close "${p.name}"${where}?\n\nNothing is running in it.`,
        { title: "Close Project", kind: "warning", okLabel: "Close Project", cancelLabel: "Cancel" },
      );
    } catch (e) {
      flashToast(String(e)); // no dialog, no close
    } finally {
      confirmingClose = false;
    }
    if (!ok) {
      terminals.refocus();
      return;
    }
    try {
      await closeProject(handle);
    } catch (e) {
      flashToast(String(e));
      return;
    }
    dropProject(handle);
    afterHostChange(slotOf(handle));
    // None left anywhere → the picker.
    if (get(projects).size === 0 && get(hosts).size === 0) recents = await listRecentProjects();
  }

  /** Whether each host found a `codex`, asked once per host (the backend
   *  checks once at startup too). */
  const codexFound = new Map<number, Promise<boolean>>();
  function hasCodex(host: number): Promise<boolean> {
    let p = codexFound.get(host);
    if (!p) {
      p = agentStatus(host).then((st) => st.codex.found, () => false);
      codexFound.set(host, p);
      // A miss is asked again next time: the user may have just installed it.
      p.then((ok) => ok || codexFound.delete(host));
    }
    return p;
  }

  /** The ⌘T check in flight. A second ⌘T waits for its outcome, so two quick
   *  presses are never one claude too few. */
  let offerCheck: Promise<unknown> | null = null;

  /**
   * ⌘T — a new claude, unless the project has unfinished saves no row has open:
   * then `NewClaudeDialog` offers to continue one instead. ⌘T again takes the
   * new claude. Not being able to read the saves never holds a new claude up.
   */
  async function newClaude() {
    if (offerCheck) await offerCheck;
    const h = get(activeProjectHandle);
    if (h == null) return;
    if (offer) {
      offer = null;
      return newSession();
    }
    if (get(saveDialog) || get(rename)) return newSession();
    const check = Promise.race([
      listSaves(h).catch(() => []),
      // A remote host that stopped answering.
      new Promise<SavedSession[]>((r) => setTimeout(() => r([]), 2000)),
    ]).then((all) => {
      const saves = all.filter((s) => s.in_progress && s.open_as == null);
      if (!saves.length) return false;
      // Moved to another project meanwhile: neither a popup nor a claude there.
      if (get(activeProjectHandle) === h) {
        loadFor = null;
        offer = { handle: h, saves };
      }
      return true;
    });
    offerCheck = check;
    const offered = await check;
    if (offerCheck === check) offerCheck = null;
    if (!offered && get(activeProjectHandle) === h) await newSession();
  }

  function closeOffer() {
    offer = null;
    terminals.refocus();
  }

  /** A save was continued (⌘L, or the ⌘T offer). A new row: same as ⌘T's tail —
   *  add it, then focus once it has mounted. Already open: just focus its row. */
  async function showLoaded(h: ProjectHandle, { info, existing }: LoadResult) {
    if (existing) selectSession(info.id);
    else await takeRow(h, info);
  }

  /** A row a command just made or filled: in the list (in place of an empty
   *  role's row, or of itself if `sessions-changed` came first), then focused. */
  async function takeRow(h: ProjectHandle, info: SessionInfo) {
    putSession(h, info);
    await tick();
    if (get(activeProjectHandle) === h) selectSession(info.id);
    else setActiveSession(h, info.id);
  }

  const nobodyOn = (s: SessionInfo | undefined) => flashToast(`Nobody is on "${s?.name ?? "this role"}" — press Start first`);

  /** Start pressed twice (row and card) is one claude. */
  const starting = new Set<string>();
  /** Start on an empty role: a fresh claude (or codex) takes it over. */
  async function startRoleRow(h: ProjectHandle, slug: string) {
    const key = `${h} ${slug}`;
    const row = get(projects).get(h)?.sessions.find((s) => s.role?.slug === slug);
    if (!row?.role || row.role.held || starting.has(key)) return;
    starting.add(key);
    try {
      const anyway = !row.role.known_here;
      if (anyway) {
        const ok = await confirm(
          `"${row.name ?? slug}" never ran on this computer.\n\n` +
            `This role may already run on another computer. Start here?`,
          { title: "Start Role", kind: "warning", okLabel: "Start here", cancelLabel: "Cancel" },
        );
        if (!ok) return;
      }
      await takeRow(h, await roleStart(h, slug, anyway));
    } catch (e) {
      flashNotice(`Could not start "${row.name ?? slug}": ${e}`, 8000);
    } finally {
      starting.delete(key);
    }
  }
  setRoleStarter(startRoleRow);

  /** Menu commands that act on the focused row's process: on a role nobody is
   *  on they only say so. */
  const NEEDS_PROCESS = new Set([
    "close_session",
    "restart",
    "continue_other_agent",
    "save_session",
    "secrets",
    "pin_selection",
    "request_compact",
    "wrap_up",
    "mute",
  ]);

  /** ⌘T (a claude), ⌘⌥T (a codex) or ⌘⌥L (a local coder). */
  async function newSession(agent: Agent = "claude") {
    const h = get(activeProjectHandle);
    if (h == null) return;
    if (agent === "local") {
      // Connected, and the model serving — else say why instead of starting
      // a coder whose first turn can only fail. No connection opens Connect….
      try {
        flashToast("Checking the local model…");
        await localCoderReady(slotOf(h));
      } catch (e) {
        const msg = String(e);
        if (msg.includes(LOCAL_CODER_NOT_CONNECTED)) {
          // An admin Mac connects itself (or the host whose tab this is) with
          // a key of its own, no dialog; anyone else is asked for an invite.
          const host = slotOf(h);
          const me = await localCoderGet(0).catch(() => null);
          if (!me?.admin) {
            localCoderDialog = { mode: "connect", host, retry: true };
            return;
          }
          try {
            await localCoderSelfConnect(host, host > 0 ? hostName(host) : me.machine);
            await localCoderReady(host);
            flashToast(`Connected ${host > 0 ? hostName(host) : "this Mac"} to the local model`);
          } catch (e2) {
            flashNotice(`Could not start a local coder: ${e2}`, 8000);
            return;
          }
        } else {
          flashNotice(`Could not start a local coder: ${msg}`, 8000);
          return;
        }
      }
    }
    if (agent === "codex" && !(await hasCodex(slotOf(h)))) {
      const where = isRemote(h) ? ` on ${hostName(slotOf(h))}` : "";
      flashNotice(`Codex isn't installed${where} — no \`codex\` was found (looked in ~/.local/bin and your login shell's PATH).`, 6000);
      return;
    }
    let info;
    try {
      info = await createSession(h, agent);
    } catch (e) {
      // Spawning can be refused before it starts — most often because macOS is
      // withholding the project's folder from this app, which the backend
      // checks for by name. Without this the rejection was unhandled and ⌘T
      // simply did nothing at all, which is the failure it exists to explain.
      flashNotice(`Could not start ${agentTitle(agent)}: ${e}`, 8000);
      return;
    }
    await takeRow(h, info);
  }

  /** ⌘⇧T — open a plain shell terminal and focus it. (A terminal an *instance*
   *  opens arrives via `sessions-changed` instead, and never steals focus.) */
  async function newTerminal() {
    const h = get(activeProjectHandle);
    if (h == null) return;
    let info;
    try {
      info = await createTerminal(h);
    } catch (e) {
      // The picker's error line only renders when no project is open, so a
      // failure here (no $SHELL, spawn refused) would otherwise be invisible.
      flashNotice(`Could not open a terminal: ${e}`, 4000);
      return;
    }
    await takeRow(h, info);
  }

  /**
   * ⌘⇧R — quit a claude and bring it straight back on the same row, resuming the
   * same conversation.
   *
   * Why it exists: a `claude` reads its world once, at exec. A rotated
   * CLAUDE_CODE_OAUTH_TOKEN, a skill installed a minute ago, an edited
   * settings.json reach a running instance never. ⌘W + ⌘T does pick them up but
   * hands back a *different* instance — new number, no name, empty inbox, and the
   * conversation to go and find.
   *
   * Confirmed, unlike ⌘W, and for a reason that isn't squeamishness: ⌘W closes a
   * session you were looking at and meant to be rid of, while this key sits one
   * shift away from ⌘R (Rename) and kills a process that may be mid-turn. The
   * native dialog gives Enter = Restart and Esc = Cancel for free.
   *
   * `handle`/`id` are passed in rather than read off the focus, because the
   * sidebar's context menu aims this at the row you right-clicked — which is
   * usually not the focused one.
   */
  async function restartInstance(handle: ProjectHandle, id: number) {
    const s = get(projects)
      .get(handle)
      ?.sessions.find((x) => x.id === id);
    if (!s) return;
    if (s.kind === "shell") {
      // The menu item is always enabled, so a ⌘⇧R on a terminal has to say why
      // nothing happened rather than look like a dead key.
      flashNotice(
        `term #${id} can't be restarted — only a claude or a codex has a conversation to resume.`,
        4000,
      );
      return;
    }
    const who = s.name ? `${rowLabel(s.kind, id)} (${s.name})` : rowLabel(s.kind, id);
    const ok = await confirm(
      s.worked
        ? `Quit ${who} and start it again, resuming the same conversation?\n\n` +
            `It comes back with its number, name and unread messages intact, but ` +
            `anything it is doing right now is lost.`
        : `Quit ${who} and start it again fresh?\n\n` +
            `It has no conversation yet, so nothing is resumed. It keeps its ` +
            `number, name and unread messages.`,
      {
        title: "Restart Session",
        kind: "warning",
        okLabel: "Restart",
        cancelLabel: "Cancel",
      },
    );
    if (!ok) {
      terminals.refocus();
      return;
    }
    await restartNow(handle, id);
  }

  /** The restart itself, unasked: also the button on a row that stopped reacting. */
  async function restartNow(handle: ProjectHandle, id: number) {
    try {
      await restartSession(handle, id);
    } catch (e) {
      // The backend refuses without killing anything when there is no transcript
      // to resume yet, which is the message worth showing — the instance the user
      // was about to lose is still running.
      flashNotice(`Could not restart ${rowLabel(rowOf(handle, id)?.kind, id)}: ${e}`, 8000);
      terminals.refocus();
      return;
    }
    // Same row, different process: the pane is rebound to the new PTY by the
    // `session-restarted` the backend just emitted (every window holding the
    // row hears it — a remote desktop's restart included).
    terminals.refocus();
  }

  /** ⌘W / Close. Refused (toast) while a ⌘⌥S handoff of that row is running. */
  function closeInstance(handle: ProjectHandle, id: number) {
    closeSession(handle, id).catch((e) => flashToast(String(e)));
  }

  /** ⌘⌥W / Wrap Up. The answer (closing, or why not) is the instance's own reply. */
  function wrapUpInstance(handle: ProjectHandle, id: number) {
    wrapUp(handle, id)
      .then(() => flashToast("Asked to wrap up. It closes itself, or says why not"))
      .catch((e) => flashToast(String(e)));
  }

  /** The held row's Retry after a failed ⌘⌥S handoff: no second confirm —
   *  the user already said yes to it. */
  async function retrySave(id: number) {
    const h = get(activeProjectHandle);
    if (h == null) return;
    try {
      await continueInOtherAgent(h, id);
    } catch (e) {
      flashNotice(`Could not hand off ${rowLabel(get(projects).get(h)?.sessions.find((x) => x.id === id)?.kind, id)}: ${e}`, 8000);
    }
  }

  /** "No prompt to type into", with the reader's reason, and what this window's
   *  xterm held saved to `<mulpex home>/diag/promptbox/` — a refusal the user
   *  can't explain from what they see (`promptbox.ts::promptBoxReport`). */
  function noPromptWhy(handle: ProjectHandle, id: number, via: string, r: PromptBoxReport): string {
    const p = get(projects).get(handle);
    const kind = p?.sessions.find((x) => x.id === id)?.kind;
    const head = `${new Date().toISOString()} ${via}: ${p?.name ?? "?"} ${addr(kind, id)} (handle ${handle})`;
    void invoke("promptbox_diag", { text: `${head}\n${r.reason}\n${r.dump}` }).catch(() => {});
    return `No prompt to type into right now (${r.reason})`;
  }

  /** Is a question or plan dialog covering instance#id's prompt? `needs` means
   *  that only for a claude. A codex has no such dialog: its `needs` is "it asked
   *  you in text" (`hook.rs::codex_asked_the_user`), and its prompt is open — the
   *  reply is exactly what has to be typed. */
  function dialogOpen(handle: ProjectHandle, id: number): boolean {
    const p = get(projects).get(handle);
    const s = p?.sessions.find((x) => x.id === id);
    return s?.kind !== "codex" && p?.statuses.get(id) === "needs";
  }

  /** Whether typing into claude#id is ruled out, as a toast, and what its prompt
   *  holds. A draft is fine here: the line is appended to it. The prompt may take
   *  a moment to read, so the dialog is looked for after that. */
  async function secretsBlocked(handle: ProjectHandle, id: number): Promise<{ why: string | null; draft: boolean }> {
    const r = await terminals.promptBoxReport(handle, id);
    const why = dialogOpen(handle, id)
      ? "Answer or close the open question first"
      : r.box === "none"
        ? noPromptWhy(handle, id, "secrets", r)
        : null;
    return { why, draft: r.box === "draft" };
  }

  /** ⌘K: open the Secrets dialog for a claude (`secrets.rs`). Checked up front
   *  too, so you don't type a password only to be refused at Send. */
  async function openSecrets(handle: ProjectHandle, id: number) {
    const s = get(projects)
      .get(handle)
      ?.sessions.find((x) => x.id === id);
    if (!s || s.kind === "shell" || s.exited) return;
    const { why } = await secretsBlocked(handle, id);
    if (why) {
      flashToast(why);
      return;
    }
    secretsFor = { handle, id };
  }

  /** Type a `🔑 KEY` tag into claude#id's prompt, and no Enter: the user adds the
   *  request. The path and the rules reach the claude through the hook on every
   *  turn (`mulpex_core::secrets::context`); the tag only says which request
   *  they're for. */
  function sendSecretsTag(handle: ProjectHandle, id: number, keys: string[]) {
    void inOrder(handle, id, async () => {
      const { why, draft } = await secretsBlocked(handle, id);
      if (why) return flashToast(why);
      await sendBytes(handle, id, new TextEncoder().encode(`${draft ? " " : ""}🔑 ${keys.join(", ")} `));
    });
  }

  /** Remote Control: a phone's message for claude#id (`remote/mod.rs::on_type`;
   *  over 900 bytes it is already a one-line pointer to a file). Refused like
   *  ⌘K — never onto a draft or into an open dialog — and the answer goes back to
   *  the phone. One bracketed paste plus Enter, in one write: measured to arrive
   *  exact, newlines and Hebrew included. */
  type RemoteTypeEvent = { handle: ProjectHandle; id: number; text: string; rid: string };
  async function remoteType({ handle, id, text, rid }: RemoteTypeEvent) {
    const why = await typeIfFree(handle, id, text, "phone", "There's unsent text in this claude's prompt on the Mac");
    remoteReply(rid, why == null, why);
  }

  /** Type `text` and Enter into instance#id's prompt, or say why not. */
  function typeIfFree(handle: ProjectHandle, id: number, text: string, via: string, draftWhy: string): Promise<string | null> {
    return inOrder(handle, id, async () => {
      const why = await promptBlocked(handle, id, via, draftWhy);
      if (why) return why;
      return (await typePrompt(handle, id, text)) ? null : "It did not reach that claude";
    });
  }

  /** Why a prompt can't be typed into instance#id right now, or null. Never
   *  onto a draft or into an open dialog. A busy claude is fine: Claude Code
   *  queues what is typed while it works. */
  async function promptBlocked(handle: ProjectHandle, id: number, via: string, draftWhy: string): Promise<string | null> {
    const state = (): string | null => {
      const s = rowOf(handle, id);
      if (!s || s.kind === "shell" || s.exited || s.failed) return "That claude isn't running";
      if (saveStatusOf(handle, id)) return "That claude was handed off and stopped";
      if (dialogOpen(handle, id)) return "Answer the open question first";
      return null;
    };
    const before = state();
    if (before) return before;
    const r = await terminals.promptBoxReport(handle, id);
    // Again: reading it can take a moment, and a question may have opened.
    const why = state();
    if (why) return why;
    if (r.box === "draft") return draftWhy;
    if (r.box === "none") return noPromptWhy(handle, id, via, r);
    return null;
  }

  /** One bracketed paste plus Enter, in one write: measured to arrive exact,
   *  newlines and Hebrew included. Control characters out: an ESC inside could
   *  end the paste early (`ESC[201~`) and turn the rest into keystrokes. */
  function typePrompt(handle: ProjectHandle, id: number, text: string): Promise<boolean> {
    const clean = text.replace(/[\x00-\x08\x0b-\x1f\x7f]/g, "");
    return sendBytes(handle, id, new TextEncoder().encode(`\x1b[200~${clean}\x1b[201~\r`));
  }

  // Explain's "Send to claude" card (`lib/explain.ts::sendToClaude`).
  setPromptTyper({
    check: (h, id) => promptBlocked(h, id, "explain", "There's unsent text in this claude's prompt"),
    type: (h, id, text) => typeIfFree(h, id, text, "explain", "There's unsent text in this claude's prompt"),
  });

  /** Remote Control: a phone answering claude#id's open question or plan. The
   *  keys were worked out in `remote/dialog.rs` (measured against a real
   *  claude); here they are played one write at a time, with a gap so the
   *  dialog keeps up — and only while the claude is still waiting on it. */
  type RemoteKeysEvent = { handle: ProjectHandle; id: number; chunks: string[]; rid: string };
  async function remoteKeys({ handle, id, chunks, rid }: RemoteKeysEvent) {
    const p = get(projects).get(handle);
    const s = p?.sessions.find((x) => x.id === id);
    if (!p || !s || s.kind === "shell" || s.exited) return remoteReply(rid, false, "That claude isn't running");
    if (p.statuses.get(id) !== "needs") return remoteReply(rid, false, "That question was already answered");
    const sent = await inOrder(handle, id, async () => {
      for (const c of chunks) {
        if (!(await sendBytes(handle, id, new TextEncoder().encode(c)))) return false;
        await new Promise((r) => setTimeout(r, 250));
      }
      return true;
    });
    remoteReply(rid, sent, sent ? null : "It did not reach that claude");
  }

  /** Remote Control: start a claude or terminal in a project, or close an
   *  instance. The same calls as ⌘T / ⌘⇧T / ⌘W, but aimed at the phone's
   *  project and never moving the Mac's focus — the new row just appears, the
   *  way an instance's `hub_spawn` does. The phone confirms a close itself. */
  type RemoteActionEvent = {
    action: "new" | "close" | "compact" | "restart";
    handle: ProjectHandle;
    id: number | null;
    /** `codex` from a phone that offers ⌘⌥T; an older phone sends only these two. */
    kind: "claude" | "codex" | "shell" | null;
    rid: string;
  };
  async function remoteAction({ action, handle, id, kind, rid }: RemoteActionEvent) {
    const p = get(projects).get(handle);
    if (!p) return remoteReply(rid, false, "That project isn't open");
    // The phone's Compact button: ⌘⇧K on that claude, toggled.
    if (action === "compact") {
      if (id == null) return remoteReply(rid, false, "No claude to compact");
      const why = saveStatusOf(handle, id) ? "That claude was handed off and stopped" : toggleCompact(handle, id);
      return remoteReply(rid, why == null, why);
    }
    // The Restart button of a row that does not react to typing.
    if (action === "restart") {
      if (id == null || !rowOf(handle, id)) return remoteReply(rid, false, "That claude isn't open");
      try {
        await restartSession(handle, id);
        remoteReply(rid, true, null);
      } catch (e) {
        remoteReply(rid, false, String(e));
      }
      return;
    }
    if (action === "close") {
      if (id == null || !p.sessions.some((s) => s.id === id)) return remoteReply(rid, false, "Already closed");
      try {
        await closeSession(handle, id);
        remoteReply(rid, true, null);
      } catch (e) {
        remoteReply(rid, false, String(e));
      }
      return;
    }
    if (kind === "codex" && !(await hasCodex(slotOf(handle)))) return remoteReply(rid, false, "Codex isn't installed on the Mac");
    try {
      const info = kind === "shell" ? await createTerminal(handle) : await createSession(handle, kind === "codex" ? "codex" : "claude");
      putSession(handle, info);
      remoteReply(rid, true, null, info.id);
    } catch (e) {
      remoteReply(rid, false, String(e));
    }
  }

  /** Remote Control's key bar. Arrows follow the claude's cursor-key mode, as
   *  xterm itself would send them. */
  type RemoteKeyEvent = { handle: ProjectHandle; id: number; key: string };
  function remoteKey(k: RemoteKeyEvent) {
    void inOrder(k.handle, k.id, () => pressKey(k));
  }
  async function pressKey({ handle, id, key }: RemoteKeyEvent) {
    const s = get(projects).get(handle)?.sessions.find((x) => x.id === id);
    if (!s || s.exited) return;
    const arrow = ["up", "down", "left", "right"].includes(key);
    const app = arrow && (await terminals.appCursorKeys(handle, id));
    const bytes: Record<string, string> = {
      esc: "\x1b",
      "ctrl-c": "\x03",
      enter: "\r",
      tab: "\t",
      "shift-tab": "\x1b[Z",
      up: app ? "\x1bOA" : "\x1b[A",
      down: app ? "\x1bOB" : "\x1b[B",
      right: app ? "\x1bOC" : "\x1b[C",
      left: app ? "\x1bOD" : "\x1b[D",
      "ctrl-d": "\x04",
      "ctrl-l": "\x0c",
      "ctrl-z": "\x1a",
    };
    const b = bytes[key];
    if (b) await sendBytes(handle, id, new TextEncoder().encode(b));
  }

  /** ⌘⇧E: show the side panel's Explain tab — a chat about the focused
   *  claude's conversation in simple Hebrew (`lib/explain.ts`, `explain.rs`) —
   *  with its question box focused. Text selected in that chat or in the
   *  claude's pane becomes a quote for the next question. A shell has no conversation, so its tab
   *  only says so. */
  function showExplain(handle: ProjectHandle, id: number | null) {
    // Read before the tab or the focus moves. The chat's selection wins; the
    // pane's is taken either way, or an old one would be quoted by the next press.
    const s = id == null ? undefined : get(projects).get(handle)?.sessions.find((x) => x.id === id);
    if (id != null && s && s.kind !== "shell") {
      const chat = takeChatSelection();
      const pane = terminals.takeSelection(handle, id);
      if (chat) addQuote(handle, id, chat, "answer");
      else if (pane) addQuote(handle, id, pane, "terminal");
      focusExplain();
    }
    openPanel("explain");
  }

  /** ⌘⇧P: add the focused claude's selection to its pins (`pins.ts`), shown in
   *  the side panel's Pins tab, opening it there; with nothing selected, show
   *  that tab. Claudes only — a
   *  shell's rows are never restored, so a pin there could not outlive the app. */
  function pinSelection(handle: ProjectHandle, id: number) {
    const s = get(projects).get(handle)?.sessions.find((x) => x.id === id);
    if (!s) return;
    const lines = s.kind === "shell" ? null : terminals.pinSelection(handle, id);
    if (!lines) {
      if (s.kind === "shell" && terminals.hasSelection(handle, id)) {
        flashToast("Pins work on claudes and codexes only");
        return;
      }
      openPanel("pins");
      terminals.refocus();
      return;
    }
    addPin(handle, id, lines);
    openPanel("pins");
    terminals.refocus();
  }

  /**
   * ⌘S: Sonnet names and describes the session and says whether it is unfinished
   * (`SaveDialog`); on the user's OK this claude's conversation is copied into the
   * repo's `mulpex/sessions/` (`saves.rs`) so ⌘L can continue it later even
   * after Claude Code has deleted its own copy. The claude keeps running; a
   * second ⌘S updates the copy. Sets the store before any await, so the context
   * menu and the palette see the box open and leave focus with it.
   */
  function saveInstance(handle: ProjectHandle, id: number) {
    const p = get(projects).get(handle);
    const s = p?.sessions.find((x) => x.id === id);
    if (!p || !s) return;
    if (s.kind === "shell") {
      flashNotice(`term #${id} can't be saved — only a claude has a conversation.`, 4000);
      return;
    }
    if (s.kind === "codex") {
      flashNotice(`Could not save ${rowLabel(s.kind, id)}: saving a codex conversation isn't supported yet`, 8000);
      return;
    }
    saveDialog.set({ handle, id, current: s.name ?? addr(s.kind, id) });
  }

  /**
   * ⌘⌥S: hand this row's work to the other agent — "Continue in Codex" from a
   * claude, "Continue in Claude" from a codex (`handoff.rs`, docs/codex.md).
   * The source agent writes a handoff doc (or, when it is rate-limited, the
   * target writes one from the transcript), then the row is replaced in place:
   * same number, name and parent, the doc as the new agent's first prompt.
   * Progress shows as a save (`SaveOverlay`), which `handed-off` clears.
   * Asked first, and refused where ⌘S is, since the row stops at once.
   */
  async function continueInOther(handle: ProjectHandle, id: number) {
    const p = get(projects).get(handle);
    const s = p?.sessions.find((x) => x.id === id);
    if (!p || !s) return;
    const from = agentOf(s.kind);
    if (!from) {
      flashNotice(`term #${id} has no conversation to continue — only a claude or a codex does.`, 4000);
      return;
    }
    const to = otherAgent(from);
    if (get(saves).get(id)) {
      flashToast("Already saving");
      return;
    }
    const host = slotOf(handle);
    // `to` is never "local" (`otherAgent`); a local coder runs `claude` anyway.
    const found = await agentStatus(host).then((st) => st[to === "codex" ? "codex" : "claude"].found, () => false);
    if (!found) {
      flashNotice(`${agentTitle(to)} isn't installed${host ? ` on ${hostName(host)}` : ""} — nothing to continue in.`, 6000);
      return;
    }
    const why = await saveCheck(handle, id).catch((e) => String(e));
    if (why) {
      flashToast(why);
      return;
    }
    const who = s.name ? `${rowLabel(s.kind, id)} (${s.name})` : rowLabel(s.kind, id);
    const ok = await confirm(
      `Continue ${who} in ${agentTitle(to)}?\n\n` +
        `It stops now and writes a handoff doc; then ${rowLabel(to, id)} takes its place ` +
        `on the same row and carries on from the doc.`,
      { title: `Continue in ${agentTitle(to)}`, kind: "info", okLabel: "Continue", cancelLabel: "Cancel" },
    );
    terminals.refocus();
    if (!ok) return;
    try {
      await continueInOtherAgent(handle, id);
    } catch (e) {
      flashNotice(`Could not continue ${rowLabel(s.kind, id)} in ${agentTitle(to)}: ${e}`, 8000);
    }
  }

  /**
   * `codex-wake`: the backend could not ring a codex through `codex queue`
   * (it has no thread id yet — docs/codex.md "Wake"), so it asks us to type
   * the wake line. Only into an idle codex whose box is EMPTY: over a draft
   * the line would be glued to the user's text, so that is refused — and the
   * refusal is reported, so the row shows it rather than mail silently not
   * arriving. One write, as a bracketed paste plus CR: codex's paste-burst
   * turns a plain `line\r` into a newline in the box, not a submit (measured,
   * codex 0.149.1).
   */
  async function codexWake({ handle, id, line }: CodexWakeEvent) {
    const state = (): string | null => {
      const p = get(projects).get(handle);
      const s = p?.sessions.find((x) => x.id === id);
      if (!p || !s || s.kind !== "codex" || s.exited || s.failed) return "not a running codex";
      if (saveStatusOf(handle, id)) return "it is being handed off";
      if (p.statuses.get(id) !== "waiting") return "it is not idle";
      return null;
    };
    const why = await inOrder(handle, id, async () => {
      const box = state() ? "none" : await terminals.promptBox(handle, id);
      const why = state() ?? (box === "draft" ? "a draft is in its box" : box === "none" ? "no input box on screen" : null);
      if (why) return why;
      const clean = line.replace(/[\x00-\x1f\x7f]/g, "");
      const sent = await sendBytes(handle, id, new TextEncoder().encode(`\x1b[200~${clean}\x1b[201~\r`));
      return sent ? null : "it did not reach it";
    });
    wakeTyped(handle, id, why == null, why ?? "").catch(() => {});
  }

  /**
   * Cycle sessions within the active project, in the order the sidebar shows
   * them — claudes, then terminals. What you see is what you cycle.
   *
   * Muted rows are *skipped*: muting says "stop putting this in front of me",
   * and a row you have to tab past is still in front of you. They stay
   * reachable by clicking, and they still hold focus if one is selected — from
   * there the walk below simply steps to the nearest unmuted row in the
   * direction of travel, so ⌘] out of a muted row lands where the eye expects
   * rather than at the end of the list.
   *
   * The walk starts *before* the head of the list when nothing is focused, so a
   * first ⌘] selects the top row rather than the second one.
   */
  function cycle(delta: number) {
    const h = get(activeProjectHandle);
    if (h == null) return;
    const all = displayOrder(get(projects).get(h)?.sessions ?? []);
    // Rows folded under a collapsed parent are out of sight, so out of the walk.
    const hidden = hiddenIds(all);
    const list = all.filter((s) => !hidden.has(s.id));
    const n = list.length;
    if (n === 0) return;
    const cur = get(activeId);
    const at = list.findIndex((s) => s.id === cur);
    const start = at >= 0 ? at : delta > 0 ? -1 : 0;
    for (let k = 1; k <= n; k++) {
      const next = list[(((start + delta * k) % n) + n) % n];
      // Everything muted (and the focused row among them): nothing to move to,
      // so the keystroke does nothing rather than reselecting a silenced row.
      if (next && !next.muted) {
        selectSession(next.id);
        return;
      }
    }
  }

  /** Cycle between open projects (⌘⇧[ / ⌘⇧]). */
  function cycleProject(delta: number) {
    const keys = get(hostProjects).map((p) => p.handle);
    if (keys.length < 2) return;
    const cur = get(activeProjectHandle);
    const idx = keys.findIndex((h) => h === cur);
    const next = keys[(idx + delta + keys.length) % keys.length];
    if (next != null) selectProject(next);
  }

  /**
   * Slide the active project one slot left/right in the tab bar (⌘⇧← / ⌘⇧→),
   * committing through the same path a drag does — so the new order is persisted
   * to `open.txt` and ⌘1–⌘9 remap with it.
   *
   * Clamped, not wrapped: the edges are a no-op. Moving is not cycling — a tab
   * teleporting from one end of the strip to the other reads as a mistake, and
   * the tab you just moved has to stay where your eye left it.
   */
  function moveProject(delta: number) {
    const order = get(hostProjects).map((p) => p.handle);
    const cur = get(activeProjectHandle);
    const from = order.findIndex((h) => h === cur);
    const to = from + delta;
    if (from < 0 || to < 0 || to >= order.length) return;
    order.splice(to, 0, ...order.splice(from, 1));
    applyProjectOrder(order);
  }

  /**
   * Slide the focused instance one row up/down in the sidebar (⌘⇧↑ / ⌘⇧↓) —
   * the Y-axis twin of `moveProject`, committing through the same path a drag
   * does, so the arrangement is persisted and ⌘[ / ⌘] cycle it in the new order.
   *
   * Clamped exactly like a drag: a row only trades places with its siblings
   * (same `hub_spawn` parent, or the other top-level rows of its block —
   * unmuted claudes / muted claudes / terminals), steps over a sibling's whole
   * family, carries its own along, and the ends are a no-op. Crossing a boundary could never stick anyway —
   * `displayOrder` re-applies on top of whatever order is committed — so a
   * clamped `to` that equals `from` is dropped here rather than round-tripping
   * an order that changes nothing.
   */
  function moveInstance(delta: number) {
    const list = get(sessions); // already in display order
    const cur = get(activeId);
    const from = list.findIndex((s) => s.id === cur);
    if (from < 0) return;
    const to = stepSlot(list, from, delta);
    if (to === from) return;
    applySessionOrder(dragOrder(list, from, to));
  }

  async function handleMenu(id: string) {
    const h = get(activeProjectHandle);
    // Any other command answers the ⌘T offer with "neither"; two dialogs would
    // fight over the keyboard.
    if (offer && id !== "new_session") closeOffer();
    if (h != null && NEEDS_PROCESS.has(id)) {
      const row = rowOf(h, get(activeId));
      if (isEmptyRole(row)) {
        nobodyOn(row);
        // The check item ticked itself before we heard of it.
        if (id === "mute") syncMuteMenu(true);
        return;
      }
    }
    switch (id) {
      case "open_project":
        await pickAndOpen();
        break;
      case "close_project":
        if (h != null) await closeProjectHandle(h);
        break;
      case "next_project":
        cycleProject(1);
        break;
      case "prev_project":
        cycleProject(-1);
        break;
      case "move_project_right":
        moveProject(1);
        break;
      case "move_project_left":
        moveProject(-1);
        break;
      case "new_session":
        if (h != null) await newClaude();
        break;
      case "new_codex_session":
        if (h != null) await newSession("codex");
        break;
      case "new_local_coder":
        if (h != null) await newSession("local");
        break;
      case "local_coder_connect":
        // A remote host's tab connects that host.
        localCoderDialog = { mode: "connect", host: get(activeHost), retry: false };
        break;
      case "local_coder_invite":
        localCoderDialog = { mode: "invite", host: 0, retry: false };
        break;
      case "local_coder_keys":
        localCoderDialog = { mode: "keys", host: 0, retry: false };
        break;
      case "new_terminal":
        if (h != null) await newTerminal();
        break;
      case "continue_other_agent": {
        const cur = get(activeId);
        if (h != null && cur != null) await continueInOther(h, cur);
        break;
      }
      case "close_session": {
        const cur = get(activeId);
        if (h != null && cur != null) closeInstance(h, cur);
        break;
      }
      case "restart": {
        const cur = get(activeId);
        if (h != null && cur != null) await restartInstance(h, cur);
        break;
      }
      case "load_session":
        if (h != null) loadFor = h;
        break;
      case "remote_control":
        // A remote tab in front: that host's Remote Control (devices, pairing).
        remoteFor = get(activeHost);
        break;
      case "ask_all":
        // A remote tab in front: that host's claudes.
        askAllHost = get(activeHost);
        break;
      case "connect_host":
        showConnect = true;
        break;
      case "next_host":
        cycleHost(1);
        break;
      case "prev_host":
        cycleHost(-1);
        break;
      case "save_session": {
        const cur = get(activeId);
        if (h != null && cur != null) saveInstance(h, cur);
        break;
      }
      case "rename": {
        const cur = get(activeId);
        if (h != null && cur != null) {
          const s = get(sessions).find((x) => x.id === cur);
          rename.set({ handle: h, id: cur, value: s?.name ?? "" });
        }
        break;
      }
      case "mute": {
        const cur = get(activeId);
        if (h != null && cur != null) {
          const s = get(sessions).find((x) => x.id === cur);
          muteSession(cur, !s?.muted);
        } else {
          // Nothing focused: the check item already toggled itself on click, so
          // put it back rather than leaving a tick with nothing behind it.
          syncMuteMenu(true);
        }
        break;
      }
      case "secrets": {
        const cur = get(activeId);
        if (h != null && cur != null) openSecrets(h, cur);
        break;
      }
      case "explain":
        if (h != null) showExplain(h, get(activeId));
        break;
      case "pin_selection": {
        const cur = get(activeId);
        if (h != null && cur != null) pinSelection(h, cur);
        else openPanel("pins");
        break;
      }
      // ⌘⇧B: the side panel's Board tab. ⌘⇧A: the same tab with the first
      // open question (the focused claude's first) expanded in its strip.
      case "show_board":
        openPanel("board");
        break;
      case "show_docs":
        openPanel("docs");
        break;
      case "show_roles":
        openPanel("roles");
        break;
      case "show_questions":
        if (h != null) showQuestion(h);
        else openPanel("board");
        break;
      case "request_compact": {
        const cur = get(activeId);
        if (h == null || cur == null) break;
        if (isRemote(h)) {
          // ⌘⇧K's state machine runs in the host's own window.
          hostFrontendAction(slotOf(h), h, cur, "compact").catch((e) => flashToast(String(e)));
          break;
        }
        const why = saveStatusOf(h, cur) ? "That claude was handed off and stopped" : toggleCompact(h, cur);
        if (why) flashToast(why);
        break;
      }
      case "wrap_up": {
        const cur = get(activeId);
        if (h != null && cur != null) wrapUpInstance(h, cur);
        break;
      }
      case "close_idle_terminals":
        idleHost = get(activeHost);
        break;
      case "messages":
        showMessages.update((v) => !v);
        break;
      case "minimize":
        // Custom item (muda hard-binds the predefined one to ⌘M, which is Mute).
        await getCurrentWindow().minimize();
        break;
      case "quit":
        // Linux Super+Q (lib/linuxKeys.ts). On macOS ⌘Q is the predefined menu
        // item and never reaches here.
        await quitApp();
        break;
      case "check_updates":
        // Manual: reports "up to date" and network errors too, unlike the
        // periodic check which stays silent on both.
        await checkForUpdate(true);
        break;
      case "full_disk_access":
        await openFda();
        break;
      case "live_token":
        // The settings of the machine being looked at: a remote host's tab edits that host.
        liveTokenHost = get(activeHost);
        break;
      case "system_replace":
        // Same as Live Token: a remote host's tab edits that host's rules.
        systemReplaceHost = get(activeHost);
        break;
      case "next":
        cycle(1);
        break;
      case "prev":
        cycle(-1);
        break;
      case "move_instance_up":
        moveInstance(-1);
        break;
      case "move_instance_down":
        moveInstance(1);
        break;
      default:
        // ⌘1–⌘9 → the Nth open project, in tab-bar order (the projects Map's
        // insertion order, which is what ProjectTabBar renders).
        if (id.startsWith("project_")) {
          const n = parseInt(id.slice("project_".length), 10);
          const h2 = get(hostProjects)[n - 1]?.handle;
          if (h2 != null && h2 !== h) selectProject(h2);
        }
    }
  }

  /**
   * Commands chosen in ⌘P run through `handleMenu` — the same string-keyed switch
   * the native menu feeds — so the palette owns no second implementation of any
   * command and cannot drift from the menu.
   *
   * Closing the overlay drops keyboard focus, and most commands don't take it
   * anywhere, so the terminal has to be handed it back. The exceptions are the
   * commands whose whole job is to put focus somewhere else: `rename` and
   * `messages` open their own focus-taking UI, and `open_project` opens a native
   * folder dialog. Refocusing the terminal after those would fight them.
   */
  const PALETTE_KEEPS_FOCUS = new Set(["rename", "save_session", "messages", "open_project", "remote_control", "connect_host", "ask_all"]);
  async function runPaletteAction(id: string) {
    showPalette.set(false);
    await handleMenu(id);
    if (!PALETTE_KEEPS_FOCUS.has(id)) terminals.refocus();
  }

  function onGlobalKey(e: KeyboardEvent) {
    // ⌘P / Ctrl+P toggles the command palette (projects, sessions, commands). Not a
    // menu accelerator, so it reaches the webview; preventDefault stops the print
    // dialog.
    // Not on Linux: Super+P is claimed in lib/linuxKeys.ts, and Ctrl+P there is
    // the shell's previous-history key.
    if (!IS_LINUX && (e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "p") {
      e.preventDefault();
      if (get(projects).size > 0 || get(hosts).size > 0) showPalette.update((v) => !v);
      return;
    }
    // ⌘⇧[ / ⌘⇧] — Next/Previous Project. These ARE declared as menu accelerators
    // (menu.rs) and the menu shows them, but they were REPORTED not to fire while
    // their unshifted twins ⌘[ / ⌘] (sessions) work. Not measured: the suspected
    // cause is AppKit matching a key equivalent against the event's *shifted*
    // character, so an item whose keyEquivalent is "]" never matches a ⌘⇧] whose
    // character is "}" — letters survive it because AppKit case-folds them and
    // punctuation has no case to fold. Treat that as the hypothesis, not the
    // finding; what is certain is only that the menu path did not reach here.
    //
    // Catching it in the webview rather than re-keying the menu keeps the
    // advertised shortcut true, and is safe either way: a key equivalent AppKit
    // *does* match is consumed by the menu and never reaches the webview, so this
    // arm cannot double-fire — it simply stops seeing the key.
    // ⌘⌥[ / ⌘⌥] — Previous/Next Host. Declared in the menu too; Option turns
    // the bracket into another character (“ / ‘), so the physical key decides,
    // as for ⌘⇧[ / ⌘⇧] below.
    if (e.metaKey && e.altKey && !e.shiftKey && !e.ctrlKey) {
      const back = e.code === "BracketLeft";
      if (back || e.code === "BracketRight") {
        e.preventDefault();
        cycleHost(back ? -1 : 1);
        return;
      }
      // ⌘⌥T — New Codex Session, ⌘⌥S — Continue in Claude/Codex. Declared in
      // the menu too; Option turns the letter into † / ß, so the physical key
      // decides here, and a key the menu takes never reaches this arm.
      if (e.code === "KeyT" || e.code === "KeyS") {
        e.preventDefault();
        void handleMenu(e.code === "KeyT" ? "new_codex_session" : "continue_other_agent");
        return;
      }
      // ⌘⌥W — Wrap Up, the same way.
      if (e.code === "KeyW") {
        e.preventDefault();
        void handleMenu("wrap_up");
        return;
      }
      // ⌘⌥L — New Local Coder, the same way (Option turns L into ¬).
      if (e.code === "KeyL") {
        e.preventDefault();
        void handleMenu("new_local_coder");
        return;
      }
    }
    if (e.metaKey && e.shiftKey && !e.altKey && !e.ctrlKey) {
      // ⌘⇧P — Pin Selection. Declared in the menu too; if the menu takes the
      // key it never reaches here, so this cannot double-fire (see below).
      if (e.code === "KeyP") {
        e.preventDefault();
        void handleMenu("pin_selection");
        return;
      }
      // ⌘⇧E — Explain (the side panel's chat tab), claimed here for the same reason.
      if (e.code === "KeyE") {
        e.preventDefault();
        void handleMenu("explain");
        return;
      }
      // ⌘⇧B / ⌘⇧A — the Board tab / its first question, claimed here
      // for the same reason.
      if (e.code === "KeyB" || e.code === "KeyA") {
        e.preventDefault();
        void handleMenu(e.code === "KeyB" ? "show_board" : "show_questions");
        return;
      }
      // ⌘⇧F — the Docs tab, claimed here for the same reason.
      if (e.code === "KeyF") {
        e.preventDefault();
        void handleMenu("show_docs");
        return;
      }
      // ⌘⇧L — the Roles tab, claimed here for the same reason.
      if (e.code === "KeyL") {
        e.preventDefault();
        void handleMenu("show_roles");
        return;
      }
      // ⌘⇧K — Request Compact, claimed here for the same reason.
      if (e.code === "KeyK") {
        e.preventDefault();
        void handleMenu("request_compact");
        return;
      }
      // ⌘⇧D — Ask All Claudes, likewise.
      if (e.code === "KeyD") {
        e.preventDefault();
        void handleMenu("ask_all");
        return;
      }
      // `code` is the physical key — `key` is "}"/"{" here, and layout-dependent.
      const back = e.code === "BracketLeft";
      if (back || e.code === "BracketRight") {
        e.preventDefault();
        cycleProject(back ? -1 : 1);
        return;
      }
      // ⌘⇧← / ⌘⇧→ — Move Project Left/Right. Also declared as menu accelerators,
      // and unlike the brackets those DO fire — but only while focus is outside
      // the terminal. With the terminal focused the keys land on xterm's hidden
      // textarea, where ⌘⇧←/→ is a standard AppKit text-selection command
      // (`moveToLeftEndOfLineAndModifySelection:`); WebKit performs it and
      // reports the event handled, so AppKit never falls through to the main
      // menu. A DOM keydown runs *before* that default action, so claiming the
      // key here is what makes the shortcut work with the terminal focused —
      // which is where focus almost always is.
      const left = e.code === "ArrowLeft";
      if ((left || e.code === "ArrowRight") && !inTextField(e.target)) {
        e.preventDefault();
        moveProject(left ? -1 : 1);
        return;
      }
      // ⌘⇧↑ / ⌘⇧↓ — Move Instance Up/Down, the same story one axis over:
      // declared in the menu, but with the terminal focused the keys are
      // AppKit's `moveUp/DownAndModifySelection:` on xterm's hidden textarea
      // and never fall through to the main menu.
      const up = e.code === "ArrowUp";
      if ((up || e.code === "ArrowDown") && !inTextField(e.target)) {
        e.preventDefault();
        moveInstance(up ? -1 : 1);
      }
    }
  }

  /**
   * A field where ⌘⇧ + an arrow really is a selection gesture — the rename box,
   * the palette's query — so the shortcut must be left alone there.
   *
   * xterm's helper textarea is deliberately excluded: it is not a text field you
   * can see or edit, it's how the terminal receives keys, and its selection is
   * never rendered. Stealing the key there costs nothing.
   */
  function inTextField(target: EventTarget | null): boolean {
    const el = target as HTMLElement | null;
    if (!el?.tagName) return false;
    const editable =
      el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.isContentEditable;
    return editable && !el.classList.contains("xterm-helper-textarea");
  }

  onMount(() => {
    const unlisteners: Array<Promise<() => void>> = [];

    unlisteners.push(
      listen<string>("menu", (e) => handleMenu(e.payload)),
      // A restart that keeps every session (`ptyd.rs`): hand over each pane's
      // screen, so the next app repaints it exactly.
      listen("ptyd-snapshot", async () => {
        try {
          await saveSnapshots(await terminals.snapshotAll());
        } catch (err) {
          console.error("pane snapshots failed:", err);
        }
      }),
      // Text typed into an agent drew no reaction, though it redraws when asked:
      // is its own prompt on screen (`typing.rs`)?
      listen<SessionExitedEvent>("typing-check", async (e) => {
        const { handle, id } = e.payload;
        const box = await terminals.promptBox(handle, id);
        void typingChecked(handle, id, box !== "none" && !dialogOpen(handle, id));
      }),
      listen<SessionExitedEvent>("pane-refresh", (e) => terminals.refresh(e.payload.handle, e.payload.id)),
      listen<RemoteTypeEvent>("remote-type", (e) => remoteType(e.payload)),
      listen<RemoteKeyEvent>("remote-key", (e) => remoteKey(e.payload)),
      listen<RemoteKeysEvent>("remote-keys", (e) => remoteKeys(e.payload)),
      listen<RemoteActionEvent>("remote-action", (e) => remoteAction(e.payload)),
      listen<RemoteReorderEvent>("remote-reorder", (e) => remoteReorder(e.payload)),
      listen<HubUpdateEvent>("hub-update", (e) => {
        applyHubFor(e.payload.handle, e.payload.snapshot);
        autoCompactTick(e.payload.handle);
      }),
      // `handed-off`: ⌘⌥S finished and the row runs the other agent now, so it
      // is live again — not a save to show (`session-restarted` rebinds the pane).
      listen<SaveProgressEvent>("save-progress", (e) =>
        e.payload.state === "handed-off" ? clearSaveState(e.payload.handle, e.payload.id) : applySaveProgress(e.payload),
      ),
      listen<CodexWakeEvent>("codex-wake", (e) => codexWake(e.payload)),
      // Every window holding a restarted row rebinds it from this one event:
      // this Mulpex's own panes reattach to the new PTY; a remote host's mirror
      // is re-snapshotted by its host instead.
      listen<SessionExitedEvent>("session-restarted", (e) => {
        dropCompact(e.payload.handle, e.payload.id);
        if (!isRemote(e.payload.handle)) terminals.reattach(e.payload.handle, e.payload.id);
      }),
      // The PTY daemon died and every instance with it; the backend already
      // resumed what it could (`recover_lost_daemon`). `slot` is set when it
      // happened on a remote host this window is driving.
      listen<{ pid: number | null; lost: number; resumed: number; at: number; slot?: number }>("daemon-lost", (e) =>
        showDaemonLost(e.payload, e.payload.slot ? hostName(e.payload.slot) : null),
      ),
      listen<SessionExitedEvent>("pins-changed", (e) => void reloadPins(e.payload.handle, e.payload.id)),
      // The Board changed — by a claude, a remote desktop, the phone, or a message delivered.
      // An open page's "← utils" link: home is the list here.
      listen("docs-back", () => {
        const h = get(activeProjectHandle);
        if (h != null) closePage(h);
        terminals.refocus();
      }),
      listen<{ handle: ProjectHandle }>("docs-changed", (e) => void loadDocs(e.payload.handle)),
      listen<{ handle: ProjectHandle }>("roles-changed", (e) => void loadRoles(e.payload.handle)),
      listen<{ handle: ProjectHandle }>("board-changed", (e) => void loadBoard(e.payload.handle)),
      listen<{ handle: ProjectHandle }>("questions-changed", (e) => void loadQuestions(e.payload.handle)),
      // A remote desktop opened, closed or reordered a project here.
      listen<WorkspaceInfo>("projects-changed", (e) => void applyWorkspace(0, e.payload)),
      // A remote desktop starting to mirror one of this Mulpex's panes.
      listen<{ rid: string; handle: ProjectHandle; id: number }>("host-serialize", async (e) => {
        const { rid, handle, id } = e.payload;
        const r = await terminals.serialize(handle, id);
        void remoteSnapshotReply(rid, r?.data ?? null, r?.offset ?? 0, r?.cols ?? 0, r?.rows ?? 0);
      }),
      // A remote desktop took (or gave back) this Mulpex's geometry.
      listen<{ cols: number; rows: number; owner: string | null }>("geometry-changed", (e) => {
        const { cols, rows, owner } = e.payload;
        geometryDriver.set(owner);
        terminals.setLock(owner ? { cols, rows } : null);
      }),
      listen<ExplainProgressEvent>("explain-progress", (e) => applyExplainProgress(e.payload)),
      listen<BroadcastSummaryEvent>("broadcast-summary", (e) => applySummaryEvent(e.payload)),
      listen<SessionExitedEvent>("session-exited", (e) => {
        terminals.dispose(e.payload.handle, e.payload.id);
        clearSaveState(e.payload.handle, e.payload.id);
        dropPins(e.payload.handle, e.payload.id);
        dropExplains(e.payload.handle, e.payload.id);
        dropCompact(e.payload.handle, e.payload.id);
      }),
      listen<SessionsChangedEvent>("sessions-changed", async (e) => {
        const { handle, sessions: list } = e.payload;
        const wasEmpty = isEmptyRole(rowOf(handle, get(projects).get(handle)?.activeSessionId));
        setSessionsFor(handle, list);
        const cur = get(projects).get(handle)?.activeSessionId ?? null;
        if (cur == null || !list.some((s) => s.id === cur)) {
          const first = (list.find((s) => !isEmptyRole(s)) ?? list[0])?.id ?? null;
          setActiveSession(handle, first);
          if (handle === get(activeProjectHandle)) {
            if (first != null) selectSession(first);
            else terminals.focus(handle, -1);
          }
        }
        // New xterms (e.g. hub_spawn children) mount hidden; refit brings them —
        // and their PTYs, spawned at the default size — to the shared geometry,
        // even for a background project.
        await tick();
        // The role in front was started, or left: its pane, or its card.
        if (cur != null && handle === get(activeProjectHandle) && cur === get(activeId) && isEmptyRole(rowOf(handle, cur)) !== wasEmpty)
          focusPane(handle, cur);
        terminals.refit();
      }),
      // Drop files/folders onto the window to type their paths at the prompt.
      // Tauri's webview-level drag-drop (`dragDropEnabled`, on by default)
      // swallows the native drop before the DOM sees it, so xterm never gets a
      // `drop` event and this handler is the only place a drop can be honoured.
      getCurrentWebview().onDragDropEvent((ev) => {
        if (ev.payload.type !== "drop") return;
        // An open Board card takes images dropped on the side panel; the
        // position is physical pixels, the panel's rect CSS ones.
        const r = window.devicePixelRatio || 1;
        if (takeDrop(ev.payload.paths, ev.payload.position.x / r, ev.payload.position.y / r)) return;
        dropPaths(ev.payload.paths);
      }),
    );

    // Headless testing only (`MULPEX_DEBUG_DUMP`): every pane's buffer to disk.
    let dumpTimer: ReturnType<typeof setInterval> | undefined;
    const driveLog: string[] = [];
    void invoke<boolean>("debug_dump_enabled").then((on) => {
      if (!on) return;
      dumpTimer = setInterval(async () => {
        for (const d of await terminals.dumpAll()) void invoke("debug_dump", { name: d.key, text: d.text });
        // What the window shows, for a test that can't look at it.
        const ui = {
          activeHost: get(activeHost),
          activeProject: get(activeProjectHandle),
          activeSession: get(activeId),
          hosts: [...get(hosts).values()].map((h) => ({ slot: h.slot, name: h.name, state: h.state, error: h.error, geo: h.geo, update: h.update, version: h.version, wire: h.wire })),
          projects: [...get(projects).values()].map((p) => ({ handle: p.handle, name: p.name, dir: p.dir, sessions: p.sessions.map((s) => s.id) })),
          text: [...document.querySelectorAll(".empty, .banner, .driven, .toast, .notice, [role=dialog], [role=menu]")].map((e) => e.textContent?.trim()),
          rows: [...document.querySelectorAll<HTMLElement>(".sidebar .row, .sidebar .group")].map((e) => e.innerText.replace(/\s+/g, " ").trim()),
          pane: document.querySelector<HTMLElement>("main .card")?.innerText ?? null,
          panelTab: get(panelTab),
          panelTabShown: document.querySelector<HTMLElement>("[aria-label='Side panel'] [role=tab][aria-selected=true]")?.innerText ?? null,
          explainBox: document.querySelector<HTMLTextAreaElement>("[aria-label=Explain] textarea:last-of-type")?.value ?? null,
          panel: document.querySelector<HTMLElement>(".roles")?.innerText ?? null,
          dialogs: { pickerHost, showConnect, renameHostFor: renameHostFor?.slot ?? null },
          compactsHeld: get(compactsHeld),
        };
        void invoke("debug_dump", { name: "ui", text: JSON.stringify(ui, null, 1) });
        // One queued action per tick: a click (by selector and text), a menu
        // id, or text typed into the focused field.
        const raw = await invoke<string | null>("debug_drive_take");
        if (!raw) return;
        const a = JSON.parse(raw);
        try {
          await drive(a);
          driveLog.push(`ok ${raw}`);
          void invoke("debug_dump", { name: "drive-log", text: driveLog.join("\n") });
        } catch (e) {
          void invoke("debug_dump", { name: "drive-error", text: String((e as Error)?.stack ?? e) });
        }
      }, 700);
    });
    async function drive(a: any) {
        if (a.menu) await handleMenu(a.menu);
        if (a.click) {
          const el = [...document.querySelectorAll<HTMLElement>(a.click)].find((e) => !a.text || e.textContent?.includes(a.text));
          if (a.context) el?.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 10, clientY: 10 }));
          else el?.click();
        }
        if (a.focus) document.querySelector<HTMLElement>(a.focus)?.focus();
        if (a.type != null) {
          const el = document.activeElement as HTMLInputElement | HTMLTextAreaElement | null;
          if (el && "value" in el) {
            el.value = a.type;
            el.dispatchEvent(new Event("input", { bubbles: true }));
          }
        }
        if (a.invoke) {
          const r = await Promise.race([
            invoke(a.invoke, a.args ?? {}).then((v) => `ok ${JSON.stringify(v)}`, (e) => `err ${e}`),
            new Promise((res) => setTimeout(() => res("timeout 3s"), 3000)),
          ]);
          driveLog.push(`invoke ${a.invoke} → ${r}`);
        }
        if (a.termInput != null) terminals.inputActive(a.termInput);
        if (a.rawInput != null) {
          const h = get(activeProjectHandle);
          const id = get(activeId);
          driveLog.push(`rawInput h=${h} id=${id}`);
          if (h != null && id != null) {
            const r = await Promise.race([
              sendBytes(h, id, new TextEncoder().encode(a.rawInput)).then((ok) => (ok ? "ok" : "err")),
              new Promise((res) => setTimeout(() => res("timeout 3s"), 3000)),
            ]);
            driveLog.push(`sendBytes → ${r}`);
          }
        }
        if (a.key) (document.activeElement ?? window).dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, ...a.key }));
    }

    const onResize = () => terminals.refit();
    window.addEventListener("resize", onResize);

    // Check at startup, then every 6h. Silent unless something is actually
    // available — a failed check never surfaces on this path.
    const stopUpdateChecks = startUpdateChecks();
    void checkFda();

    // Dock badge + "a claude needs you" notifications. Clicking a banner routes
    // through the same select path as clicking the sidebar row, so it lands on
    // the pane with the question rather than merely raising the window.
    let stopAttention: (() => void) | null = null;
    let stopHosts: (() => void) | null = null;
    // Before the hosts connect: each one's "Wake all" offer is read as it does.
    const stopCheckpoint = initCheckpointEvents();
    initAttention(focusInstance).then((stop) => {
      stopAttention = stop;
    });

    // Linux has no native menu: the webview claims the Super shortcuts itself.
    // Loaded only there, so macOS never even fetches the module.
    let stopLinuxKeys: (() => void) | undefined;
    if (IS_LINUX) {
      void import("./lib/linuxKeys").then(({ installLinuxKeys }) => {
        stopLinuxKeys = installLinuxKeys(
          (id) => void handleMenu(id),
          () => {
            if (get(projects).size > 0 || get(hosts).size > 0) showPalette.update((v) => !v);
          },
        );
      });
    }

    (async () => {
      const ws = await bootstrap();
      // BEFORE any TerminalView mounts. Restored sessions' PTYs have been running
      // since before the window painted, and `attach_session` flushes everything
      // they printed — so each xterm has to be built at the size those bytes were
      // rendered for. Building at xterm's 80x24 default and resizing afterwards
      // corrupts the pane permanently; see `terminals.ts::create`.
      terminals.setGeometry(ws.cols, ws.rows);
      await terminals.start();
      if (ws.geometry_owner) {
        geometryDriver.set(ws.geometry_owner);
        terminals.setLock({ cols: ws.cols, rows: ws.rows });
      }
      if (ws.projects.length) {
        for (const info of ws.projects) {
          await bootstrapProject(info, info.handle === ws.active);
        }
      } else {
        recents = await listRecentProjects();
      }
      // Remote hosts: their cached tabs now, each one's live ones as it connects.
      stopHosts = await initHosts({ bootstrapProject, dropProject, afterChange: afterHostChange });
      if (!ws.projects.length && get(hosts).size > 0) selectHost([...get(hosts).keys()].sort((a, b) => a - b)[0]);
      ready = true;
      // After a checkpointed update: offer to wake the claudes that stopped.
      void checkResume();
      // Non-blocking: the probe shells out to the login shell, so let the UI
      // paint first. Only matters for the picker's banner.
      const st = await agentStatus();
      claude = st.claude;
      codex = st.codex;
    })();

    return () => {
      window.removeEventListener("resize", onResize);
      clearInterval(dumpTimer);
      stopUpdateChecks();
      stopAttention?.();
      stopHosts?.();
      stopCheckpoint();
      stopLinuxKeys?.();
      unlisteners.forEach((p) => p.then((f) => f()));
    };
  });
</script>

<svelte:window onkeydown={onGlobalKey} />

{#if IS_LINUX}
  <!-- Linux has no native menu; this is the Mac's, in the window. -->
  <MenuBar
    onmenu={(id) => void handleMenu(id)}
    onedit={(kind) => void import("./lib/linuxKeys").then((m) => m.editAction(kind))}
  />
{/if}

{#if ready && ($projects.size > 0 || $hosts.size > 0)}
  <div class="shell">
    <ProjectTabBar
      onselect={selectProject}
      onclose={closeProjectHandle}
      onadd={pickAndOpen}
      onreorder={applyProjectOrder}
      onhost={selectHost}
      onhostmenu={openHostMenu}
      onmenu={openProjectMenu}
    />
    <TopBar onremote={() => (remoteFor = 0)} />
    <aside class="sidebar">
      <InstanceList
        onselect={selectSession}
        onmute={muteSession}
        oncollapse={collapseSession}
        onreorder={applySessionOrder}
        onnest={(from, target) => void nestSession(from, target)}
        onunnest={(from, at) => void unnestSession(from, at)}
        oncontext={openRowMenu}
        oncontextempty={openEmptyMenu}
        onsaveretry={retrySave}
        onsave={(id) => {
          const h = get(activeProjectHandle);
          if (h != null) saveInstance(h, id);
        }}
        onrestart={(id) => {
          const h = get(activeProjectHandle);
          if (h != null) void restartInstance(h, id);
        }}
      />
      <HubPanel />
    </aside>
    <main class="pane">
      <TerminalPane
        onsaveretry={retrySave}
        onrestart={(id) => {
          const h = get(activeProjectHandle);
          if (h != null) void restartNow(h, id);
        }}
        onsaveclose={(id) => {
          const h = get(activeProjectHandle);
          if (h != null) closeInstance(h, id);
        }}
      />
    </main>
    <BottomBar onlivetoken={() => (liveTokenHost = get(activeHost))} />
  </div>
  {#if $showPalette}
    <CommandPalette
      onproject={(h) => {
        showPalette.set(false);
        selectProject(h);
      }}
      onsession={(id) => {
        showPalette.set(false);
        selectSession(id);
      }}
      onaction={runPaletteAction}
      onclose={() => showPalette.set(false)}
    />
  {/if}
  {#if $showMessages}
    <MessageReader onclose={() => showMessages.set(false)} />
  {/if}
  {#if $rename}
    <RenameDialog />
  {/if}
  {#if $saveDialog}
    <SaveDialog />
  {/if}
  {#if $roleDialog}
    <RoleDialog onnew={takeRow} />
  {/if}
  {#if pickerHost != null}
    <RemoteProjectPicker
      host={pickerHost}
      onclose={() => {
        pickerHost = null;
        terminals.refocus();
      }}
      onopen={(path, host) => {
        // The host comes from the picker itself: closing it first would
        // leave nothing to read it from, and the project opened on this Mac.
        pickerHost = null;
        void openOrFocusProject(path, host);
      }}
    />
  {/if}
  {#if renameHostFor}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="host-rename" onclick={() => (renameHostFor = null)}>
      <!-- svelte-ignore a11y_autofocus -->
      <input
        autofocus
        value={renameHostFor.value}
        onclick={(e) => e.stopPropagation()}
        onkeydown={(e) => {
          const t = renameHostFor;
          if (e.key === "Escape") renameHostFor = null;
          if (e.key === "Enter" && t) {
            void renameHost(t.slot, (e.currentTarget as HTMLInputElement).value);
            renameHostFor = null;
            terminals.refocus();
          }
        }}
      />
    </div>
  {/if}
  {#if remoteFor != null}
    <RemoteDialog
      host={remoteFor}
      onclose={() => {
        remoteFor = null;
        terminals.refocus();
      }}
    />
  {/if}
  {#if askAllHost != null}
    <BroadcastDialog
      host={askAllHost}
      onclose={() => {
        askAllHost = null;
        terminals.refocus();
      }}
      onfocus={(h, id) => {
        askAllHost = null;
        focusInstance(h, id);
      }}
    />
  {/if}
  {#if showConnect}
    <ConnectHostDialog
      onclose={() => {
        showConnect = false;
        terminals.refocus();
      }}
      onpaired={(st) => {
        showConnect = false;
        selectHost(st.slot);
      }}
    />
  {/if}
  {#if secretsFor}
    <SecretsDialog
      handle={secretsFor.handle}
      id={secretsFor.id}
      onclose={() => {
        secretsFor = null;
        terminals.refocus();
      }}
      onsent={(keys) => {
        const t = secretsFor;
        secretsFor = null;
        if (t) sendSecretsTag(t.handle, t.id, keys);
        terminals.refocus();
      }}
    />
  {/if}
  {#if liveTokenHost != null}
    <LiveTokenDialog
      host={liveTokenHost}
      hostLabel={liveTokenHost > 0 ? hostName(liveTokenHost) : null}
      onclose={() => {
        liveTokenHost = null;
        terminals.refocus();
      }}
    />
  {/if}
  {#if localCoderDialog != null}
    {@const d = localCoderDialog}
    <LocalCoderDialog
      mode={d.mode}
      host={d.host}
      hostLabel={d.host > 0 ? hostName(d.host) : null}
      onconnected={() => {
        if (!d.retry) return;
        localCoderDialog = null;
        void newSession("local");
      }}
      onclose={() => {
        localCoderDialog = null;
        terminals.refocus();
      }}
    />
  {/if}
  {#if systemReplaceHost != null}
    <SystemReplaceDialog
      host={systemReplaceHost}
      hostLabel={systemReplaceHost > 0 ? hostName(systemReplaceHost) : null}
      project={systemReplaceProject}
      onclose={() => {
        systemReplaceHost = null;
        terminals.refocus();
      }}
    />
  {/if}
  {#if idleHost != null}
    <IdleTerminalsDialog
      host={idleHost}
      onclose={() => {
        idleHost = null;
        terminals.refocus();
      }}
    />
  {/if}
  {#if loadFor != null}
    <LoadDialog
      handle={loadFor}
      onclose={() => {
        loadFor = null;
        terminals.refocus();
      }}
      onloaded={(r) => {
        const h = loadFor;
        loadFor = null;
        if (h != null) void showLoaded(h, r);
      }}
    />
  {/if}
  {#if offer}
    <NewClaudeDialog
      handle={offer.handle}
      saves={offer.saves}
      onclose={closeOffer}
      onnew={() => {
        closeOffer();
        void newSession();
      }}
      onloaded={(r) => {
        const h = offer?.handle;
        offer = null;
        if (h != null) void showLoaded(h, r);
      }}
    />
  {/if}
  {#if ctx}
    <ContextMenu x={ctx.x} y={ctx.y} items={ctx.items} onclose={closeContextMenu} />
  {/if}
{:else if ready}
  {#if showConnect}
    <ConnectHostDialog
      onclose={() => (showConnect = false)}
      onpaired={(st) => {
        showConnect = false;
        selectHost(st.slot);
      }}
    />
  {/if}
  <ProjectPicker
    {recents}
    {claude}
    {codex}
    error={openError}
    onpick={pickAndOpen}
    onopen={openOrFocusProject}
  />
{/if}

<!-- Outside both branches AND ungated by `ready`: an update is equally relevant
     with a project open and sitting on the picker, and the card is fixed-position
     so it needs no slot in either layout.

     `ready` deliberately does NOT gate this. It flips only after bootstrap has
     walked every open project and built + attached an xterm for every session,
     serially — so with several projects restoring, the startup check would finish
     early and the banner still sit invisible for as long as that took. Measured:
     with zero projects the banner is up ~6s after launch; with three projects it
     was late enough to look like the launch check had simply not run. The card
     owns nothing that bootstrap provides, so it has no reason to wait for it. -->
<UpdateBanner />
<FdaBanner />
{#if $checkpointOpen}
  <CheckpointPanel onfocus={focusInstance} />
{/if}
<ResumeDialog
  onwoke={(n, host) =>
    flashToast(
      `Waking ${n} ${n === 1 ? "claude" : "claudes"}${host ? ` on ${hostName(host)}` : ""} as each one comes up…`,
    )}
/>

<style>
  .shell {
    display: grid;
    grid-template-columns: var(--sidebar-w) 1fr;
    grid-template-rows: auto auto 1fr auto;
    grid-template-areas:
      "tabs tabs"
      "top top"
      "side pane"
      "bottom bottom";
    height: 100%;
  }
  .sidebar {
    grid-area: side;
    display: grid;
    /* The hub panel is one line (Messages + an unread badge); the session list
       takes everything else. */
    grid-template-rows: 1fr auto;
    min-height: 0;
    background: var(--bg-sidebar);
    border-right: 1px solid var(--border);
  }
  /* Both rows scroll independently. Without min-height:0 a grid item's auto
     minimum lets it grow past its track instead of overflowing, and the
     `overflow-y: auto` inside InstanceList/HubPanel never engages. */
  .sidebar > :global(*) {
    min-height: 0;
  }
  .host-rename {
    position: fixed;
    inset: 0;
    z-index: 60;
    display: grid;
    place-items: start center;
    padding-top: 4rem;
    background: rgba(0, 0, 0, 0.4);
  }
  .host-rename input {
    width: min(20rem, 80vw);
    padding: 0.5rem 0.6rem;
    background: var(--bg-elev);
    color: var(--text);
    border: 1px solid var(--border-focus);
    border-radius: 6px;
    font: inherit;
  }
  .pane {
    grid-area: pane;
    min-width: 0;
    min-height: 0;
    background: var(--bg);
  }
</style>
