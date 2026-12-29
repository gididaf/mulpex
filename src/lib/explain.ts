// ⌘⇧E Explain: per-instance side-panel chat about a claude's conversation, like
// `/btw` but in simple Hebrew. The answers are written by a hidden Sonnet fork
// of the instance's conversation (`src-tauri/src/explain.rs`) and stream in as
// `explain-progress` events.
//
// Memory only: gone on quit, instance close, or project close. One thread per
// instance. The first question forks the conversation; follow-ups resume that
// fork (the conversation is then read back from the prompt cache). Clear
// discards the thread and deletes the fork.

import { get, writable } from "svelte/store";
import { explainClose, explainFollowup, explainPromptLine, explainStart, type ExplainProgressEvent } from "./ipc";
import { cleanQuote, composeQuestion, type ExplainQuote } from "./explainQuote";

export interface ExplainTurn {
  /** As typed; empty when only quotes were sent. */
  question: string;
  quotes: ExplainQuote[];
  /** The answer so far (markdown). */
  text: string;
  state: "streaming" | "done" | "error";
  /** On `error`: why. */
  error: string | null;
  /** The "Send to claude" card's prompt as the user edited it; null = as drafted. */
  edited?: string | null;
  /** The card's outcome: sent, or why it was refused (the card stays usable). */
  sent?: { ok: boolean; why: string | null } | null;
}

export interface Explain {
  /** The request in flight (or the last one), so a late event from a replaced
   *  one is ignored. */
  reqId: string;
  turns: ExplainTurn[];
}

/** Keyed `"<projectHandle>:<instanceId>"`, like `pins`. */
export const explains = writable<Map<string, Explain>>(new Map());

export const explainKey = (handle: number, id: number) => `${handle}:${id}`;

/** Set by ⌘⇧E; the Explain tab focuses its question box and clears it —
 *  also when the tab only mounts because of that same press. */
export const explainFocus = writable(false);
export const focusExplain = () => explainFocus.set(true);

/** Quotes waiting to go with each instance's next question, keyed like
 *  `explains`. Clear keeps them, as it keeps the unsent draft. */
export const explainQuotes = writable<Map<string, ExplainQuote[]>>(new Map());

function setQuotes(key: string, list: ExplainQuote[]) {
  explainQuotes.update((m) => {
    const next = new Map(m);
    if (list.length) next.set(key, list);
    else next.delete(key);
    return next;
  });
}

/** ⌘⇧E on a selection: quote it in the instance's next question. */
export function addQuote(handle: number, id: number, raw: string, from: ExplainQuote["from"]) {
  const text = cleanQuote(raw);
  if (!text) return;
  const key = explainKey(handle, id);
  setQuotes(key, [...(get(explainQuotes).get(key) ?? []), { uid: crypto.randomUUID(), text, from }]);
}

export function removeQuote(key: string, uid: string) {
  setQuotes(key, (get(explainQuotes).get(key) ?? []).filter((q) => q.uid !== uid));
}

/** Take (and clear) the text selected in the Explain chat, a card's prompt
 *  included; null when nothing there is selected. */
export function takeChatSelection(): string | null {
  const chat = document.querySelector("[data-explain-chat]");
  if (!chat) return null;
  const el = document.activeElement;
  if (el instanceof HTMLTextAreaElement && chat.contains(el)) {
    const text = el.value.slice(el.selectionStart, el.selectionEnd);
    if (!text.trim()) return null;
    el.setSelectionRange(el.selectionEnd, el.selectionEnd);
    return text;
  }
  const sel = getSelection();
  if (!sel || sel.isCollapsed || !chat.contains(sel.anchorNode) || !chat.contains(sel.focusNode)) return null;
  const text = sel.toString();
  if (!text.trim()) return null;
  sel.removeAllRanges();
  return text;
}

function set(key: string, e: Explain | null) {
  explains.update((m) => {
    const next = new Map(m);
    if (e) next.set(key, e);
    else next.delete(key);
    return next;
  });
}

/** Change the last turn of `key`'s thread, if `reqId` is still its request. */
function editLast(key: string, reqId: string, f: (t: ExplainTurn) => ExplainTurn) {
  const cur = get(explains).get(key);
  if (!cur || cur.reqId !== reqId || !cur.turns.length) return;
  const turns = cur.turns.slice();
  turns[turns.length - 1] = f(turns[turns.length - 1]);
  set(key, { ...cur, turns });
}

