<script lang="ts">
  // ⌘S: Sonnet reads the conversation as soon as this opens, picks its name,
  // describes it in Hebrew and says whether it is unfinished
  // (`saves::describe`). The user changes nothing: Save (Enter) or Cancel (Esc),
  // and a cancel while it is still reading kills it. docs/saves.md.
  import { onDestroy, onMount } from "svelte";
  import { get } from "svelte/store";
  import { saveDialog, projects, patchProject, flashNotice, flashToast } from "../stores";
  import { cancelDescribe, describeSession, renameSession, saveSession } from "../ipc";
  import type { SessionDescription } from "../ipc";
  import { terminals } from "../terminals";
  import { rowLabel } from "../agents";

  const target = get(saveDialog);
  let result = $state<SessionDescription | null>(null);
  let error = $state<string | null>(null);
  /** The running request; an answer to any other one is dropped. */
  let reqId: string | null = null;
  let busy = false;
  let sheet: HTMLDivElement | undefined = $state();

  const row = target ? get(projects).get(target.handle)?.sessions.find((x) => x.id === target.id) : undefined;
  const kind = row?.kind;
  const subject = target ? rowLabel(kind, target.id) : "";

  onMount(() => {
    // Nothing here takes typing, so the sheet itself holds the keyboard: keys
    // must not go on to the terminal behind it.
    sheet?.focus();
    void think();
  });
  onDestroy(stop);

  function stop() {
    if (target && reqId) void cancelDescribe(target.handle, reqId).catch(() => {});
    reqId = null;
  }

  function close() {
    stop();
    saveDialog.set(null);
    terminals.refocus();
  }

  async function think() {
    if (!target || reqId) return;
    const mine = crypto.randomUUID();
    reqId = mine;
    result = null;
    error = null;
    sheet?.focus();
    try {
      const d = await describeSession(target.handle, target.id, mine);
      if (reqId === mine) result = d;
    } catch (e) {
      if (reqId === mine) error = String(e);
    } finally {
      if (reqId === mine) reqId = null;
    }
  }

  /** Save as `d` says, or without it under the row's current name. */
  async function save(d: SessionDescription | null) {
    if (!target || busy) return;
    busy = true;
    close();
    try {
      // A role's row keeps the role's name; the save still gets its own.
      if (d && d.name !== target.current && !row?.role) {
        await renameSession(target.handle, target.id, d.name);
        const p = get(projects).get(target.handle);
        if (p) {
          patchProject(target.handle, {
            sessions: p.sessions.map((s) => (s.id === target.id ? { ...s, name: d.name } : s)),
          });
        }
      }
      const saved = await saveSession(target.handle, target.id, d);
      flashToast(`Saved ✓ ${saved.title} — ⌘L to load it`);
    } catch (e) {
      flashNotice(`Could not save ${subject}: ${e}`, 8000);
    }
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      close();
    } else if (e.key === "Enter" && !e.repeat) {
      // A focused button answers Enter itself.
      if (e.target instanceof HTMLButtonElement) return;
      e.preventDefault();
      if (result) void save(result);
      else if (error) void think();
    }
  }
</script>

<div class="backdrop" role="button" tabindex="-1" onclick={close} onkeydown={() => {}}>
  <div
    bind:this={sheet}
    class="sheet"
    role="dialog"
    tabindex="-1"
    aria-label="Save session"
    aria-busy={!result && !error}
    onclick={(e) => e.stopPropagation()}
    onkeydown={onKey}
  >
    <div class="label">Save {subject}</div>
    <div class="content" aria-live="polite">
      {#if result}
        <div class="name" dir="auto">{result.name}</div>
        <!-- Always Hebrew, so RTL even when it opens with an English word. -->
        <div class="about" dir="rtl">{result.description}</div>
        <div class="status">
          {#if result.in_progress}
            <span class="badge">IN PROGRESS</span>
            {#if result.waiting_for}<span class="waiting" dir="rtl">{result.waiting_for}</span>{/if}
          {:else}
            <span class="badge done">DONE</span>
          {/if}
        </div>
      {:else if error}
        <div class="error" dir="auto">Claude could not describe this session: {error}</div>
        <div class="fallback" dir="auto">Save anyway keeps the name “{target?.current}”.</div>
      {:else}
        <div class="thinking"><span class="spinner"></span>Claude is reading the conversation…</div>
      {/if}
    </div>
    <div class="buttons">
      <button onclick={close}>Cancel</button>
      {#if error}
        <button class="anyway" onclick={() => void save(null)}>Save anyway</button>
        <button class="primary" onclick={() => void think()}>Retry</button>
      {:else}
        <button class="primary" disabled={!result} onclick={() => void save(result)}>Save</button>
      {/if}
    </div>
    <div class="hint">
      {#if error}Enter to retry · Esc to cancel{:else if result}Enter to save · Esc to cancel{:else}Esc to cancel{/if}
    </div>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.5);
    display: grid;
    place-items: center;
  }
  .sheet {
    width: min(32rem, 90vw);
    padding: 1rem;
    background: var(--bg-elev);
    border: 1px solid var(--border-focus);
    border-radius: 8px;
    outline: none;
  }
  .label {
    color: var(--label);
    font-size: 0.78rem;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    margin-bottom: 0.6rem;
  }
  /* Tall enough for a usual answer, so the sheet doesn't jump when it lands. */
  .content {
    min-height: 7rem;
  }
  .name {
    font-weight: 600;
    font-size: 1.05rem;
    unicode-bidi: plaintext;
  }
  .about {
    margin-top: 0.45rem;
    color: var(--text);
    font-size: 0.92rem;
    line-height: 1.5;
    overflow-wrap: anywhere;
  }
  .status {
    display: flex;
    align-items: baseline;
    gap: 0.6rem;
    margin-top: 0.7rem;
  }
  .badge {
    flex: none;
    padding: 0.05rem 0.45rem;
    border: 1px solid var(--warn, #e0a34a);
    border-radius: 999px;
    color: var(--warn, #e0a34a);
    font-size: 0.68rem;
    font-weight: 600;
    letter-spacing: 0.04em;
  }
  .badge.done {
    border-color: var(--border);
    color: var(--text-dim);
  }
  .waiting {
    flex: 1;
    min-width: 0;
    color: var(--warn, #e0a34a);
    font-size: 0.86rem;
    overflow-wrap: anywhere;
  }
  .thinking {
    display: flex;
    align-items: center;
    gap: 0.6rem;
    color: var(--text-dim);
    font-size: 0.9rem;
  }
  .spinner {
    width: 0.9rem;
    height: 0.9rem;
    border: 2px solid var(--border);
    border-top-color: var(--accent);
    border-radius: 50%;
    animation: spin 0.8s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  .error {
    color: var(--danger, #e06c75);
    font-size: 0.86rem;
    overflow-wrap: anywhere;
  }
  .fallback {
    margin-top: 0.5rem;
    color: var(--text-dim);
    font-size: 0.84rem;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 0.5rem;
    margin-top: 0.8rem;
  }
  button {
    padding: 0.4rem 0.9rem;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 6px;
    font: inherit;
    font-size: 0.85rem;
    cursor: pointer;
  }
  button:hover:not(:disabled),
  button.primary:not(:disabled) {
    border-color: var(--border-focus);
  }
  button:disabled {
    color: var(--text-faint);
    cursor: default;
  }
  .hint {
    margin-top: 0.6rem;
    color: var(--text-faint);
    font-size: 0.74rem;
  }
</style>
