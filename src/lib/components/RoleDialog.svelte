<script lang="ts">
  // The role dialogs (docs/roles.md): "Make this a role…" on a running claude,
  // New role, and a role's Settings. The first two only start a draft: a claude
  // writes it, and the user answers it once in the Roles tab.
  import { onMount, tick } from "svelte";
  import { get } from "svelte/store";
  import { rowLabel } from "../agents";
  import { roleFromRow, roleNew, roleSettings, type RoleSettings, type SessionInfo } from "../ipc";
  import { DEFAULT_SETTINGS, loadRoles, roleDialog, roles, showRole, type RoleDialogState } from "../roles";
  import { flashToast, projects } from "../stores";
  import { terminals } from "../terminals";
  import RoleFields from "./RoleFields.svelte";

  let { onnew }: { /** New role: the claude that will write it, to add and focus. */ onnew: (handle: number, info: SessionInfo) => Promise<void> } = $props();

  // Fixed while it is open: it is about the row or role it was opened on.
  const d: RoleDialogState | null = get(roleDialog);
  const row = d?.mode === "convert" ? get(projects).get(d.handle)?.sessions.find((s) => s.id === d.id) : undefined;
  const role = d?.mode === "settings" ? get(roles).get(d.handle)?.roles.find((r) => r.slug === d.slug) : undefined;

  let name = $state(role?.name ?? row?.name ?? "");
  let desc = $state(role?.desc ?? "");
  let words = $state("");
  let set = $state<RoleSettings>(
    role
      ? { ...role.settings }
      : row
        ? { ...DEFAULT_SETTINGS, agent: row.kind === "codex" ? "codex" : "claude", auto_compact: row.auto_compact }
        : { ...DEFAULT_SETTINGS, auto_compact: 50 },
  );
  let busy = $state(false);
  let error = $state("");
  let sheet: HTMLElement | undefined = $state();

  /** It runs with an older Mulpex's tools, so it could never hand the draft in. */
  const old = !!row?.outdated;
  const title = !d ? "" : d.mode === "convert" ? `Make ${row ? rowLabel(row.kind, row.id) : "this"} a role` : d.mode === "new" ? "New role" : `Settings of ${role?.name ?? ""}`;
  const go = d?.mode === "settings" ? "Save" : d?.mode === "new" ? "Start writing" : "Write the draft";

  onMount(() => {
    const first = sheet?.querySelector<HTMLInputElement>("input");
    first?.focus();
    first?.select();
  });

  function close() {
    roleDialog.set(null);
    terminals.refocus();
  }

  async function submit() {
    if (!d || busy || old || !name.trim()) return;
    busy = true;
    error = "";
    try {
      if (d.mode === "settings") {
        await roleSettings(d.handle, d.slug, name, desc, $state.snapshot(set));
      } else if (d.mode === "convert") {
        const slug = await roleFromRow(d.handle, d.id, name, words.trim(), $state.snapshot(set));
        await loadRoles(d.handle);
        showRole(d.handle, slug);
        flashToast(`${row ? rowLabel(row.kind, row.id) : "It"} is writing the role. You approve it in the Roles tab.`, 6000);
      } else {
        const info = await roleNew(d.handle, name, words.trim(), $state.snapshot(set));
        await onnew(d.handle, info);
        void loadRoles(d.handle);
      }
      roleDialog.set(null);
      await tick();
      terminals.refocus();
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      close();
    } else if (e.key === "Enter" && !e.repeat && !e.isComposing) {
      // A button answers Enter itself, and the text box takes a new line.
      const t = e.target;
      if (t instanceof HTMLButtonElement || t instanceof HTMLSelectElement) return;
      if (t instanceof HTMLTextAreaElement && !e.metaKey) return;
      e.preventDefault();
      void submit();
    }
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="backdrop" onclick={close}>
  <div class="sheet" role="dialog" tabindex="-1" aria-label={title} bind:this={sheet} onclick={(e) => e.stopPropagation()} onkeydown={onKey}>
    <div class="label">{title}</div>
    {#if old}
      <div class="warn">It started on an older Mulpex. Restart it first (↻ on its row), then make it a role.</div>
    {:else if d?.mode === "convert"}
      <p>It writes its job, notes and scripts into the role. Nothing old is deleted until you press Create.</p>
    {:else if d?.mode === "new"}
      <p>A new claude asks you what it needs, then writes the role. You approve it before it is created.</p>
    {/if}
    <RoleFields bind:name bind:desc bind:set describe={d?.mode === "settings"} disabled={busy || old} />
    {#if d && d.mode !== "settings"}
      <textarea
        bind:value={words}
        dir="auto"
        rows="4"
        disabled={busy || old}
        placeholder={d.mode === "new" ? "The job, in a few words" : "Anything it should keep, change or leave out (optional)"}
      ></textarea>
    {:else}
      <div class="hint">A new agent or model counts from the next start or hand over.</div>
    {/if}
    {#if error}<div class="warn" role="alert">{error}</div>{/if}
    <div class="buttons">
      <button onclick={close}>Cancel</button>
      <button class="main" disabled={busy || old || !name.trim()} onclick={submit}>{busy ? "…" : go}</button>
    </div>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 20;
    background: rgba(0, 0, 0, 0.5);
    display: grid;
    place-items: center;
  }
  .sheet {
    width: min(30rem, 92vw);
    max-height: 92vh;
    overflow-y: auto;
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
  p {
    margin: 0 0 0.7rem;
    color: var(--text-dim);
    font-size: 0.82rem;
    line-height: 1.4;
  }
  textarea {
    width: 100%;
    margin-top: 0.7rem;
    padding: 0.45rem 0.5rem;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 6px;
    font: inherit;
    font-size: 0.85rem;
    resize: vertical;
  }
  textarea:focus {
    outline: none;
    border-color: var(--border-focus);
  }
  .hint {
    margin-top: 0.6rem;
    color: var(--text-faint);
    font-size: 0.76rem;
  }
  .warn {
    margin: 0.6rem 0;
    color: var(--warn, #e0a34a);
    font-size: 0.82rem;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 0.5rem;
    margin-top: 0.9rem;
  }
  button {
    padding: 0.35rem 0.9rem;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 6px;
  }
  button.main {
    border-color: var(--border-focus);
  }
  button:disabled {
    opacity: 0.5;
    cursor: default;
  }
</style>