const newTurn = (question: string, quotes: ExplainQuote[]): ExplainTurn => ({ question, quotes, text: "", state: "streaming", error: null });

/** Ask `question` in claude#id's chat, with the quotes waiting there. The thread's first answered question
 *  made the fork; until one has, this forks the conversation again (keeping
 *  the failed turns on screen). Ignored while an answer is streaming, or with
 *  neither a question nor a quote. */
export async function askExplain(handle: number, id: number, question: string) {
  const key = explainKey(handle, id);
  const cur = get(explains).get(key);
  const q = question.trim();
  const quotes = get(explainQuotes).get(key) ?? [];
  if ((!q && !quotes.length) || (cur && isStreaming(cur))) return;
  const reqId = crypto.randomUUID();
  const forked = cur?.turns.some((t) => t.state === "done") ?? false;
  set(key, { reqId, turns: [...(cur?.turns ?? []), newTurn(q, quotes)] });
  setQuotes(key, []);
  const full = composeQuestion(quotes, q);
  try {
    if (forked) await explainFollowup(handle, id, reqId, full);
    else await explainStart(handle, id, reqId, full);
  } catch (err) {
    editLast(key, reqId, (t) => ({ ...t, state: "error", error: String(err) }));
  }
}

export const isStreaming = (e: Explain) => e.turns[e.turns.length - 1]?.state === "streaming";

export function applyExplainProgress(ev: ExplainProgressEvent) {
  const key = explainKey(ev.handle, ev.id);
  if (ev.kind === "delta") editLast(key, ev.reqId, (t) => ({ ...t, text: t.text + ev.text }));
  else if (ev.kind === "done") editLast(key, ev.reqId, (t) => ({ ...t, state: "done" }));
  else editLast(key, ev.reqId, (t) => ({ ...t, state: "error", error: ev.text || "unknown error" }));
}

/** Clear: discard the thread, stop its answer and delete its fork. */
export function closeExplain(handle: number, id: number) {
  if (!get(explains).has(explainKey(handle, id))) return;
  explainClose(handle, id).catch(() => {});
  set(explainKey(handle, id), null);
}

/** Forget threads for a gone instance, or a whole closed project, stopping any
 *  fork still running for them. */
export function dropExplains(handle: number, id?: number) {
  for (const k of get(explains).keys()) {
    const [h, i] = k.split(":").map(Number);
    if (h === handle && (id == null || i === id)) closeExplain(h, i);
  }
  for (const k of get(explainQuotes).keys()) {
    const [h, i] = k.split(":").map(Number);
    if (h === handle && (id == null || i === id)) setQuotes(k, []);
  }
}

export { splitAnswer, type SplitAnswer } from "./explainSplit";

/** Change turn `index` of `key`'s thread (any request). */
export function editTurn(key: string, index: number, f: (t: ExplainTurn) => ExplainTurn) {
  const cur = get(explains).get(key);
  if (!cur || !cur.turns[index]) return;
  const turns = cur.turns.slice();
  turns[index] = f(turns[index]);
  set(key, { ...cur, turns });
}

/** Types a prompt into instance#id's input box and submits it. Both answer why
 *  it can't right now (an open question, unsent text, no prompt on screen), or
 *  null; `type` checks again itself. Registered by `App.svelte`, which owns the prompt checks
 *  Remote Control uses too. */
export interface PromptTyper {
  check(handle: number, id: number): Promise<string | null>;
  type(handle: number, id: number, line: string): Promise<string | null>;
}
let typer: PromptTyper | null = null;
export const setPromptTyper = (f: PromptTyper) => (typer = f);

/** The card's Send: `text` into claude#id as a prompt (through a file when it
 *  is long), recorded on turn `index`. A busy claude queues it itself. Checked
 *  before the file is written and again right before typing. */
export async function sendToClaude(handle: number, id: number, index: number, text: string) {
  const key = explainKey(handle, id);
  const t = text.trim();
  if (!t) return;
  let why: string | null = typer ? await typer.check(handle, id) : "Not ready yet";
  if (why == null) {
    try {
      const line = await explainPromptLine(handle, t);
      why = await typer!.type(handle, id, line);
    } catch (err) {
      why = String(err);
    }
  }
  editTurn(key, index, (x) => ({ ...x, sent: { ok: why == null, why } }));
}
