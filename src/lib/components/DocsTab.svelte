<script lang="ts">
  // The side panel's Docs tab (⌘⇧F): the project's Docs and Sheets, and an open
  // one as a live page. Always mounted, only hidden (`on`), because taking an
  // iframe out of the document reloads it (`docs.ts`).
  import { confirm } from "@tauri-apps/plugin-dialog";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { activeProjectHandle, flashToast } from "../stores";
  import { terminals } from "../terminals";
  import type { DocPage } from "../ipc";
  import {
    docs, openPages, shownPage, openPage, closePage, reloadPage, createPage, addPage, setRemoved, deletePage, refreshDocs,
  } from "../docs";

  let { on }: { on: boolean } = $props();

  const h = $derived($activeProjectHandle);
  const all = $derived(h != null ? ($docs.get(h) ?? []) : []);
  const url = $derived(h != null ? $shownPage.get(h) : undefined);
  const page = $derived(all.find((p) => p.url === url));

  let filter = $state("");
  let form: "doc" | "sheet" | "link" | null = $state(null);
  let value = $state("");
  let busy = $state(false);
  let input: HTMLInputElement | undefined = $state();

  const live = $derived(all.filter((p) => !p.removed));
  const removed = $derived(all.filter((p) => p.removed));
  const shown = $derived(live.filter((p) => title(p).toLowerCase().includes(filter.trim().toLowerCase())));

  // The list came into view: names may have changed on the pages.
  $effect(() => {
    if (on && h != null && !url) refreshDocs(h);
  });
  // Another project: its own list, not the last one's half-typed form.
  $effect(() => {
    void h;
    filter = "";
    form = null;
  });
  $effect(() => input?.focus());

  const title = (p: DocPage) => p.name || (p.kind === "doc" ? "Doc" : "Sheet");
  const icon = (kind: string) => (kind === "doc" ? "📄" : "▦");

  function ago(secs: number): string {
    const s = Math.max(0, Date.now() / 1000 - secs);
    if (s < 60) return "now";
    if (s < 3600) return `${Math.floor(s / 60)}m`;
    if (s < 86400) return `${Math.floor(s / 3600)}h`;
    if (s < 30 * 86400) return `${Math.floor(s / 86400)}d`;
    return new Date(secs * 1000).toLocaleDateString();
  }

  function start(f: typeof form) {
    form = form === f ? null : f;
    value = "";
  }

  async function submit(e: Event) {
    e.preventDefault();
    const v = value.trim();
    if (!v || busy || h == null || !form) return;
    busy = true;
    const ok = form === "link" ? await addPage(h, v) : await createPage(h, form, v);
    busy = false;
    if (ok) form = null;
  }

  async function copy(u: string) {
    try {
      await navigator.clipboard.writeText(u);
      flashToast("Link copied");
    } catch {
      flashToast("Couldn't copy");
    }
  }
  const browse = (u: string) => void openUrl(u).catch((e) => flashToast(String(e)));

  let deleting = $state(new Set<string>());
  async function deleteForGood(handle: number, p: DocPage) {
    const sure = await confirm(
      `The ${p.kind} "${title(p)}" and everything in it will be deleted. Its link stops working for everyone who has it. This can't be undone.`,
      { title: "Delete for good?", kind: "warning", okLabel: "Delete for good" },
    );
    if (!sure || deleting.has(p.url)) return;
    deleting = new Set(deleting).add(p.url);
    await deletePage(handle, p.url);
    deleting = new Set([...deleting].filter((u) => u !== p.url));
  }

  function back() {
    if (h != null) closePage(h);
    terminals.refocus();
  }
</script>

