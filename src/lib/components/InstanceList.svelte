<script lang="ts">
  import { openPanel } from "../rightPanel";
  import { get } from "svelte/store";
  import { questions, showQuestion } from "../questions";
  import {
    sessions,
    statuses,
    ctx,
    tasks,
    activeId,
    hub,
    clampToGroup,
    dragOrder,
    canNest,
    saves,
    treeDepths,
    hiddenIds,
    descendantsOf,
    activeProject,
    activeProjectHandle,
    wakeStuck,
    isEmptyRole,
  } from "../stores";
  import { said, showRole, startRole, swapNow } from "../roles";
  import { roleHandover } from "../ipc";

  const onRole = (f: (h: number) => unknown) => {
    const h = get(activeProjectHandle);
    if (h != null) f(h);
  };

  /** The row's "?" badge: the Board tab with this claude's first question open. */
  function openQuestionsOf(id: number) {
    const h = get(activeProjectHandle);
    if (h == null) return;
    showQuestion(h, (get(questions).get(h) ?? []).find((q) => q.instance === id));
  }
  import type { SessionInfo, Status, WakeMark } from "../ipc";
  import Countdown from "./Countdown.svelte";
  import { rowLabel, runsClaudeCode } from "../agents";
  import { onMount } from "svelte";
  import { compactLines } from "../compact";

  let {
    onselect,
    onmute,
    oncollapse,
    onreorder,
    onnest,
    onunnest,
    oncontext,
    oncontextempty,
    onsaveretry,
    onrestart,
    onsave,
  }: {
    onselect: (id: number) => void;
    /** Toggle mute for any row, without selecting it first. */
    onmute: (id: number, muted: boolean) => void;
    /** Fold or unfold a row's `hub_spawn` family. */
    oncollapse: (id: number, collapsed: boolean) => void;
    /** Commit a new top-to-bottom order (session ids) after a drag. */
    onreorder: (ids: number[]) => void;
    /** Drop row `from` INTO row `target` (indexes into the displayed list). */
    onnest: (from: number, target: number) => void;
    /** Pull nested row `from` out to the top level, before row `at` (or at the
     *  end when `at` is the list length). */
    onunnest: (from: number, at: number) => void;
    /** Right-click on a row. Carries the row itself, not its id: the menu acts
     *  on the row you clicked, which is deliberately NOT the focused one. */
    oncontext: (e: MouseEvent, s: SessionInfo) => void;
    /** Right-click on the empty space below the rows. */
    oncontextempty: (e: MouseEvent) => void;
    /** Re-run a failed ⌘⌥S handoff for this row. */
    onsaveretry: (id: number) => void;
    /** ⌘⇧R this row (the ↻ badge) — the same confirm as the menu. */
    onrestart: (id: number) => void;
    /** ⌘S this row (the disk icon) — the same popup as the menu. */
    onsave: (id: number) => void;
  } = $props();

  function saveTitle(m: { at: number; changed: boolean }): string {
    const when = new Date(m.at * 1000).toLocaleString([], { dateStyle: "medium", timeStyle: "short" });
    return m.changed
      ? `Changed since it was saved (${when}) — click to save again`
      : `Saved ${when} — nothing new since. Click to save again`;
  }

  const SAVE_LABEL = {
    writing: "handing off…",
    checking: "handing off…",
    fixing: "handing off…",
    done: "handed off ✓",
    error: "handoff failed",
    "handed-off": "handed off ✓",
  } as const;

  const DOT: Record<Status, string> = {
    working: "var(--dot-working)",
    waiting: "var(--dot-ready)",
    needs: "var(--dot-needs)",
  };
  const LABEL: Record<Status, string> = {
    working: "working",
    waiting: "ready",
    needs: "needs you",
  };

  // Context window used: gray, then yellow at 50%, red at 75%. A muted row
  // stays gray — mute drops every attention signal.
  function ctxLevel(pct: number, muted: boolean): string {
    if (muted) return "";
    return pct >= 75 ? "crit" : pct >= 50 ? "warn" : "";
  }

  function statusOf(id: number): Status {
    return $statuses.get(id) ?? "waiting";
  }
  function waitOn(id: number): number | null {
    const w = $hub?.waiting.find((x) => x.id === id);
    return w ? w.holder : null;
  }
  /** How a row names itself. Instances and terminals draw from one id space, so
   *  the number alone is unambiguous — the word says which kind it is. */
  const label = (s: SessionInfo) => rowLabel(s.kind, s.id);

  /** A codex's wake mark (`StatusEntry.wake`, `wake.rs`). Mail reaches a codex
   *  only when the app rings it, so every ring shows: 🔔 while a ring is fresh
   *  (fading out over WAKE_FRESH_MS), and an amber ⚠ that stays for one that
   *  did not get through — never nothing, which would look like no mail. */
  const WAKE_FRESH_MS = 30_000;
  let now = $state(Date.now());
  onMount(() => {
    const t = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(t);
  });
  function wakeMark(id: number): { stuck: boolean; fade: number; title: string } | null {
    const m: WakeMark | undefined = $activeProject?.wake?.get(id);
    if (!m) return null;
    const when = new Date(m.atMs).toLocaleTimeString();
    const detail = m.detail ? `: ${m.detail}` : "";
    if (wakeStuck(m)) {
      const what = m.state === "refused" ? "Not woken" : "Rang, no answer";
      return { stuck: true, fade: 1, title: `${what} (${when})${detail} — it has unread mail. Retried every 30 s.` };
    }
    const age = now - m.atMs;
    if (age >= WAKE_FRESH_MS) return null;
    const what = m.state === "delivered" ? "Woken for new mail" : "Ringing for new mail";
    return { stuck: false, fade: 1 - age / WAKE_FRESH_MS, title: `${what} (${when})${detail}` };
  }

  /** How far each row is indented: a `hub_spawn` child sits one step under its
   *  spawner, at any depth. */
  const depths = $derived(treeDepths($sessions));
  /** Rows folded away under a collapsed parent: not drawn at all. */
  const hidden = $derived(hiddenIds($sessions));

  /** What a parent row shows about its family: how many rows it has, and —
   *  when folded — whether any of them is waiting on you, since that row is
   *  out of sight. Muted rows are silent here as everywhere. */
  /** Open async questions of row `id` (questions.ts). */
  const qopen = (id: number): number => $activeProject?.qopen?.get(id) ?? 0;

  function familyOf(id: number): { count: number; needs: boolean } {
    const kids = descendantsOf($sessions, id);
    return {
      count: kids.length,
      needs: kids.some(
        (k) =>
          !k.muted &&
          !k.failed &&
          ($statuses.get(k.id) === "needs" ||
            wakeStuck($activeProject?.wake?.get(k.id)) ||
            !!$activeProject?.deaf?.has(k.id) ||
            qopen(k.id) > 0),
      ),
    };
  }

  /** Indexes that move with the dragged row: it and its whole family, which
   *  `displayOrder` keeps right under it. */
  function inDrag(i: number): boolean {
    if (!dragging || dragIdx == null || i < dragIdx) return false;
    const d0 = depths.get($sessions[dragIdx].id) ?? 0;
    for (let j = dragIdx + 1; j <= i; j++) {
      if ((depths.get($sessions[j].id) ?? 0) <= d0) return false;
    }
    return true;
  }

  // ---- drag to reorder ----
  //
  // The same mechanism as ProjectTabBar, turned onto the Y axis: pointer events
  // rather than HTML5 drag-and-drop, because Tauri's webview-level drag-drop is
  // enabled (App.svelte relies on it for dropped paths) and intercepts drags
  // before the DOM sees them. Pointer capture also gives us the threshold below,
  // which HTML5 DnD can't express.
  //
  // Terminals drag like instances — one list, one behavior. Their position just
  // isn't persisted, because terminals themselves aren't (see CLAUDE.md).

  /** Row elements by index, for hit-testing the pointer against their midpoints. */
  let rowEls: HTMLElement[] = [];
  /** Index being dragged, or null when idle. */
  let dragIdx = $state<number | null>(null);
  /** Index it would land on — also drives the drop indicator. */
  let overIdx = $state<number | null>(null);
  /** Row the dragged one would be dropped INTO (drag-to-nest), or null. Set
   *  instead of `overIdx`, never together with it. */
  let nestIdx = $state<number | null>(null);
  /** Where a NESTED dragged row would be pulled out to the top level: before
   *  this row index, or `$sessions.length` for the end. Null when not. */
  let unnestAt = $state<number | null>(null);
  /** True only once the pointer has moved past the threshold. */
  let dragging = $state(false);
  let startY = 0;
  /** Swallow the click that ends a drag, so reordering never also selects. */
  let suppressClick = false;

  /** Which slot the pointer is over: first row whose midpoint it hasn't passed. */
  function indexAt(y: number): number {
    for (let i = 0; i < $sessions.length; i++) {
      const r = rowEls[i]?.getBoundingClientRect();
      if (r && y < r.top + r.height / 2) return i;
    }
    return $sessions.length - 1;
  }

  /** The row whose MIDDLE half the pointer is over — a drop there nests into
   *  it. The top and bottom quarters stay reorder slots, as before. */
  function nestTargetAt(y: number): number | null {
    for (let i = 0; i < $sessions.length; i++) {
      const r = rowEls[i]?.getBoundingClientRect();
      if (!r || y < r.top || y >= r.bottom) continue;
      const inMiddle = y >= r.top + r.height / 4 && y < r.bottom - r.height / 4;
      return inMiddle && dragIdx != null && canNest($sessions, dragIdx, i) ? i : null;
    }
    return null;
  }

  /** Un-nest spots, only for a dragged row that is nested: the top quarter of
   *  a top-level claude row (lands above it), or anywhere below the last row
   *  (lands at the end). The bottom edge of a child row stays a reorder within
   *  its family, so the two never claim the same spot. */
  function unnestTargetAt(y: number): number | null {
    if (dragIdx == null || (depths.get($sessions[dragIdx].id) ?? 0) === 0) return null;
    let lastBottom = -Infinity;
    for (let i = 0; i < $sessions.length; i++) {
      const r = rowEls[i]?.getBoundingClientRect();
      if (!r) continue;
      lastBottom = Math.max(lastBottom, r.bottom);
      if (y < r.top || y >= r.bottom) continue;
      const s = $sessions[i];
      const root = s.kind !== "shell" && !s.role && (depths.get(s.id) ?? 0) === 0;
      return root && y < r.top + r.height / 4 ? i : null;
    }
    return y >= lastBottom ? $sessions.length : null;
  }

  /** Where a plain reorder's line goes. Dragging UP lands the row before the
   *  target slot, so the line sits on the target's top edge; dragging DOWN lands
   *  it AFTER the target's whole family (`dragOrder`), so the line sits under
   *  the last visible row of that family. Always drawing the top edge put the
   *  line above a row the drop would land below. */
  const reorderLine = $derived.by((): { idx: number; below: boolean } | null => {
    if (!dragging || dragIdx == null || overIdx == null || overIdx === dragIdx) return null;
    if (overIdx < dragIdx) return { idx: overIdx, below: false };
    const d0 = depths.get($sessions[overIdx].id) ?? 0;
    let last = overIdx;
    for (let j = overIdx + 1; j < $sessions.length; j++) {
      if ((depths.get($sessions[j].id) ?? 0) <= d0) break;
      if (!hidden.has($sessions[j].id)) last = j;
    }
    return { idx: last, below: true };
  });

  /** The first row under the Roles block (a worker under a role is still in
   *  it), or -1 when there is no such block or nothing under it. */
  const underRoles = $derived(
    $sessions[0]?.role ? $sessions.findIndex((s) => !s.role && (depths.get(s.id) ?? 0) === 0) : -1,
  );

  /** The last row on screen — where the "lands at the end" line is drawn. */
  const lastVisible = $derived.by(() => {
    for (let i = $sessions.length - 1; i >= 0; i--) if (!hidden.has($sessions[i].id)) return i;
    return -1;
  });

  function onPointerDown(e: PointerEvent, i: number) {
    if (e.button !== 0) return; // left button only — right-click may open a menu
    dragIdx = i;
    startY = e.clientY;
    dragging = false;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }

  function onPointerMove(e: PointerEvent) {
    if (dragIdx == null) return;
    // A few px of slop: a plain click always wiggles slightly, and treating that
    // as a drag would make rows impossible to simply select.
    if (!dragging && Math.abs(e.clientY - startY) < 4) return;
    dragging = true;
    nestIdx = nestTargetAt(e.clientY);
    unnestAt = nestIdx == null ? unnestTargetAt(e.clientY) : null;
    // Clamped, not raw: the indicator must only ever appear where the row can
    // actually land (see stores.ts::clampToGroup).
    overIdx =
      nestIdx != null || unnestAt != null
        ? null
        : clampToGroup($sessions, dragIdx, indexAt(e.clientY));
  }

  function onPointerUp() {
    const from = dragIdx;
    const to = overIdx;
    const into = nestIdx;
    const out = unnestAt;
    const moved = dragging;
    dragIdx = null;
    overIdx = null;
    nestIdx = null;
    unnestAt = null;
    dragging = false;
    if (!moved) return;
    suppressClick = true;
    if (from != null && into != null) {
      onnest(from, into);
      return;
    }
    if (from != null && out != null) {
      onunnest(from, out);
      return;
    }
    if (from == null || to == null || from === to) return;
    onreorder(dragOrder($sessions, from, to));
  }

  function selectUnlessDragged(id: number) {
    if (suppressClick) {
      suppressClick = false;
      return;
    }
    onselect(id);
  }
