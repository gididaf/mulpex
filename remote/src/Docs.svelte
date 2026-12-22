<script module lang="ts">
  /** Mirrors `src-tauri/src/docs.rs` `Page` (removed ones aren't sent). */
  export type DocPage = { kind: "doc" | "sheet"; url: string; name: string; by: string; used: number };
</script>

<script lang="ts">
  // The project's Docs & Sheets. A tap opens the live page in the phone's
  // browser: the pages work well on a phone and need nothing from here.
  let {
    project,
    pages,
    loading,
    onback,
  }: { project: string; pages: DocPage[] | null; loading: boolean; onback: () => void } = $props();

  /** The host is trusted, but a tap must only ever open a Docs or Sheets page. */
  const SAFE = /^https:\/\/(docs\.dreamvps\.com\/d|sheets\.dreamvps\.com\/s)\/[A-Za-z0-9_-]+$/;
  const shown = $derived((pages ?? []).filter((p) => SAFE.test(p.url)));

  function ago(secs: number): string {
    const s = Math.max(0, Date.now() / 1000 - secs);
    if (s < 60) return "now";
    if (s < 3600) return `${Math.floor(s / 60)}m`;
    if (s < 86400) return `${Math.floor(s / 3600)}h`;
    if (s < 30 * 86400) return `${Math.floor(s / 86400)}d`;
    return new Date(secs * 1000).toLocaleDateString();
  }
</script>

<div class="docs">
  <header>
    <button class="back" onclick={onback} aria-label="Back">‹</button>
    <span class="title">Docs</span>
    <span class="project" dir="auto">{project}</span>
  </header>
  <div class="list">
    {#each shown as p (p.url)}
      <a class="page" href={p.url} target="_blank" rel="noopener noreferrer">
        <span class="icon {p.kind}">{p.kind === "doc" ? "📄" : "▦"}</span>
        <span class="text">
          <span class="name" dir="auto">{p.name || (p.kind === "doc" ? "Doc" : "Sheet")}</span>
          <span class="meta">{p.by || "you"} · {ago(p.used)}</span>
        </span>
        <span class="go">↗</span>
      </a>
    {:else}
      <div class="empty">
        {loading ? "Loading…" : "No docs or sheets in this project yet. Ask a claude for one."}
      </div>
    {/each}
  </div>
</div>

<style>
  .docs {
    display: flex;
    flex-direction: column;
    height: 100dvh;
    padding-top: env(safe-area-inset-top);
    padding-bottom: env(safe-area-inset-bottom);
    box-sizing: border-box;
  }
  header {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    padding: 0.6rem 0.8rem;
    border-bottom: 1px solid var(--border);
  }
  .back {
    border: 0;
    background: none;
    color: var(--accent);
    font-size: 1.6rem;
    line-height: 1;
    padding: 0 0.4rem 0 0;
  }
  .title {
    font-weight: 600;
  }
  .project {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--label);
    font-size: 0.85rem;
  }
  .list {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
  }
  .page {
    display: flex;
    align-items: center;
    gap: 0.7rem;
    padding: 0.75rem 0.9rem;
    border-bottom: 1px solid var(--border);
    color: var(--text);
    text-decoration: none;
  }
  .page:active {
    background: var(--bg-elev);
  }
  .icon {
    width: 1.4rem;
    text-align: center;
    font-size: 1.1rem;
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
  .name {
    overflow-wrap: anywhere;
    unicode-bidi: plaintext;
  }
  .meta,
  .go {
    color: var(--label);
    font-size: 0.78rem;
  }
  .empty {
    padding: 2rem 1rem;
    color: var(--label);
    text-align: center;
  }
</style>