<div class="docs" class:off={!on} inert={!on}>
  {#if h == null}
    <div class="empty">No project open.</div>
  {:else if url}
    {@const hh = h}
    <div class="bar page">
      <button title="Back to the list" onclick={back}>‹ Back</button>
      <span class="name" dir="auto" title={page?.name}>{page ? title(page) : ""}</span>
      <button title="Reload the page" aria-label="Reload" onclick={() => reloadPage(hh, url)}>⟳</button>
      <button title="Copy link" aria-label="Copy link" onclick={() => copy(url)}>⧉</button>
      <button title="Open in browser" aria-label="Open in browser" onclick={() => browse(url)}>↗</button>
    </div>
  {:else}
    {@const hh = h}
    <div class="bar">
      <button class:on={form === "doc"} onclick={() => start("doc")}>+ Doc</button>
      <button class:on={form === "sheet"} onclick={() => start("sheet")}>+ Sheet</button>
      <button class:on={form === "link"} onclick={() => start("link")}>Paste a link</button>
      {#if live.length > 5}
        <input class="filter" type="search" placeholder="Filter" dir="auto" bind:value={filter} />
      {/if}
    </div>
    {#if form}
      <form class="form" onsubmit={submit}>
        <input
          bind:this={input}
          bind:value
          dir="auto"
          disabled={busy}
          spellcheck="false"
          placeholder={form === "link" ? "https://docs.dreamvps.com/d/…" : form === "doc" ? "Name of the new doc" : "Name of the new sheet"}
          onkeydown={(e) => e.key === "Escape" && (form = null)}
        />
        <button type="submit" disabled={busy || !value.trim()}>{busy ? "…" : form === "link" ? "Add" : "Create"}</button>
      </form>
    {/if}
    <div class="list">
      {#each shown as p (p.url)}
        <div class="row">
          <button class="open" onclick={() => openPage(hh, p.url)}>
            <span class="icon {p.kind}">{icon(p.kind)}</span>
            <span class="text">
              <span class="title" dir="auto">{title(p)}</span>
              <span class="meta">{p.by || "you"} · {ago(p.used)}</span>
            </span>
          </button>
          <span class="tools">
            <button title="Copy link" aria-label="Copy link" onclick={() => copy(p.url)}>⧉</button>
            <button title="Open in browser" aria-label="Open in browser" onclick={() => browse(p.url)}>↗</button>
            <button
              title="Remove from this list. The page stays online, and you can restore it."
              aria-label="Remove"
              onclick={() => setRemoved(hh, p.url, true)}>✕</button
            >
          </span>
        </div>
      {:else}
        <div class="empty">
          {#if live.length}
            Nothing matches "{filter}".
          {:else}
            No docs or sheets in this project yet.<br />Ask a claude for one, press + Doc, or paste a link.
          {/if}
        </div>
      {/each}
      {#if removed.length}
        <details>
          <summary>Removed ({removed.length})</summary>
          {#each removed as p (p.url)}
            <div class="row gone">
              <span class="icon {p.kind}">{icon(p.kind)}</span>
              <span class="title" dir="auto">{title(p)}</span>
              <button disabled={deleting.has(p.url)} onclick={() => setRemoved(hh, p.url, false)}>Restore</button>
              <button
                class="danger"
                title="Delete the page itself, for everyone"
                disabled={deleting.has(p.url)}
                onclick={() => deleteForGood(hh, p)}>{deleting.has(p.url) ? "Deleting…" : "Delete for good"}</button
              >
            </div>
          {/each}
        </details>
      {/if}
    </div>
  {/if}
  <div class="frames" class:off={!url}>
    {#each $openPages as p (`${p.handle} ${p.url} ${p.load}`)}
      <iframe
        class:off={!on || p.handle !== h || p.url !== url}
        src={p.url}
        title="Docs & Sheets page"
        sandbox="allow-scripts allow-same-origin allow-forms allow-modals allow-popups allow-popups-to-escape-sandbox allow-downloads"
        allow="clipboard-write"
        referrerpolicy="no-referrer"
      ></iframe>
    {/each}
  </div>
</div>

<style>
  .docs {
    position: relative;
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
  }
  /* Hidden, but laid out at its real size: the pages inside keep their scroll. */
  .docs.off {
    position: absolute;
    inset: 0;
    visibility: hidden;
    pointer-events: none;
  }
  .bar,
  .form {
    display: flex;
    align-items: center;
    gap: 0.3rem;
    min-height: 1.9rem;
    padding: 0.2rem 0.6rem;
    border-bottom: 1px solid var(--border);
  }
  button {
    border: none;
    background: none;
    color: var(--text-dim);
    padding: 0.15rem 0.4rem;
    border-radius: 4px;
    font-size: 0.78rem;
    white-space: nowrap;
  }
  button:hover:not(:disabled),
  button.on {
    background: var(--border);
    color: var(--text);
  }
  .bar.page button[aria-label],
  .tools button {
    font-size: 0.95rem;
    line-height: 1;
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 0.8rem;
    font-weight: 600;
  }
  input {
    flex: 1;
    min-width: 0;
    padding: 0.25rem 0.45rem;
    border: 1px solid var(--border);
    border-radius: 4px;
    background: var(--bg);
    color: var(--text);
    font: inherit;
    font-size: 0.8rem;
  }
  input:focus {
    outline: none;
    border-color: var(--border-focus);
  }
  .filter {
    max-width: 9rem;
    margin-inline-start: auto;
  }
  .list {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
  }
  .row {
    display: flex;
    align-items: center;
    padding-inline-end: 0.4rem;
    border-bottom: 1px solid var(--border);
  }
  .open {
    display: flex;
    align-items: center;
    gap: 0.55rem;
    flex: 1;
    min-width: 0;
    padding: 0.45rem 0.4rem 0.45rem 0.8rem;
    border-radius: 0;
    text-align: start;
  }
  .row:hover {
    background: rgba(255, 255, 255, 0.04);
  }
  .open:hover:not(:disabled) {
    background: none;
  }
  .icon {
    width: 1.1rem;
    text-align: center;
    font-size: 0.95rem;
  }
  .icon.sheet {
    color: #4caf7a;
  }
  .text {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-width: 0;
  }
  .title {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text);
    font-size: 0.85rem;
  }
  .meta {
    color: var(--text-faint);
    font-size: 0.72rem;
  }
  .tools {
    display: flex;
  }
  details {
    padding: 0.5rem 0.8rem;
    color: var(--text-faint);
    font-size: 0.78rem;
  }
  summary {
    cursor: pointer;
  }
  .row.gone {
    gap: 0.5rem;
    padding: 0.3rem 0;
  }
  .row.gone .title {
    flex: 1;
    color: var(--text-dim);
  }
  button.danger:hover:not(:disabled) {
    color: var(--danger, #f85149);
  }
  .empty {
    padding: 1.2rem 0.9rem;
    color: var(--text-faint);
    font-size: 0.85rem;
    line-height: 1.5;
  }
  .frames {
    position: relative;
    flex: 1;
    min-height: 0;
  }
  /* The list takes the room; the pages stay mounted behind it. */
  .frames.off {
    position: absolute;
    inset: 1.9rem 0 0;
    visibility: hidden;
    pointer-events: none;
  }
  /* At 80%: the pages are made for a phone's width and up, and the panel at its
     default is narrower than one (a doc's Save button was cut off). */
  iframe {
    position: absolute;
    top: 0;
    left: 0;
    width: 125%;
    height: 125%;
    transform: scale(0.8);
    transform-origin: 0 0;
    border: none;
  }
  iframe.off {
    visibility: hidden;
    pointer-events: none;
  }
</style>
