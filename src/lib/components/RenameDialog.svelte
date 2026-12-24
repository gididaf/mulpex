<script lang="ts">
  import { rename, projects, patchProject } from "../stores";
  import { renameSession } from "../ipc";
  import { terminals } from "../terminals";
  import { get } from "svelte/store";
  import { rowLabel } from "../agents";

  let value = $state(get(rename)?.value ?? "");
  let inputEl: HTMLInputElement | undefined = $state();

  let error = $state("");
  const row = $derived($rename ? $projects.get($rename.handle)?.sessions.find((x) => x.id === $rename!.id) : undefined);
  /** A role's row is named by the role, which always has a name. */
  const role = $derived(!!row?.role);

  const subject = $derived.by(() => {
    const r = $rename;
    if (!r) return "";
    return role ? `role ${row?.name ?? ""}` : rowLabel(row?.kind, r.id);
  });

  $effect(() => {
    inputEl?.focus();
    inputEl?.select();
  });

  function cancel() {
    rename.set(null);
    terminals.refocus();
  }

  async function save() {
    const r = get(rename);
    if (!r) return;
    const name = value.trim();
    try {
      await renameSession(r.handle, r.id, name);
    } catch (e) {
      if (!role) throw e;
      error = String(e);
      return;
    }
    const p = get(projects).get(r.handle);
    if (p) {
      patchProject(r.handle, {
        sessions: p.sessions.map((s) =>
          s.id === r.id ? { ...s, name: name || null } : s,
        ),
      });
    }
    rename.set(null);
    terminals.refocus();
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Enter") {
      e.preventDefault();
      save();
    } else if (e.key === "Escape") {
      e.preventDefault();
      cancel();
    }
  }
</script>

<div
  class="backdrop"
  role="button"
  tabindex="-1"
  onclick={cancel}
  onkeydown={() => {}}
>
  <div
    class="sheet"
    role="dialog"
    tabindex="-1"
    aria-label="Rename session"
    onclick={(e) => e.stopPropagation()}
    onkeydown={() => {}}
  >
    <div class="label">Rename {subject}</div>
    <input
      bind:this={inputEl}
      bind:value
      onkeydown={onKey}
      placeholder={role ? "name" : "name (empty clears)"}
    />
    {#if error}<div class="err" role="alert">{error}</div>{/if}
    <div class="hint">Enter to save · Esc to cancel{role ? "" : " · empty restores the task line"}</div>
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
    width: min(24rem, 90vw);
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
  input {
    width: 100%;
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
  .err {
    margin-top: 0.5rem;
    color: var(--warn, #e0a34a);
    font-size: 0.8rem;
  }
  .hint {
    margin-top: 0.5rem;
    color: var(--text-faint);
    font-size: 0.74rem;
  }
</style>
