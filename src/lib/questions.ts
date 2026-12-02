// Async questions: an AskUserQuestion a claude flagged `metadata.source:
// "async"` lands here as a card instead of blocking it (`mulpex_core::questions`,
// docs/hub.md). This store mirrors the backend per project; `questions-changed`
// (a new card, an edit, a cancel, an answer) re-reads it.

import { get, writable } from "svelte/store";
import { questionAnswer, questionDismiss, questionsGet, type QAnswer, type QCard, type QItem } from "./ipc";
import { activeProjectHandle, flashToast, patchProject, projects } from "./stores";
import { openPanel } from "./rightPanel";

/** Open cards per project handle, oldest first. */
export const questions = writable<Map<number, QCard[]>>(new Map());

/** The one question expanded in the Board tab's strip, as `"<instance>:<qid>"`
 *  (`QuestionsStrip.svelte`). One at a time; null = all collapsed. */
export const expandedQuestion = writable<string | null>(null);
export const qKey = (c: QCard) => `${c.instance}:${c.qid}`;

/** The project's open cards, the focused claude's first, then by instance,
 *  oldest first within one. The strip's order, and what ⌘⇧A picks from. */
export function ordered(list: QCard[], focused: number | null): QCard[] {
  return [...list].sort((a, b) => {
    const fa = a.instance === focused ? 0 : 1;
    const fb = b.instance === focused ? 0 : 1;
    return fa - fb || a.instance - b.instance || a.ts - b.ts;
  });
}

/** Show the Board tab with a question expanded in its strip: `c`, or (⌘⇧A)
 *  the first one in strip order. Nothing open: just the Board tab. */
export function showQuestion(handle: number, c?: QCard) {
  openPanel("board");
  const focused = get(projects).get(handle)?.activeSessionId ?? null;
  const pick = c ?? ordered(get(questions).get(handle) ?? [], focused)[0];
  if (pick) expandedQuestion.set(qKey(pick));
}

/** Cards already seen, so only a NEW one auto-opens the panel. */
const seen = new Set<string>();
const key = (h: number, c: QCard) => `${h}:${c.instance}:${c.qid}`;

function counts(list: QCard[]): Map<number, number> {
  const m = new Map<number, number>();
  for (const c of list) m.set(c.instance, (m.get(c.instance) ?? 0) + 1);
  return m;
}

export async function loadQuestions(handle: number, first = false) {
  let list: QCard[];
  try {
    list = await questionsGet(handle);
  } catch {
    return;
  }
  const fresh = list.filter((c) => !seen.has(key(handle, c)));
  for (const c of list) seen.add(key(handle, c));
  questions.update((m) => new Map(m).set(handle, list));
  patchProject(handle, { qopen: counts(list) });
  // A new question from the claude you are looking at opens it in the Board
  // tab's strip.
  if (!first && fresh.length && get(activeProjectHandle) === handle) {
    const focused = get(projects).get(handle)?.activeSessionId;
    const mine = fresh.find((c) => c.instance === focused);
    if (mine) showQuestion(handle, mine);
  }
}

export function dropQuestions(handle: number) {
  questions.update((m) => {
    const n = new Map(m);
    n.delete(handle);
    return n;
  });
}

export async function answerCard(handle: number, c: QCard, answers: QAnswer[]): Promise<boolean> {
  try {
    await questionAnswer(handle, c.instance, c.qid, c.rev, answers);
  } catch (e) {
    flashToast(String(e));
    void loadQuestions(handle);
    return false;
  }
  void loadQuestions(handle);
  return true;
}

export async function dismissCard(handle: number, c: QCard) {
  try {
    await questionDismiss(handle, c.instance, c.qid);
  } catch (e) {
    flashToast(String(e));
  }
  void loadQuestions(handle);
}

/** Open cards in one project — the tab badge. */
export const countIn = (m: Map<number, QCard[]>, h: number) => m.get(h)?.length ?? 0;

/** What the user has picked so far on one question. */
export interface QDraft {
  picks: string[];
  otherOn: boolean;
  other: string;
  notes: string;
  /** The option whose preview is shown (hover/focus). */
  shown: string | null;
}

/** Unsent answers, by a caller's key (`draftKey`, or a Board card's
 *  `board:<handle>:<n>`), so a half-answered card survives switching tabs or
 *  projects. Not persisted: the card dies with its claude. */
const drafts = new Map<string, { rev: number; qs: QDraft[] }>();

const blank = (): QDraft => ({ picks: [], otherOn: false, other: "", notes: "", shown: null });

/** The draft key of an async question card. */
export const draftKey = (h: number, c: QCard) => key(h, c);

/** The draft under `k` for `questions` at version `rev`, rebuilt when claude
 *  edited them: the new questions replace the old, and picks whose label still
 *  exists are kept. */
export function draftFor(k: string, rev: number, questions: QItem[]): QDraft[] {
  const d = drafts.get(k);
  if (d && d.rev === rev) return d.qs;
  const qs = questions.map((q, i) => {
    const old = d?.qs[i];
    if (!old) return blank();
    const labels = new Set(q.options.map((o) => o.label));
    const picks = old.picks.filter((p) => labels.has(p));
    return { ...old, picks: q.multiSelect ? picks : picks.slice(0, 1), shown: null };
  });
  drafts.set(k, { rev, qs });
  return qs;
}

export function saveDraft(k: string, rev: number, qs: QDraft[]) {
  drafts.set(k, { rev, qs });
}

export function forgetDraft(k: string) {
  drafts.delete(k);
}
