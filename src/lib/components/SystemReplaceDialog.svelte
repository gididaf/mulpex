<script lang="ts">
  import {
    systemReplaceGet,
    systemReplaceSet,
    systemReplaceStats,
    systemReplaceSent,
    systemReplaceView,
    type SystemReplaceRule,
    type SystemReplaceStats,
    type SystemReplaceLastSent,
    type SystemReplaceRow,
    type ProjectHandle,
  } from "../ipc";
  import SystemReplaceDiff from "./SystemReplaceDiff.svelte";

  // Mulpex ▸ System Text Replacements… (`system_replace.rs`): OLD → NEW rules the
  // daemon's proxy applies to the system text of interactive claudes and codexes,
  // each rule ticked per agent. Off by default. Saved on the machine `host` names
  // (0 = this one, else a remote host). Each rule shows how many real requests it
  // changed since the daemon started, and "Last sent" lists the open rows whose
  // system prompt went through their rules, as it went out (the proof). "View
  // system prompt" needs neither rules nor a running agent: a hidden one is
  // started in the active project and its prompt caught (`system_view.rs`).
  let {
    host,
    hostLabel,
    project,
    onclose,
  }: {
    host: number;
    hostLabel: string | null;
    /** The project "View system prompt" looks in (null: none is open). */
    project: { handle: ProjectHandle; name: string } | null;
    onclose: () => void;
  } = $props();

  let enabled = $state(false);
  let rules = $state<SystemReplaceRule[]>([]);
  let loaded = $state(false);
  let error = $state("");
  let busy = $state(false);
  let saved = $state(false);
  let stats = $state<SystemReplaceStats | null>(null);
  let now = $state(Date.now());

  $effect(() => {
    systemReplaceGet(host)
      .then((s) => {
        enabled = s.enabled;
        rules = s.rules.map(normalize);
        loaded = true;
      })
      .catch((e) => (error = String(e)));
  });

  // Live use, refreshed while the dialog is open.
  $effect(() => {
    const load = () => {
      now = Date.now();
      systemReplaceStats(host)
        .then((s) => (stats = s))
        .catch(() => {});
    };
    load();
    const t = setInterval(load, 3000);
    return () => clearInterval(t);
  });

  function ago(ms: number): string {
    const s = Math.max(0, Math.round((now - ms) / 1000));
    if (s < 60) return `${s}s ago`;
    if (s < 3600) return `${Math.round(s / 60)}m ago`;
    if (s < 86400) return `${Math.round(s / 3600)}h ago`;
    return `${Math.round(s / 86400)}d ago`;
  }

  // An older host's file has no ticks: Claude on, Codex off (as the backend reads it).
  function normalize(r: SystemReplaceRule): SystemReplaceRule {
    return { ...r, claude: r.claude ?? true, codex: r.codex ?? false };
  }

  const AGENTS = [
    { key: "claude", label: "Claude" },
    { key: "codex", label: "Codex" },
  ] as const;

  function hitOf(r: SystemReplaceRule, agent: string) {
    return stats?.rules.find((x) => (x.agent ?? "claude") === agent && x.old === r.old && x.new === r.new);
  }

  function use(r: SystemReplaceRule, agent: string): string {
    const hit = hitOf(r, agent);
    if (!hit) {
      return stats?.rows?.some((x) => x.agent === agent)
        ? "changed no request yet"
        : "changed no request yet — waiting for a first prompt";
    }
    return `changed ${hit.changed} request${hit.changed === 1 ? "" : "s"} · last ${ago(hit.at)}`;
  }

  const ticked = (r: SystemReplaceRule, agent: string) => (agent === "codex" ? r.codex : r.claude);
  const codexWanted = $derived(enabled && rules.some((r) => r.enabled && r.codex));

  // The popup over this one (null = closed): a row's last prompt as a diff, or
  // the whole prompt of a new agent (`whole`).
  let diffFor = $state<{ label: string; what: string; sent: SystemReplaceLastSent; whole: boolean } | null>(null);

  const wordOf = (agent: string) => AGENTS.find((a) => a.key === agent)?.label ?? agent;
  const rowLabel = (r: SystemReplaceRow) => `${r.project} · ${r.agent}#${r.id}${r.name ? ` · ${r.name}` : ""}`;

  let viewError = $state("");
  async function showRow(r: SystemReplaceRow) {
    viewError = "";
    try {
      const sent = await systemReplaceSent(host, r.agent, r.session);
      diffFor = { label: wordOf(r.agent), what: `${rowLabel(r)} · last system prompt`, sent, whole: false };
    } catch (e) {
      viewError = String(e);
    }
  }

  let viewing = $state<string | null>(null);
  let closed = false;
  $effect(() => () => {
    closed = true;
  });
  async function view(agent: string) {
    if (viewing || !project) return;
    const { handle, name } = project;
    viewing = agent;
    viewError = "";
    try {
      const sent = await systemReplaceView(handle, agent);
      if (!closed) diffFor = { label: wordOf(agent), what: `system prompt of a new ${agent} in ${name}`, sent, whole: true };
    } catch (e) {
      viewError = String(e);
    } finally {
      viewing = null;
    }
  }

  // Any edit makes "Saved" stale.
  function touched() {
    saved = false;
  }

  const current = () => ({ enabled, rules: rules.map((r) => ({ ...r })) });
  const emptyOld = $derived(rules.findIndex((r) => r.old === ""));

  function add() {
    rules.push({ old: "", new: "", enabled: true, claude: true, codex: false });
    touched();
  }

  function move(i: number, d: number) {
    const j = i + d;
    if (j < 0 || j >= rules.length) return;
    [rules[i], rules[j]] = [rules[j], rules[i]];
    touched();
  }

  function remove(i: number) {
    rules.splice(i, 1);
    touched();
  }

  async function save() {
    if (busy || !loaded) return;
    busy = true;
    error = "";
    try {
      const s = await systemReplaceSet(host, current());
      enabled = s.enabled;
      rules = s.rules.map(normalize);
      saved = true;
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape" && !diffFor) {
      e.preventDefault();
      onclose();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="backdrop" role="button" tabindex="-1" onclick={onclose} onkeydown={() => {}}>
  <div
    class="sheet"
    role="dialog"
    tabindex="-1"
    aria-label="System Text Replacements"
    onclick={(e) => e.stopPropagation()}
    onkeydown={() => {}}
  >
    <div class="label">System Text Replacements{hostLabel ? ` · ${hostLabel}` : ""}</div>
    <p class="about">
      Replaces OLD with NEW in the system prompt of every claude and codex Mulpex starts (new, restored,
      spawned, restarted) — tick which agents each rule is for. For a codex that is its instructions and
      developer messages. Mulpex's background process does it on each request, so any version works. Rules
      run in order; text is literal and case-sensitive; an empty NEW deletes. Running agents keep their
      rules until restarted (⌘⇧R).
    </p>

    <label class="switch">
      <input type="checkbox" bind:checked={enabled} onchange={touched} />
      Enabled
    </label>

    <div class="rules" class:off={!enabled}>
      {#each rules as rule, i (i)}
        <div class="rule">
          <div class="head">
            <div class="who">
              <label class="tick">
                <input type="checkbox" bind:checked={rule.enabled} onchange={touched} />
                {i + 1}
              </label>
              <label class="tick agent" class:dim={!rule.enabled}>
                <input type="checkbox" bind:checked={rule.claude} onchange={touched} />
                Claude
              </label>
              <label class="tick agent" class:dim={!rule.enabled}>
                <input type="checkbox" bind:checked={rule.codex} onchange={touched} />
                Codex
              </label>
            </div>
            <div class="btns">
              <button class="icon" title="Move up" disabled={i === 0} onclick={() => move(i, -1)}>↑</button>
              <button class="icon" title="Move down" disabled={i === rules.length - 1} onclick={() => move(i, 1)}
                >↓</button
              >
              <button class="icon x" title="Remove rule" onclick={() => remove(i)}>✕</button>
            </div>
          </div>
          <div class="pair" class:dim={!rule.enabled}>
            <span class="k">OLD</span>
            <textarea
              dir="auto"
              rows="3"
              spellcheck="false"
              class:bad={rule.old === ""}
              bind:value={rule.old}
              oninput={touched}
            ></textarea>
            <span class="k">NEW</span>
            <textarea
              dir="auto"
              rows="3"
              spellcheck="false"
              placeholder="(empty deletes OLD)"
              bind:value={rule.new}
              oninput={touched}
            ></textarea>
          </div>
          {#if stats?.supported && enabled && rule.enabled && rule.old !== ""}
            {#each AGENTS as a (a.key)}
              {#if ticked(rule, a.key)}
                <div class="use" class:never={!hitOf(rule, a.key)}>{a.label}: {use(rule, a.key)}</div>
              {/if}
            {/each}
          {/if}
          {#if !rule.claude && !rule.codex && rule.enabled}
            <div class="use never">Ticked for no agent — it does nothing.</div>
          {/if}
        </div>
      {/each}
      <button class="plain addrule" onclick={add}>+ Add rule</button>
    </div>

    {#if emptyOld >= 0}
      <div class="error">Rule {emptyOld + 1}: OLD must not be empty.</div>
    {/if}
    {#if error}
      <div class="error">{error}</div>
    {/if}
    <div class="sent">
      <div class="k">SYSTEM PROMPT</div>
      <div class="viewrow">
        {#each AGENTS as a (a.key)}
          <button class="plain small" disabled={viewing != null || !project} onclick={() => view(a.key)}>
            {viewing === a.key ? `Reading ${a.label}'s…` : `View ${a.label} system prompt`}
          </button>
        {/each}
        <span class="hint">
          {project
            ? `What a new one in ${project.name} sends, with the saved rules. A few seconds, no tokens.`
            : "Open a project first."}
        </span>
      </div>
      {#if viewError}
        <div class="error pre">{viewError}</div>
      {/if}
    </div>
    {#if stats?.per_row}
      <div class="sent">
        <div class="k">LAST SENT</div>
        {#each stats.rows ?? [] as r (`${r.agent} ${r.session}`)}
          <div class="sentrow">
            <span class="rowtext">
              {r.project} · {r.agent}#{r.id} · {ago(r.at)} ·
              {r.changed_by.length > 0
                ? `changed by ${r.changed_by.length} rule${r.changed_by.length === 1 ? "" : "s"}`
                : "no rule matched"}{r.name ? ` · ${r.name}` : ""}
            </span>
            <button class="plain small" onclick={() => showRow(r)}>View diff</button>
          </div>
        {:else}
          <div class="hint">
            Nothing yet. A claude or codex started with rules shows here after its first prompt.
          </div>
        {/each}
      </div>
    {:else if stats?.supported && stats.last && Object.keys(stats.last).length > 0}
      <div class="sent">
        <div class="k">LAST SENT</div>
        {#each AGENTS as a (a.key)}
          {@const sent = stats.last[a.key]}
          {#if sent}
            <div class="sentrow">
              <span>
                {a.label} · {ago(sent.at)} · {sent.via} ·
                {sent.changed_by.length > 0
                  ? `changed by ${sent.changed_by.length} rule${sent.changed_by.length === 1 ? "" : "s"}`
                  : "no rule matched"}
              </span>
              <button class="plain small" onclick={() =>
                (diffFor = { label: a.label, what: `${a.label} · last system message`, sent, whole: false })}>View diff</button>
            </div>
          {/if}
        {/each}
        <div class="hint">
          This may be a small follow-up instead of the whole prompt. Quit Mulpex fully (⌘Q) and open it again once to
          see each row's whole prompt here.
        </div>
      </div>
    {/if}
    {#if stats?.supported && stats.codex !== true && codexWanted}
      <div class="error">
        Mulpex's background process on this machine is too old for Codex replacements. Quit Mulpex fully (⌘Q) and open
        it again once. Until then, codexes with rules fail to start.
      </div>
    {/if}
    {#if stats && !stats.supported}
      <div class="error">
        Mulpex's background process on this machine is too old for replacements. Quit Mulpex fully (⌘Q) and open it
        again once — your claudes are restored. Until then, claudes with rules fail to start.
      </div>
    {/if}

    <div class="actions">
      <span class="hint">{saved ? "Saved · used from the next launch" : "Esc to close"}</span>
      <div class="end">
        <button class="plain" onclick={onclose}>Cancel</button>
        <button class="primary" disabled={busy || !loaded || emptyOld >= 0} onclick={save}>Save</button>
      </div>
    </div>
  </div>
</div>

{#if diffFor}
  <SystemReplaceDiff agent={diffFor.label} what={diffFor.what} sent={diffFor.sent} whole={diffFor.whole} onclose={() => (diffFor = null)} />
{/if}

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.5);
    display: grid;
    place-items: center;
  }
  .sheet {
    width: min(46rem, 94vw);
    max-height: 88vh;
    overflow-y: auto;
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
  .about {
    margin: 0 0 0.6rem;
    color: var(--text-faint);
    font-size: 0.82rem;
    line-height: 1.4;
  }
  code,
  .mono {
    font-family: ui-monospace, monospace;
  }
  .switch,
  .tick {
    display: inline-flex;
    align-items: center;
    gap: 0.4rem;
    font-size: 0.85rem;
    cursor: pointer;
  }
  .rules {
    display: flex;
    flex-direction: column;
    gap: 0.6rem;
    margin-top: 0.7rem;
  }
  .rules.off .pair {
    opacity: 0.55;
  }
  .rule {
    padding: 0.5rem 0.6rem;
    border: 1px solid var(--border);
    border-radius: 6px;
  }
  .head {
    display: flex;
    justify-content: space-between;
    align-items: center;
    margin-bottom: 0.35rem;
  }
  .btns {
    display: flex;
    gap: 0.25rem;
  }
  .pair {
    display: grid;
    grid-template-columns: 2.6rem 1fr;
    gap: 0.35rem 0.5rem;
    align-items: start;
  }
  .pair.dim {
    opacity: 0.5;
  }
  .k {
    color: var(--label);
    font-size: 0.72rem;
    letter-spacing: 0.06em;
    padding-top: 0.45rem;
  }
  textarea {
    min-width: 0;
    resize: vertical;
    padding: 0.4rem 0.5rem;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 6px;
    font-family: ui-monospace, monospace;
    font-size: 0.82rem;
    unicode-bidi: plaintext;
  }
  textarea:focus {
    outline: none;
    border-color: var(--border-focus);
  }
  textarea.bad {
    border-color: #e5534b;
  }
  button {
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 6px;
    font: inherit;
    cursor: pointer;
  }
  button:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .plain {
    padding: 0.4rem 0.8rem;
  }
  .icon {
    padding: 0.1rem 0.45rem;
    font-size: 0.8rem;
  }
  .x:hover:not(:disabled) {
    color: #e5534b;
    border-color: #e5534b;
  }
  .addrule {
    align-self: flex-start;
  }
  .error {
    margin-top: 0.5rem;
    color: #e5534b;
    font-size: 0.8rem;
  }
  .use {
    margin: 0.35rem 0 0 3.1rem;
    color: #3fb950;
    font-size: 0.74rem;
  }
  .use.never {
    color: var(--text-faint);
  }
  .who {
    display: flex;
    align-items: center;
    gap: 0.9rem;
  }
  .agent {
    font-size: 0.78rem;
    color: var(--text-faint);
  }
  .dim {
    opacity: 0.5;
  }
  .sent {
    margin-top: 0.9rem;
    display: flex;
    flex-direction: column;
    gap: 0.3rem;
  }
  .sentrow {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 0.6rem;
    font-size: 0.8rem;
  }
  .viewrow {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.5rem;
  }
  .rowtext {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sentrow .small {
    flex-shrink: 0;
  }
  .error.pre {
    white-space: pre-wrap;
  }
  .small {
    padding: 0.2rem 0.7rem;
    font-size: 0.78rem;
  }
  .actions {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.5rem;
    margin-top: 1rem;
  }
  .end {
    display: flex;
    gap: 0.4rem;
  }
  .hint {
    color: var(--text-faint);
    font-size: 0.74rem;
  }
  .primary {
    padding: 0.4rem 1rem;
    border-color: var(--border-focus);
  }
</style>