</script>

<!-- `$sessions` is already in display order (claudes first with muted sunk to the
     bottom of them, then terminals; creation order preserved within each block)
     — see stores.ts::displayOrder. -->
<!-- The empty-space menu hangs off the container. Rows stop the event before it
     gets here, so this only ever fires on the gap below the last row (or on a
     project with no sessions at all, where it is the only way to right-click
     anything). -->
<div
  class="list"
  role="presentation"
  oncontextmenu={(e) => {
    e.preventDefault();
    oncontextempty(e);
  }}
>
  {#each $sessions as s, i (s.id)}
    {@const st = statusOf(s.id)}
    {@const sv = $saves.get(s.id)}
    {@const cl = $compactLines.get(s.id)}
    <!-- The rule between the two blocks. Drawn from the first terminal rather
         than emitted once after the loop, so it lands in the right place no
         matter how the list is ordered, and only when there is actually a claude
         above it to separate from. -->
    {#if i === 0 && s.role}
      <div class="group">Roles</div>
    {/if}
    {#if i === underRoles || (s.kind === "shell" && i > 0 && $sessions[i - 1].kind !== "shell")}
      <div class="split" aria-hidden="true"></div>
    {/if}
    <!-- A muted row drops every attention signal — dot, status word, ⏳ — and
         carries 🔇 instead, so "dimmed" reads as "you silenced this" rather than
         "this one died". The mute toggle is a sibling of the select button, not
         nested inside it (a button inside a button is invalid HTML). -->
    {@const shell = s.kind === "shell"}
    <!-- A role with nobody on it: no process, so no status, task or context. -->
    {@const empty = isEmptyRole(s)}
    {@const pct = shell || empty || s.failed ? undefined : $ctx.get(s.id)}
    {@const depth = depths.get(s.id) ?? 0}
    {@const fam = shell ? { count: 0, needs: false } : familyOf(s.id)}
    {#if !hidden.has(s.id)}
    <div
      class="row"
      role="presentation"
      class:child={depth > 0}
      style:margin-left="{depth * 0.9}rem"
      class:active={s.id === $activeId}
      class:muted={s.muted}
      class:shell
      class:empty
      class:dragging={inDrag(i)}
      class:drop-target={reorderLine?.idx === i && !reorderLine.below}
      class:drop-after-row={reorderLine?.idx === i && reorderLine.below}
      class:nest-target={dragging && nestIdx === i}
      class:drop-target-out={dragging && unnestAt === i}
      class:drop-after={dragging && unnestAt === $sessions.length && i === lastVisible}
      bind:this={rowEls[i]}
      oncontextmenu={(e) => {
        e.preventDefault();
        // Stops the container's empty-space menu from also firing.
        e.stopPropagation();
        oncontext(e, s);
      }}
    >
      <button
        class="body"
        onpointerdown={(e) => onPointerDown(e, i)}
        onpointermove={onPointerMove}
        onpointerup={onPointerUp}
        onpointercancel={onPointerUp}
        onclick={() => selectUnlessDragged(s.id)}
      >
        <div class="head">
          {#if depth > 0}
            <span class="branch" aria-hidden="true">└</span>
          {/if}
          {#if fam.count > 0}
            <!-- A span, not a button: it sits inside the row's select button.
                 Stopping pointerdown keeps it from starting a drag, stopping
                 click from also selecting the row. -->
            <span
              class="fold"
              role="button"
              tabindex="-1"
              title="{s.collapsed ? 'Show' : 'Hide'} the {fam.count} claude{fam.count === 1 ? '' : 's'} it spawned"
              onpointerdown={(e) => e.stopPropagation()}
              onclick={(e) => {
                e.stopPropagation();
                oncollapse(s.id, !s.collapsed);
              }}
              onkeydown={() => {}}
            >{s.collapsed ? "▸" : "▾"}</span>
          {/if}
          <!-- A terminal has no hub status to report, so it gets a $ marker
               where an instance gets its status dot. Leaving the dot out
               entirely would read as "this row is broken"; a green "ready" dot
               (the default for an unknown id) would be a lie. -->
          <!-- A failed instance is absent from `statuses`, so `st` here is the
               unknown-id default — "ready". Painting that would say a session
               that never started is waiting for you, so the failure has to win
               over the status dot rather than sit beside it. -->
          {#if empty}
            <span class="sigil" aria-hidden="true">○</span>
          {:else if shell}
            <span class="sigil" aria-hidden="true">$</span>
          {:else if s.failed}
            <span class="sigil failed" aria-hidden="true">⚠</span>
          {:else if !s.muted}
            <span class="dot" style:background={DOT[st]}></span>
          {/if}
          {#if s.role}
            <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
            <span
              class="role"
              title={(s.role.changed ? "Its files changed since you looked — click to see. " : "") + (s.role.desc || "Role")}
              onpointerdown={(e) => e.stopPropagation()}
              onclick={(e) => {
                e.stopPropagation();
                const slug = s.role!.slug;
                onRole((h) => showRole(h, slug));
              }}>⚑{#if s.role.changed}<span class="ddot"></span>{/if}</span
            >
          {/if}
          <span class="id">{label(s)}</span>
          {#if s.kind === "codex"}
            <!-- Codex's own prompt mark; the word in the label says it too. -->
            <span class="agent" title="OpenAI Codex">&gt;_</span>
          {:else if s.kind === "local"}
            <!-- A local coder: Claude Code on the self-hosted model. -->
            <span class="agent local" title="Local Coder — Claude Code on your self-hosted model">⌂</span>
          {/if}
          {#if s.collapsed && fam.count > 0}
            <span class="folded" class:needs={fam.needs} title={fam.needs ? "one of them needs you" : ""}>
              +{fam.count}
            </span>
          {/if}
          {#if !shell && !empty && !s.failed && !s.muted && waitOn(s.id) != null}
            <span class="wait" title="waiting on #{waitOn(s.id)}">⏳</span>
          {/if}
          {#if s.save && !s.failed}
            <!-- It has a ⌘S save (saves.rs): gray while the save is up to date,
                 amber with a dot once the conversation moved on. An SVG, since 💾
                 can't be tinted. Its own click: saving must not select the row. -->
            <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
            <span
              class="disk"
              class:changed={s.save.changed}
              title={saveTitle(s.save)}
              onpointerdown={(e) => e.stopPropagation()}
              onclick={(e) => {
                e.stopPropagation();
                onsave(s.id);
              }}
            >
              <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
                <path
                  fill="currentColor"
                  fill-rule="evenodd"
                  d="M2.5 1A1.5 1.5 0 0 0 1 2.5v11A1.5 1.5 0 0 0 2.5 15h11a1.5 1.5 0 0 0 1.5-1.5V4.4L11.6 1zM4 2.5h6.5V6H4zM8 8a2.4 2.4 0 1 1 0 4.8A2.4 2.4 0 0 1 8 8z"
                />
              </svg>{#if s.save.changed}<span class="ddot"></span>{/if}
            </span>
          {/if}
          {#if s.kind === "codex" && !empty && !s.failed && !s.muted}
            {@const wm = wakeMark(s.id)}
            {#if wm}
              <span class="wake" class:stuck={wm.stuck} style:opacity={wm.fade} title={wm.title}
                >{wm.stuck ? "⚠" : "🔔"}</span
              >
            {/if}
          {/if}
          {#if runsClaudeCode(s.kind) && !empty && !s.failed && !s.muted && $activeProject?.deaf?.has(s.id)}
            <span
              class="deaf"
              title="Hub listener is down — peer mail won't wake it. Type anything here to revive it."
              >deaf</span
            >
          {/if}
          {#if empty && s.role}
            {#if s.role.mail > 0}
              <span class="mail" title="{s.role.mail} message(s) wait for whoever you start on it">✉ {s.role.mail}</span>
            {/if}
            <!-- svelte-ignore a11y_click_events_have_key_events -->
            <span
              class="start"
              role="button"
              tabindex="-1"
              title="Start a claude on this role: it reads the role and continues the job"
              onpointerdown={(e) => e.stopPropagation()}
              onclick={(e) => {
                e.stopPropagation();
                const slug = s.role!.slug;
                onRole((h) => startRole(h, slug));
              }}>Start</span
            >
          {:else if shell}
            <span class="st">{s.exited ? "exited" : "running"}</span>
          {:else if s.failed}
            <span class="st failed" title={s.failed}>failed to start</span>
          {:else if !s.muted}
            <span class="st">{LABEL[st]}</span>
          {/if}
          {#if !shell && !empty && s.auto_compact != null}
            <span
              class="auto"
              title="Auto-compact: Mulpex compacts this row and its claudes at {s.auto_compact}% context (right-click to change)"
              >⟳ {s.auto_compact}%</span
            >
          {/if}
          {#if !shell && (s.board_open || s.board_unread)}
            <!-- The Board: this claude's cards. A click also selects
                 the row (it bubbles to the row button) and shows the tab. -->
            <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
            <span
              class="todos"
              class:urgent={s.board_urgent > 0}
              title="{s.board_open} card(s) on the Board{s.board_urgent ? ` · ${s.board_urgent} URGENT` : ''}{s.board_unread ? ` · ${s.board_unread} updated since you looked` : ''}"
              onclick={() => openPanel("board")}>▦ {s.board_open}{#if s.board_unread}<span class="pdot"></span>{/if}</span
            >
          {/if}
          {#if !shell && qopen(s.id)}
            <!-- Async questions this claude is waiting on (questions.ts). -->
            <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
            <span
              class="todos qs"
              title="{qopen(s.id)} async question(s) waiting for your answer"
              onclick={() => openQuestionsOf(s.id)}>? {qopen(s.id)}</span
            >
          {/if}
          {#if !shell && s.closing_at != null}
            <!-- It closed itself; the row goes when this reaches 0 (Keep open is on the pane). -->
            <span class="closing" title={s.closing_by ? `Closed by ${s.closing_by} — open it to press Keep open` : "Closing itself — open it to press Keep open"}>⏻ <Countdown at={s.closing_at} /></span>
          {/if}
          {#if !shell && !empty && s.outdated && !s.failed}
            <!-- Started on an older build's hub rules/tools (spawnprint.rs).
                 Its own click: restarting must not also select the row. -->
            <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
            <span
              class="outdated"
              title="Started on an older Mulpex — restart (⌘⇧R) to get new hub features."
              onclick={(e) => {
                e.stopPropagation();
                onrestart(s.id);
              }}>↻</span
            >
          {/if}
        </div>
        {#if s.name || (!shell && !empty && $tasks.get(s.id)) || pct != null}
          <!-- Name/task on the left, context % under the status word. -->
          <div class="sub">
            {#if s.name}
              <div class="name">{s.name}</div>
            {:else if !shell && !empty && $tasks.get(s.id)}
              <div class="task">{$tasks.get(s.id)}</div>
            {/if}
            {#if pct != null}
              <span class="ctx {ctxLevel(pct, s.muted)}" title="context window used">{pct}%</span>
            {/if}
          </div>
        {/if}
      </button>
      <!-- Mute is meaningless for a terminal: it produces none of the signals
           mute silences, and the backend refuses to record the flag. -->
      {#if !shell && !empty}
        <button
          class="mute"
          class:on={s.muted}
          aria-pressed={s.muted}
          title="{s.muted ? 'Unmute' : 'Mute'} {label(s)}{s.id === $activeId
            ? ' (⌘M)'
            : ''}"
          onclick={() => onmute(s.id, !s.muted)}
        >
          {s.muted ? "🔇" : "🔊"}
        </button>
      {/if}
      <!-- ⌘S progress. Full-width under the row (the row wraps), and outside the
           select button so Retry can be a real button. -->
      {#if sv}
        <div class="save" class:err={sv.state === "error"} class:ok={sv.state === "done"}>
          <span class="save-text" title={sv.detail ?? ""}>
            {SAVE_LABEL[sv.state]}{sv.state === "error" && sv.detail ? `: ${sv.detail}` : ""}
          </span>
          {#if sv.state === "error"}
            <button class="save-btn" onclick={() => onsaveretry(s.id)}>Retry</button>
          {/if}
        </div>
      {/if}
      {#if s.role?.missing}
        <div class="save err">
          <span class="save-text" title="mulpex/roles/{s.role.slug} is not in the project — maybe another branch is checked out"
            >role folder missing</span
          >
        </div>
      {/if}
      {#if s.role?.handover}
        {@const slug = s.role.slug}
        <div class="save">
          <span class="save-text" title="It writes its notes first, then a fresh one starts on this row"
            >{s.role.handover === "ready" ? "handing over…" : "writing its notes…"}</span
          >
          <button class="save-btn" onclick={() => onRole((h) => swapNow(h, slug, s.name ?? slug))}>Swap now</button>
          <button class="save-btn" onclick={() => onRole((h) => said(roleHandover(h, slug, "cancel")))}>Cancel</button>
        </div>
      {/if}
      <!-- ⌘⇧K compact request (`lib/compact.ts`), styled like the save line. -->
      {#if cl}
        <div class="save" class:err={cl.failed}>
          <span class="save-text">{cl.text}</span>
        </div>
      {/if}
    </div>
    {/if}
  {/each}
</div>

<style>
  .list {
    overflow-y: auto;
    padding: 0.35rem;
    border-bottom: 1px solid var(--border);
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    gap: 0.15rem;
    width: 100%;
    padding: 0.4rem 0.35rem 0.4rem 0.5rem;
    margin-bottom: 0.25rem;
    background: transparent;
    border: 1px solid transparent;
    border-radius: 6px;
  }
  .row:hover {
    background: var(--bg-elev);
  }
  /* A `hub_spawn` child: indented under its spawner (margin-left, set inline
     per depth) and narrower by the same amount, so the tree reads at a glance. */
  .row.child {
    width: auto;
  }
  .fold {
    flex: none;
    width: 0.8rem;
    margin-left: -0.2rem;
    text-align: center;
    color: var(--text-faint);
    font-size: 0.7rem;
    line-height: 1;
    cursor: pointer;
    border-radius: 3px;
  }
  .fold:hover {
    color: var(--text);
    background: var(--border);
  }
  /* "+N" on a folded parent; red when a hidden row is waiting on you. */
  .folded {
    flex: none;
    padding: 0 0.3rem;
    border-radius: 8px;
    font-size: 0.68rem;
    color: var(--text-dim);
    background: var(--border);
  }
  .folded.needs {
    color: #fff;
    background: var(--dot-needs);
  }
  .branch {
    flex: none;
    margin-left: -0.15rem;
    color: var(--text-faint);
    font-size: 0.8rem;
    line-height: 1;
  }
  /* Claudes above, terminals below. The margins carry as much of the separation
     as the rule does — the gap is what you read first. */
  .split {
    height: 1px;
    background: var(--border);
    margin: 0.45rem 0.35rem 0.55rem;
  }
  .group {
    padding: 0.1rem 0.5rem 0.3rem;
    color: var(--text-faint);
    font-size: 0.68rem;
    font-weight: 600;
    letter-spacing: 0.04em;
  }
  .row.empty .id,
  .row.empty .name {
    color: var(--text-dim);
    font-weight: 500;
  }
  .role {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 0.15rem;
    color: var(--accent);
    font-size: 0.78rem;
    line-height: 1;
    cursor: pointer;
  }
  .row.empty .role {
    color: var(--text-dim);
  }
  .role .ddot {
    width: 0.35rem;
    height: 0.35rem;
    border-radius: 50%;
    background: var(--dot-working);
  }
  .mail {
    flex: none;
    margin-left: auto;
    color: var(--text);
    font-size: 0.72rem;
    font-variant-numeric: tabular-nums;
  }
  .start {
    flex: none;
    margin-left: auto;
    padding: 0 0.5rem;
    border: 1px solid var(--border-focus);
    border-radius: 4px;
    color: var(--text);
    font-size: 0.72rem;
    line-height: 1.15rem;
    cursor: pointer;
  }
  .mail + .start {
    margin-left: 0.2rem;
  }
  .start:hover {
    background: var(--border);
  }
  .row.active {
    border-color: var(--border-focus);
    background: var(--bg-elev);
  }
  /* The row under the cursor fades so it reads as "in hand"; the slot it would
     drop into gets an accent edge. Deliberately no motion — rows reflowing under
     a moving cursor makes the target ambiguous. Mirrors ProjectTabBar, with the
     accent on the top edge because this list runs vertically. */
  .row.dragging {
    opacity: 0.45;
  }
  .row.drop-target,
  .row.drop-target-out {
    box-shadow: inset 0 2px 0 var(--border-focus);
  }
  /* Un-nest to the end: the line under the last row. */
  .row.drop-after,
  .row.drop-after-row {
    box-shadow: inset 0 -2px 0 var(--border-focus);
  }
  /* Drag-to-nest: the whole row lights up, unlike the edge line of a reorder. */
  .row.nest-target {
    border-color: var(--border-focus);
    background: var(--bg-elev);
  }
  .body {
    cursor: grab;
  }
  .row.dragging .body {
    cursor: grabbing;
  }
  .body {
    flex: 1;
    min-width: 0;
    display: block;
    text-align: left;
    background: transparent;
    border: none;
    padding: 0;
  }
  /* Dim the content, not the 🔇 — the marker has to stay legible to explain the
     dimming. */
  .row.muted .body {
    opacity: 0.45;
  }
  .mute {
    flex: none;
    background: none;
    border: none;
    padding: 0.1rem 0.15rem;
    border-radius: 4px;
    font-size: 0.72rem;
    line-height: 1;
    /* Unmuted rows keep the toggle invisible until you look at them: a 🔊 on
       every row is noise, but it has to be reachable without selecting first. */
    opacity: 0;
  }
  .row:hover .mute,
  .mute.on,
  .mute:focus-visible {
    opacity: 1;
  }
  .mute:hover {
    background: var(--border);
  }
  .head {
    display: flex;
    align-items: center;
    gap: 0.4rem;
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    flex: none;
  }
  /* Occupies the dot's slot so terminal and instance rows line up. */
  .sigil {
    width: 8px;
    flex: none;
    text-align: center;
    color: var(--text-faint);
    font-size: 0.8rem;
    line-height: 1;
  }
  .id {
    font-weight: 600;
  }
  .row.shell .id {
    color: var(--text-faint);
    font-weight: 500;
  }
  .wait {
    font-size: 0.8rem;
  }
  .agent {
    color: var(--text-faint);
    font-family: var(--mono, ui-monospace, monospace);
    font-size: 0.66rem;
    line-height: 1;
  }
  .agent.local {
    color: #c678dd;
    font-size: 0.78rem;
  }
  .wake {
    font-size: 0.72rem;
    line-height: 1;
    transition: opacity 1s linear;
  }
  /* A claude that cannot hear peer mail (`StatusEntry.deaf`). Red like
     `needs`: it waits on the user — only a typed turn revives it. */
  .deaf {
    color: var(--dot-needs);
    border: 1px solid var(--dot-needs);
    border-radius: 3px;
    padding: 0 3px;
    font-size: 0.62rem;
    font-weight: 600;
    line-height: 1.3;
    text-transform: uppercase;
    letter-spacing: 0.03em;
  }
  .wake.stuck {
    color: var(--label);
    font-weight: 600;
  }
  .st {
    margin-left: auto;
    color: var(--text-faint);
    font-size: 0.72rem;
  }
  /* A failed row is the one case that should catch the eye without being
     confused for "needs you": it is not asking a question, it is reporting that
     nothing is there. Warning colour rather than the red `needs` uses. */
  .failed {
    color: var(--warn, #e0a34a);
  }
  /* Clamped like .task, because a name is no longer always 2-5 words: a row the
     instance never named gets a provisional label derived from its task, which
     can run to the full 48 characters. A ⌘R name can be long too. */
  .name {
    margin-top: 2px;
    color: var(--text);
    font-weight: 600;
    font-size: 0.8rem;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .todos {
    display: inline-flex;
    align-items: center;
    gap: 0.2rem;
    margin-left: 0.3rem;
    padding: 0 0.35rem;
    border-radius: 0.6rem;
    background: color-mix(in srgb, var(--accent) 22%, transparent);
    color: var(--text);
    font-size: 0.68rem;
    line-height: 1.05rem;
    cursor: pointer;
  }
  .todos.qs {
    background: var(--dot-needs, #e5534b);
    color: #fff;
    font-weight: 700;
  }
  .todos.urgent {
    background: var(--dot-needs, #e5534b);
    color: #fff;
  }
  .todos .pdot {
    width: 0.35rem;
    height: 0.35rem;
    border-radius: 50%;
    background: var(--accent);
  }
  /* The ⌘S save: quiet, until the save is behind the conversation. */
  .disk {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 0.15rem;
    color: var(--text-faint);
    line-height: 1;
    cursor: pointer;
  }
  .disk:hover {
    color: var(--text);
  }
  .disk.changed {
    color: var(--dot-working);
  }
  .disk .ddot {
    width: 0.35rem;
    height: 0.35rem;
    border-radius: 50%;
    background: currentColor;
  }
  .outdated {
    flex-shrink: 0;
    margin-left: 0.3rem;
    padding: 0 0.3rem;
    border-radius: 0.6rem;
    background: color-mix(in srgb, var(--accent) 22%, transparent);
    color: var(--text);
    font-size: 0.7rem;
    line-height: 1.05rem;
    cursor: pointer;
  }
  .closing {
    flex-shrink: 0;
    margin-left: 0.3rem;
    padding: 0 0.3rem;
    border-radius: 0.6rem;
    background: color-mix(in srgb, var(--dot-needs) 25%, transparent);
    color: var(--text);
    font-size: 0.7rem;
    line-height: 1.05rem;
    font-variant-numeric: tabular-nums;
  }
  .outdated:hover {
    background: color-mix(in srgb, var(--accent) 40%, transparent);
  }
  .auto {
    flex-shrink: 0;
    font-size: 0.7rem;
    color: var(--text-dim);
  }
  .save {
    flex-basis: 100%;
    display: flex;
    align-items: center;
    gap: 0.35rem;
    margin-top: 3px;
    padding-left: calc(8px + 0.4rem);
    font-size: 0.72rem;
    color: var(--text-dim);
  }
  .save.ok {
    color: var(--dot-ready);
  }
  .save.err {
    color: var(--warn, #e0a34a);
  }
  .save-text {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .save-btn {
    flex: none;
    background: none;
    border: 1px solid var(--border);
    border-radius: 4px;
    padding: 0 0.35rem;
    font-size: 0.7rem;
    color: var(--text);
  }
  .save-btn:hover {
    background: var(--border);
  }
  .sub {
    display: flex;
    align-items: flex-start;
    gap: 0.4rem;
  }
  .sub > .name,
  .sub > .task {
    flex: 1;
    min-width: 0;
  }
  .ctx {
    margin-left: auto;
    margin-top: 3px;
    flex: none;
    color: var(--text-faint);
    font-size: 0.72rem;
    font-variant-numeric: tabular-nums;
  }
  .ctx.warn {
    color: var(--dot-working);
  }
  .ctx.crit {
    color: var(--dot-needs);
  }
  .task {
    margin-top: 2px;
    color: var(--text-dim);
    font-size: 0.78rem;
    font-style: italic;
    display: -webkit-box;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
</style>
