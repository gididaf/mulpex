<script lang="ts">
  import { onMount } from "svelte";
  import { projects, activeProject, activeId, saves, toast, daemonLost, isEmptyRole } from "../stores";
  import { terminals } from "../terminals";
  import TerminalView from "./TerminalView.svelte";
  import RightPanel from "./RightPanel.svelte";
  import { rightPanel, tabsWidth, panelWidth } from "../rightPanel";
  import SaveOverlay from "./SaveOverlay.svelte";
  import { activeHost, activeHostOnline, geometryDriver, hostName, hosts } from "../hosts";
  import { claimHost } from "../remoteHosts";
  import { geometryTakeBack, cancelSelfClose } from "../ipc";
  import Countdown from "./Countdown.svelte";
  import RoleCard from "./RoleCard.svelte";
  import { typingTrouble } from "../typing";
  import { addr } from "../agents";

  let {
    onsaveclose,
    onsaveretry,
    onrestart,
  }: {
    /** Close a row ⌘S holds, once its save is done. */
    onsaveclose: (id: number) => void;
    /** Re-run its failed save. */
    onsaveretry: (id: number) => void;
    /** Restart a row that does not react to typing (no confirmation). */
    onrestart: (id: number) => void;
  } = $props();

  let paneEl: HTMLDivElement;
  let rowEl: HTMLDivElement | undefined = $state();
  const activeSave = $derived($activeId != null ? $saves.get($activeId) : undefined);

  // Every session across ALL open projects, so background projects' terminals
  // have a place to be shown in. Only the last few shown hold an xterm
  // (`terminals.ts`, light panes). A role with nobody on it has no process, so
  // it must never get one.
  const all = $derived(
    [...$projects.values()].flatMap((p) =>
      p.sessions.filter((s) => !isEmptyRole(s)).map((s) => ({
        handle: p.handle,
        id: s.id,
        kind: s.kind,
        exited: s.exited,
      })),
    ),
  );
  // A claude that closed itself: shown for a few seconds first (state.rs SELF_CLOSE_GRACE).
  const activeRow = $derived(
    $activeId != null ? $activeProject?.sessions.find((s) => s.id === $activeId) : undefined,
  );
  const closingAt = $derived(activeRow?.closing_at ?? null);
  // Another instance closed it (hub_close found it busy and waited): say who.
  const closingBy = $derived(activeRow?.closing_by ?? null);
  const activeEmpty = $derived(($activeProject?.sessions.length ?? 0) === 0);
  // Remote Hosts: who sizes the panes in front, and whether their host is up.
  const hostSt = $derived($activeHost ? $hosts.get($activeHost) : undefined);
  const notMine = $derived(!!hostSt && hostSt.state === "connected" && !!hostSt.geo && !hostSt.geo.mine);

  // A remote desktop drives this Mulpex: nothing is drawn here meanwhile
  // (`terminals.ts::setLock`), and this window says who has it.
  const driven = $derived(!$activeHost && !!$activeProject ? $geometryDriver : null);

  // The row in front does not react to typing (`typing.rs`), or what was typed
  // did not get there (`typing.ts`).
  const STUCK = {
    frozen: "isn't reacting: it prints nothing at all",
    ignoring: "isn't reacting: it ignores what you type",
    "not-reading": "isn't reacting: it stopped reading what you type",
  } as const;
  const stuck = $derived(activeRow?.stuck && !activeRow.exited ? STUCK[activeRow.stuck] : null);
  const trouble = $derived(
    $activeProject && $activeId != null ? $typingTrouble.get(`${$activeProject.handle}:${$activeId}`) : undefined,
  );

  onMount(() => {
    // Refit whenever the pane's size changes: initial layout, window resize,
    // and anything that shifts the sidebar. All PTYs share this geometry.
    const ro = new ResizeObserver(() => terminals.refit());
    ro.observe(paneEl);
    return () => ro.disconnect();
  });
</script>

<!-- The terminals and, when shown, the side panel (To Do · Pins · Explain)
     beside them. -->
