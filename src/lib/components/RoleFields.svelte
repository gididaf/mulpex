<script lang="ts">
  // What a role is called and what it runs with (`RoleSettings`): the same
  // fields in "Make this a role…", New role, Settings and a draft's review.
  import type { RoleSettings } from "../ipc";

  let {
    name = $bindable(),
    desc = $bindable(),
    set = $bindable(),
    describe = true,
    disabled = false,
  }: {
    name: string;
    desc: string;
    set: RoleSettings;
    /** Show the one-sentence field. */
    describe?: boolean;
    disabled?: boolean;
  } = $props();

  const MODELS = { claude: ["opus", "sonnet", "haiku"], codex: [] as string[] };
  const uid = $props.id();
</script>

<div class="fields">
  <label for="{uid}-name">Name</label>
  <input id="{uid}-name" data-first bind:value={name} dir="auto" maxlength="60" spellcheck="false" placeholder="Deployer" {disabled} />
  {#if describe}
    <label for="{uid}-desc">What it does</label>
    <input id="{uid}-desc" bind:value={desc} dir="auto" placeholder="One short sentence" {disabled} />
  {/if}
  <label for="{uid}-agent">Runs on</label>
  <select id="{uid}-agent" bind:value={set.agent} {disabled} onchange={() => (set.model = "")}>
    <option value="claude">Claude</option>
    <option value="codex">Codex</option>
  </select>
  <label for="{uid}-model">Model</label>
  <input id="{uid}-model" bind:value={set.model} list="{uid}-models" spellcheck="false" autocapitalize="off" placeholder="default" {disabled} />
  <datalist id="{uid}-models">
    {#each MODELS[set.agent] as m (m)}<option value={m}></option>{/each}
  </datalist>
  <label for="{uid}-workers">Its workers</label>
  <select id="{uid}-workers" bind:value={set.worker_agent} {disabled}>
    <option value={null}>Same as the role</option>
    <option value="claude">Claude</option>
    <option value="codex">Codex</option>
    <option value="local">Local Coder</option>
  </select>
  <label for="{uid}-compact">Auto-compact</label>
  <select id="{uid}-compact" bind:value={set.auto_compact} {disabled}>
    <option value={null}>Off</option>
    {#each [50, 60, 70, 80] as p (p)}<option value={p}>at {p}% context</option>{/each}
  </select>
</div>

<style>
  .fields {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    align-items: center;
    gap: 0.45rem 0.7rem;
  }
  label {
    color: var(--text-dim);
    font-size: 0.8rem;
  }
  input,
  select {
    width: 100%;
    min-width: 0;
    padding: 0.35rem 0.5rem;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 6px;
    font: inherit;
    font-size: 0.85rem;
  }
  input:focus,
  select:focus {
    outline: none;
    border-color: var(--border-focus);
  }
</style>
