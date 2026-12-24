<script lang="ts">
  import { untrack } from "svelte";
  // The side panel's Roles tab (⌘⇧L, docs/roles.md): the project's roles; one
  // role with its text, notes, scripts and what changed since the user last
  // looked; and a draft waiting for Create / Ask for changes / Discard.
  import { roleAskChanges, roleCreate, roleHandover, roleRead, roleSeen, roleUndo, type RoleDetail, type RoleDraft, type RoleSettings } from "../ipc";
  import { rowLabel } from "../agents";
  import { renderMarkdownAuto } from "../markdown";
  import {
    activeRoles, deleteRole, discardDraft, handOver, hideRole, loadRoles, roleDialog, said, shownRole, showRole, startRole, swapNow,
  } from "../roles";
  import { activeProject, activeProjectHandle, flashNotice, flashToast, statuses } from "../stores";
  import RoleDiff from "./RoleDiff.svelte";
  import RoleFields from "./RoleFields.svelte";

  const h = $derived($activeProjectHandle);
  const list = $derived($activeRoles);
  const slug = $derived(h != null ? $shownRole.get(h) : undefined);
  const role = $derived(list.roles.find((r) => r.slug === slug));
  const draft = $derived(list.drafts.find((d) => d.slug === slug));

  // Its files, read again whenever the project's roles change (`roles-changed`
  // follows every edit of a role's folder). A late answer never replaces a newer one.
  let detail = $state<RoleDetail | null>(null);
  let failed = $state("");
  let ask = 0;
  $effect(() => {
    void list;
    if (h == null || !slug) {
      detail = null;
      return;
    }
    const [handle, s] = [h, slug];
    // `read` looks at `detail` and then sets it: tracked, it would ask forever.
    untrack(() => void read(handle, s));
  });
  async function read(handle: number, s: string) {
    const mine = ++ask;
    if (detail?.slug !== s) detail = null;
    try {
      const d = await roleRead(handle, s);
      if (mine === ask) [detail, failed] = [d, ""];
    } catch (e) {
      if (mine === ask) failed = String(e);
    }
  }

  // The review form: what the claude proposed, edited by the user. Refilled when
  // another draft opens or the claude hands this one in again, never under the
  // user's hands.
  let name = $state("");
  let desc = $state("");
  let set = $state<RoleSettings>({ agent: "claude", model: "", worker_agent: null, auto_compact: null });
  let changesText = $state("");
  let asking = $state(false);
  let take = $state(false);
  let busy = $state(false);
  let filled = "";
  $effect(() => {
    const key = draft ? `${h} ${draft.slug} ${draft.ready}` : "";
    if (key === filled) return;
    filled = key;
    if (!draft) return;
    [name, desc, set] = [draft.name, draft.desc, { ...draft.settings }];
    [changesText, asking, take] = ["", false, false];
  });

  const file = (path: string) => detail?.files.find((f) => f.path === path);
  const others = $derived(detail?.files.filter((f) => f.path !== "ROLE.md" && f.path !== "NOTES.md") ?? []);

  /** Who is on it, in words. */
  function onIt(id: number, held: boolean): string {
    if (!held) return "Nobody is on it";
    const s = $activeProject?.sessions.find((x) => x.id === id);
    const st = $statuses.get(id);
    return `${rowLabel(s?.kind, id)} is on it${s?.failed ? " but failed to start" : st === "working" ? ", working" : st === "needs" ? ", and needs you" : ""}`;
  }
  const writer = (d: RoleDraft) => rowLabel($activeProject?.sessions.find((x) => x.id === d.instance)?.kind, d.instance);

  async function run(f: () => Promise<unknown>) {
    if (busy) return;
    busy = true;
    try {
      await f();
    } finally {
      busy = false;
    }
  }

  const start = (handle: number, s: string) => run(() => startRole(handle, s));

  const create = (handle: number, d: RoleDraft) =>
    run(async () => {
      const r = await said(roleCreate(handle, d.slug, name, desc, $state.snapshot(set), take));
      if (!r) return;
      await loadRoles(handle);
      if (r.ignored)
        flashNotice(`Git ignores mulpex/roles/ in this project, so "${name}" stays on this computer only.`, 10000);
      flashToast(r.held ? `${writer(d)} now holds "${name}"` : `"${name}" is created. Press Start when you want it.`, 5000);
    });

  const sendChanges = (handle: number, d: RoleDraft) =>
    run(async () => {
      if ((await said(roleAskChanges(handle, d.slug, changesText).then(() => true))) != null) {
        [changesText, asking] = ["", false];
        await loadRoles(handle);
      }
    });

  const undo = (handle: number, s: string, path: string) =>
    run(async () => {
      await said(roleUndo(handle, s, path));
      await loadRoles(handle);
    });
  const seen = (handle: number, s: string) =>
    run(async () => {
      await said(roleSeen(handle, s));
      await loadRoles(handle);
    });