<div class="pane-row" bind:this={rowEl}>
  <div class="pane-inner" bind:this={paneEl}>
    {#each all as e (e.handle + " " + e.id)}
      <TerminalView handle={e.handle} id={e.id} kind={e.kind} exited={e.exited} />
    {/each}
    {#if activeSave && $activeId != null}
      {@const id = $activeId}
      <SaveOverlay
        {id}
        kind={$activeProject?.sessions.find((s) => s.id === id)?.kind}
        status={activeSave}
        onclose={() => onsaveclose(id)}
        onretry={() => onsaveretry(id)}
      />
    {/if}
    {#if !$activeProject}
      <div class="empty">
        {#if !$activeHost}
          No projects open on this Mac — press ⌘O to open one
        {:else if $activeHostOnline}
          No projects open on ◆ {hostName($activeHost)} — press ⌘O to open one
        {:else}
          ◆ {hostName($activeHost)} is {hostSt?.state === "connecting" ? "connecting…" : "not reachable"}{hostSt?.error ? ` — ${hostSt.error}` : ""}
        {/if}
      </div>
    {:else if activeRow && isEmptyRole(activeRow)}
      {#key activeRow.id}
        <RoleCard handle={$activeProject.handle} row={activeRow} />
      {/key}
    {:else if activeEmpty}
      <div class="empty">
        Nothing running — press ⌘T for a Claude instance, ⌘⌥T for Codex, ⌘⌥L for a local coder, ⌘⇧T for a terminal
      </div>
    {/if}
    {#if $activeProject && $activeHost && !$activeHostOnline}
      <div class="banner">
        ◆ {hostName($activeHost)} is {hostSt?.state === "connecting" ? "reconnecting…" : "offline"} — these panes are frozen{hostSt?.error ? ` (${hostSt.error})` : ""}
      </div>
    {:else if notMine}
      <div class="banner">
        ◆ {hostName($activeHost)}'s panes are sized by {hostSt?.geo?.owner ?? "its own window"}
        <button onclick={() => claimHost($activeHost)}>Take over</button>
      </div>
    {/if}
    {#if driven}
      <div class="driven" role="status">
        <div><b>{driven}</b> is using this Mulpex</div>
        <div class="dim">Nothing is shown here meanwhile. Everything keeps running.</div>
        <button onclick={() => geometryTakeBack()}>Take back</button>
      </div>
    {/if}
    {#if (stuck || trouble) && !driven && closingAt == null && $activeId != null && (!$activeHost || $activeHostOnline)}
      {@const id = $activeId}
      <div class="banner warn" role="alert">
        {#if stuck}
          {addr(activeRow?.kind, id)} {stuck}
          <button onclick={() => onrestart(id)}>Restart</button>
        {:else}
          <span class="why">{trouble}</span>
        {/if}
      </div>
    {/if}
    {#if closingAt != null && $activeProject && $activeId != null}
      {@const h = $activeProject.handle}
      {@const id = $activeId}
      <div class="banner closing" role="status">
        {#if closingBy}{closingBy} closed this claude{:else}This claude closed itself{/if} — closing in <Countdown at={closingAt} />…
        <button onclick={() => cancelSelfClose(h, id)}>Keep open</button>
      </div>
    {/if}
    {#if $daemonLost}
      <div class="toast sticky" role="alert">
        <span>{$daemonLost}</span>
        <button aria-label="Close" onclick={() => daemonLost.set(null)}>✕</button>
      </div>
    {:else if $toast}
      <div class="toast" role="status">{$toast}</div>
    {/if}
  </div>
  <div class="side-col" style="width:{panelWidth($rightPanel.frac, $tabsWidth)}">
    <RightPanel row={rowEl} />
  </div>
</div>

<style>
  .pane-row {
    position: relative;
    display: flex;
    height: 100%;
    width: 100%;
    overflow: hidden;
  }
  .pane-inner {
    position: relative;
    flex: 1;
    min-width: 0;
    height: 100%;
    overflow: hidden;
  }
  .side-col {
    flex: none;
    min-width: min(16rem, 50%);
    height: 100%;
  }
  .empty {
    display: grid;
    place-items: center;
    height: 100%;
    color: var(--text-faint);
    font-size: 0.9rem;
  }
  .banner {
    position: absolute;
    bottom: 0.6rem;
    left: 50%;
    transform: translateX(-50%);
    z-index: 9;
    display: flex;
    align-items: center;
    gap: 0.6rem;
    max-width: calc(100% - 2rem);
    padding: 0.35rem 0.5rem 0.35rem 0.8rem;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--bg-elev);
    color: var(--text-dim);
    font-size: 0.8rem;
    box-shadow: 0 4px 16px rgba(0, 0, 0, 0.5);
    white-space: nowrap;
  }
  /* Top, not bottom: the claude's last reply sits just above its input box. */
  .banner.closing {
    top: 0.6rem;
    bottom: auto;
    border-color: var(--border-focus);
    color: var(--text);
  }
  .banner.warn {
    top: 0.6rem;
    bottom: auto;
    border-color: var(--warn, #e0a34a);
    color: var(--text);
  }
  .banner .why {
    white-space: normal;
    padding-right: 0.3rem;
  }
  .driven {
    position: absolute;
    inset: 0;
    z-index: 8;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 0.6rem;
    background: var(--bg);
    color: var(--text);
    font-size: 0.95rem;
  }
  .driven .dim {
    color: var(--text-dim);
    font-size: 0.8rem;
  }
  .driven button,
  .banner button {
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border-focus);
    border-radius: 5px;
    font: inherit;
    padding: 0.15rem 0.6rem;
    cursor: pointer;
  }
  .toast {
    position: absolute;
    top: 0.75rem;
    left: 50%;
    transform: translateX(-50%);
    z-index: 10;
    max-width: calc(100% - 2rem);
    padding: 0.45rem 0.9rem;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--bg-elev);
    color: var(--text);
    font-size: 0.85rem;
    box-shadow: 0 4px 16px rgba(0, 0, 0, 0.5);
    pointer-events: none;
  }
  .toast.sticky {
    display: flex;
    align-items: flex-start;
    gap: 0.6rem;
    width: max-content;
    border-color: var(--border-focus);
    pointer-events: auto;
  }
  .toast.sticky button {
    flex: none;
    border: none;
    background: none;
    color: var(--text-dim, var(--text));
    cursor: pointer;
    font: inherit;
    padding: 0;
  }
</style>
