<script lang="ts">
  // ⌘S's name box: the row's name is the placeholder (an empty box saves
  // under it), a typed name renames the row too, and Suggest (⌘G) has Sonnet
  // read the conversation and fill the box (`saves::suggest_name`). Esc
  // cancels the save. docs/saves.md.
  import { saveName, projects, patchProject, flashNotice, flashToast } from "../stores";
  import { renameSession, saveSession, suggestSessionName } from "../ipc";
  import { terminals } from "../terminals";
  import { get } from "svelte/store";
  import { rowLabel } from "../agents";

  const target = get(saveName);
  let value = $state("");
  let suggesting = $state(false);
  let error = $state<string | null>(null);
  let busy = false;
  let inputEl: HTMLInputElement | undefined = $state();

  const subject = $derived.by(() => {
    if (!target) return "";
    const s = $projects.get(target.handle)?.sessions.find((x) => x.id === target.id);
    return rowLabel(s?.kind, target.id);
  });

  $effect(() => {
    inputEl?.focus();
  });

  /** Still this box: a late answer must not land in a box opened since. */
  const stillOpen = () => {
    const now = get(saveName);
    return now != null && target != null && now.handle === target.handle && now.id === target.id;
  };

  function close() {
    saveName.set(null);
    terminals.refocus();
  }

  async function suggest() {
    if (!target || suggesting) return;
    suggesting = true;
    error = null;
    try {
      const name = await suggestSessionName(target.handle, target.id);
      if (!stillOpen()) return;
      value = name;
      inputEl?.focus();
      inputEl?.select();
    } catch (e) {
      if (stillOpen()) error = `Could not suggest a name: ${e}`;
    } finally {
      suggesting = false;
    }
  }

  async function save() {
    if (!target || busy) return;
    busy = true;
    const name = value.trim();
    close();
    const label = rowLabel(get(projects).get(target.handle)?.sessions.find((x) => x.id === target.id)?.kind, target.id);
    try {
      if (name && name !== target.current) {
        await renameSession(target.handle, target.id, name);
        const p = get(projects).get(target.handle);
        if (p) {
          patchProject(target.handle, {
            sessions: p.sessions.map((s) => (s.id === target.id ? { ...s, name } : s)),
          });
        }
      }
      const saved = await saveSession(target.handle, target.id);
      flashToast(`Saved ✓ ${saved.title} — ⌘L to load it`);
    } catch (e) {
      flashNotice(`Could not save ${label}: ${e}`, 8000);
    }
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Enter" && !e.isComposing) {
      e.preventDefault();
      save();
    } else if (e.key === "Escape") {
      e.preventDefault();
      close();
    } else if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "g") {
      e.preventDefault();
      suggest();
    }
  }
</script>

<div class="backdrop" role="button" tabindex="-1" onclick={close} onkeydown={() => {}}>
  <div
    class="sheet"
    role="dialog"
    tabindex="-1"
    aria-label="Save session"
    onclick={(e) => e.stopPropagation()}
    onkeydown={onKey}
  >
    <div class="label">Save {subject}</div>
    <div class="row">
      <input
        bind:this={inputEl}
        bind:value
        dir="auto"
        placeholder={target?.current ?? ""}
        spellcheck="false"
      />
      <button class="suggest" onclick={suggest} disabled={suggesting} title="Sonnet reads the whole conversation and suggests a name (⌘G)">
        {suggesting ? "Thinking…" : "✨ Suggest"}
      </button>
    </div>
    {#if error}
      <div class="error" dir="auto">{error}</div>
    {/if}
    <div class="hint">Enter to save · Esc to cancel · ⌘G suggest · empty keeps the current name</div>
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
    width: min(30rem, 90vw);
    padding: 1rem;
    background: var(--bg-elev);
    border: 1px solid var(--border-focus);
    border-radius: 8px;
  }
  .label {
    color: var(--label);
    font-size: 0.78rem;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    margin-bottom: 0.5rem;
  }
  .row {
    display: flex;
    gap: 0.5rem;
  }
  input {
    flex: 1;
    min-width: 0;
    padding: 0.5rem;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 6px;
    font: inherit;
  }
  input:focus {
    outline: none;
    border-color: var(--border-focus);
  }
  input::placeholder {
    color: var(--text-faint);
  }
  .suggest {
    flex: none;
    padding: 0 0.75rem;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 6px;
    font: inherit;
    font-size: 0.85rem;
    cursor: pointer;
    white-space: nowrap;
  }
  .suggest:hover:not(:disabled) {
    border-color: var(--border-focus);
  }
  .suggest:disabled {
    color: var(--text-faint);
    cursor: default;
  }
  .error {
    margin-top: 0.5rem;
    color: var(--danger, #e06c75);
    font-size: 0.8rem;
  }
  .hint {
    margin-top: 0.5rem;
    color: var(--text-faint);
    font-size: 0.74rem;
  }
</style>