</script>

{#snippet files(open: string)}
  {#if failed}
    <div class="empty">{failed}</div>
  {:else if !detail}
    <div class="empty">Loading…</div>
  {:else}
    {#each ["ROLE.md", "NOTES.md"] as path (path)}
      {@const f = file(path)}
      {#if f}
        <details open={open.includes(path)}>
          <summary>{path === "ROLE.md" ? "The job" : "Notes"} <span class="path">{path}</span></summary>
          {#if f.text == null}<div class="empty">Too big to show.</div>
          {:else if !f.text.trim()}<div class="empty">Empty.</div>
          {:else}
            <!-- Sanitized in renderMarkdownAuto. -->
            <div class="md">{@html renderMarkdownAuto(f.text)}</div>
          {/if}
        </details>
      {/if}
    {/each}
    {#each others as f (f.path)}
      <details>
        <summary><span class="path">{f.path}</span></summary>
        {#if f.text == null}<div class="empty">Not text, or too big to show.</div>{:else}<pre>{f.text}</pre>{/if}
      </details>
    {/each}
  {/if}
{/snippet}

<div class="roles">
  {#if h == null}
    <div class="empty">No project open.</div>
  {:else if slug && draft}
    {@const hh = h}
    {@const d = draft}
    <div class="bar">
      <button onclick={() => hideRole(hh)}>‹ Back</button>
      <span class="name" dir="auto">{d.name}</span>
      <span class="tag">draft</span>
    </div>
    <div class="scroll">
      {#if d.ready}
        <div class="say">{writer(d)} wrote this role. Read it, then decide.</div>
        <RoleFields bind:name bind:desc bind:set disabled={busy} />
        {#if d.kind === "chat"}
          <div class="who">
            <label><input type="radio" bind:group={take} value={false} /> Leave it empty, I'll press Start</label>
            {#if d.can_hold}
              <label><input type="radio" bind:group={take} value={true} /> {writer(d)} takes it now</label>
            {/if}
          </div>
        {/if}
        <div class="actions">
          <button class="main" disabled={busy || !name.trim()} onclick={() => create(hh, d)}>Create</button>
          <button disabled={busy || !d.open} title={d.open ? "" : "The claude that wrote it is closed"} onclick={() => (asking = !asking)}>Ask for changes</button>
          <button class="danger" disabled={busy} onclick={() => discardDraft(hh, d)}>Discard</button>
        </div>
        {#if asking}
          <textarea bind:value={changesText} dir="auto" rows="3" placeholder="What should change?"></textarea>
          <div class="actions">
            <button class="main" disabled={busy || !changesText.trim()} onclick={() => sendChanges(hh, d)}>Send to {writer(d)}</button>
          </div>
        {/if}
      {:else}
        <div class="say">
          {#if d.open}{writer(d)} is writing it. You decide when it is done.{:else}The claude that was writing it is closed.{/if}
        </div>
        <div class="actions">
          {#if !d.open && file("ROLE.md")}
            <button class="main" disabled={busy} onclick={() => create(hh, d)}>Create as it is</button>
          {/if}
          <button class="danger" disabled={busy} onclick={() => discardDraft(hh, d)}>Discard</button>
        </div>
      {/if}
      {@render files("ROLE.md NOTES.md")}
    </div>
  {:else if slug && role}
    {@const hh = h}
    {@const r = role}
    <div class="bar">
      <button onclick={() => hideRole(hh)}>‹ Back</button>
      <span class="name" dir="auto">{r.name}</span>
    </div>
    <div class="scroll">
      {#if r.desc}<div class="desc" dir="auto">{r.desc}</div>{/if}
      <div class="say">
        {onIt(r.id, r.mark.held)}{r.mark.mail ? ` · ✉ ${r.mark.mail} waiting` : ""}{r.mark.missing ? " · its folder is not in the project now" : ""}
      </div>
      <div class="actions">
        {#if !r.mark.held}
          <button class="main" disabled={busy || r.mark.missing} onclick={() => start(hh, r.slug)}>▶ Start</button>
        {:else if r.mark.handover}
          <span class="say">Handing over: it is writing its notes…</span>
          <button onclick={() => swapNow(hh, r.slug, r.name)}>Swap now</button>
          <button onclick={() => said(roleHandover(hh, r.slug, "cancel"))}>Cancel</button>
        {:else}
          <button onclick={() => handOver(hh, r.slug, r.name)}>Hand over…</button>
        {/if}
        <button disabled={r.mark.missing} onclick={() => roleDialog.set({ mode: "settings", handle: hh, slug: r.slug })}>Settings…</button>
        <button class="danger" onclick={() => deleteRole(hh, r.slug, r.name, r.mark.held)}>Delete…</button>
      </div>
      <div class="set">
        {r.settings.agent === "codex" ? "Codex" : "Claude"}{r.settings.model ? ` · ${r.settings.model}` : ""}{r.settings.worker_agent
          ? ` · workers: ${r.settings.worker_agent}`
          : ""}{r.settings.auto_compact ? ` · auto-compact ${r.settings.auto_compact}%` : ""}
      </div>
      {#if detail?.changes.length}
        <section class="changes">
          <div class="chead">
            <strong>Changed since you last looked</strong>
            <button class="main" disabled={busy} title="You have seen these changes" onclick={() => seen(hh, r.slug)}>OK</button>
          </div>
          {#each detail.changes as c (c.path)}
            <div class="change">
              <div class="chead">
                <span class="path">{c.path}{c.before == null && !c.opaque ? " (new)" : c.after == null && !c.opaque ? " (deleted)" : ""}</span>
                {#if !c.opaque}<button disabled={busy} title="Put this file back as it was" onclick={() => undo(hh, r.slug, c.path)}>Undo</button>{/if}
              </div>
              {#if c.opaque}<div class="empty">Changed. It is not text, so it can't be shown.</div>
              {:else}<RoleDiff before={c.before} after={c.after} />{/if}
            </div>
          {/each}
        </section>
      {/if}
      {@render files("ROLE.md NOTES.md")}
    </div>
  {:else}
    {@const hh = h}
    <div class="bar">
      <button onclick={() => roleDialog.set({ mode: "new", handle: hh })}>+ New role</button>
    </div>
    <div class="scroll">
      {#each list.drafts as d (d.slug)}
        <button class="item draft" class:ready={d.ready} onclick={() => showRole(hh, d.slug)}>
          <span class="title"><span dir="auto">{d.name}</span> <span class="tag">draft</span></span>
          <span class="meta">{d.ready ? "Ready for you to look at" : d.open ? `${writer(d)} is writing it` : "Its claude was closed"}</span>
        </button>
      {/each}
      {#each list.roles as r (r.slug)}
        <div class="item">
          <button class="open" onclick={() => showRole(hh, r.slug)}>
            <span class="title">
              ⚑ <span dir="auto">{r.name}</span>
              {#if r.mark.changed}<span class="cdot" title="Changed since you last looked"></span>{/if}
            </span>
            {#if r.desc}<span class="desc" dir="auto">{r.desc}</span>{/if}
            <span class="meta">{onIt(r.id, r.mark.held)}{r.mark.mail ? ` · ✉ ${r.mark.mail}` : ""}{r.mark.missing ? " · folder missing" : ""}</span>
          </button>
          {#if !r.mark.held && !r.mark.missing}
            <button class="go" disabled={busy} onclick={() => start(hh, r.slug)}>▶ Start</button>
          {/if}
        </div>
      {/each}
      {#if !list.roles.length && !list.drafts.length}
        <div class="empty">
          No roles yet.<br />A role is a long job that stays when its claude is replaced, like a Deployer.<br />Press + New role, or
          right-click a claude ▸ Make this a role…
        </div>
      {/if}
    </div>
  {/if}
</div>

<style>
  .roles {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    font-size: 0.85rem;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    padding: 0.4rem 0.5rem;
    border-bottom: 1px solid var(--border);
  }
  .bar .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 600;
  }
  .scroll {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 0.6rem;
  }
  button {
    padding: 0.2rem 0.6rem;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 5px;
    font-size: 0.8rem;
  }
  button:hover:not(:disabled) {
    border-color: var(--border-focus);
  }
  button:disabled {
    opacity: 0.5;
    cursor: default;
  }
  button.main {
    border-color: var(--border-focus);
  }
  button.danger {
    color: var(--dot-needs);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.4rem;
    margin: 0.6rem 0;
  }
  .say,
  .set,
  .meta {
    color: var(--text-dim);
    font-size: 0.79rem;
  }
  .set {
    margin-bottom: 0.6rem;
    color: var(--text-faint);
  }
  .roles .scroll > .say {
    margin-bottom: 0.6rem;
  }
  .desc {
    color: var(--text);
    margin-bottom: 0.35rem;
    line-height: 1.4;
  }
  .who {
    display: flex;
    flex-direction: column;
    gap: 0.25rem;
    margin-top: 0.6rem;
    font-size: 0.82rem;
  }
  textarea {
    width: 100%;
    padding: 0.4rem 0.5rem;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border-focus);
    border-radius: 6px;
    font: inherit;
    resize: vertical;
  }
  .item {
    display: flex;
    align-items: center;
    gap: 0.4rem;
    width: 100%;
    margin-bottom: 0.4rem;
    padding: 0.45rem 0.55rem;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--bg);
    text-align: start;
  }
  .item:hover {
    border-color: var(--border-focus);
  }
  button.item {
    flex-direction: column;
    align-items: flex-start;
    gap: 0.1rem;
    font-size: inherit;
  }
  .item.ready {
    border-color: var(--border-focus);
  }
  .item .open {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 0.1rem;
    padding: 0;
    border: none;
    background: none;
    text-align: start;
    font-size: inherit;
  }
  .item .desc {
    margin: 0;
    color: var(--text-dim);
    font-size: 0.8rem;
  }
  .title {
    font-weight: 600;
  }
  .tag {
    padding: 0 0.35rem;
    border-radius: 0.6rem;
    background: var(--border);
    color: var(--text-dim);
    font-size: 0.7rem;
    font-weight: 400;
  }
  .cdot {
    display: inline-block;
    width: 0.45rem;
    height: 0.45rem;
    border-radius: 50%;
    background: var(--accent);
  }
  .go {
    flex: none;
  }
  .empty {
    padding: 0.6rem;
    color: var(--text-faint);
    font-size: 0.82rem;
    line-height: 1.5;
  }
  .changes {
    margin-bottom: 0.7rem;
    padding: 0.5rem;
    border: 1px solid var(--border-focus);
    border-radius: 6px;
  }
  .chead {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.5rem;
    margin-bottom: 0.3rem;
  }
  .change {
    margin-top: 0.5rem;
  }
  .path {
    font-family: ui-monospace, monospace;
    font-size: 0.75rem;
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  details {
    margin-bottom: 0.5rem;
    border: 1px solid var(--border);
    border-radius: 6px;
  }
  summary {
    padding: 0.35rem 0.55rem;
    cursor: pointer;
    font-weight: 600;
    font-size: 0.82rem;
  }
  summary .path {
    font-weight: 400;
  }
  .md,
  pre {
    margin: 0;
    padding: 0.4rem 0.6rem 0.6rem;
    border-top: 1px solid var(--border);
    overflow-wrap: anywhere;
    line-height: 1.5;
    user-select: text;
  }
  details > pre {
    overflow-x: auto;
    white-space: pre;
    font-size: 0.74rem;
  }
  .md :global(:is(p, ul, ol, pre, table, blockquote)) {
    margin: 0 0 0.45rem;
  }
  .md :global(:is(ul, ol)) {
    padding-inline-start: 1.2rem;
  }
  .md :global(:is(h1, h2, h3, h4, h5, h6)) {
    margin: 0.6rem 0 0.3rem;
    font-size: 0.88rem;
  }
  .md :global(code) {
    direction: ltr;
    unicode-bidi: isolate;
    padding: 0.05rem 0.25rem;
    border-radius: 3px;
    background: color-mix(in srgb, var(--text) 10%, transparent);
    font-size: 0.9em;
  }
  .md :global(pre) {
    direction: ltr;
    overflow-x: auto;
    padding: 0.4rem 0.5rem;
    border-radius: 4px;
    background: color-mix(in srgb, var(--text) 7%, transparent);
  }
  .md :global(pre code) {
    padding: 0;
    background: none;
  }
  .md :global(table) {
    display: block;
    overflow-x: auto;
    border-collapse: collapse;
  }
  .md :global(:is(td, th)) {
    padding: 0.15rem 0.45rem;
    border: 1px solid var(--border);
  }
</style>
