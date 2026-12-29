// Everything Mulpex sends into a PTY goes through `sendBytes`, so typing never
// fails silently (docs/rendering.md "Typing that gets no reaction"):
//
// - nobody received it (the row is gone, the daemon died) → a line on the pane;
// - a remote host has not answered 5 s later → "may not have arrived", and the
//   link is dialled again. The keys are never sent twice;
// - a remote host answered, but its output is ahead of what this window shows
//   and stays ahead → the picture is frozen: subscribe again, then reconnect.
//
// Whether the PROGRAM reacts is judged where the PTY is (`src-tauri/src/typing.rs`)
// and arrives as `SessionInfo.stuck`.

import { get, writable } from "svelte/store";
import { hostReconnect, inputReport, sendInput } from "./ipc";
import type { ProjectHandle } from "./ipc";
import { hostName, hosts, slotOf } from "./hosts";
import { TypingWatch } from "./typingWatch";

const keyOf = (h: ProjectHandle, id: number) => `${h}:${id}`;

/** What went wrong with the last typing into a row, by "handle:id". */
export const typingTrouble = writable<Map<string, string>>(new Map());

function setTrouble(key: string, why: string | null) {
  if ((get(typingTrouble).get(key) ?? null) === why) return;
  typingTrouble.update((m) => {
    const next = new Map(m);
    if (why == null) next.delete(key);
    else next.set(key, why);
    return next;
  });
}

/** How `terminals.ts` takes a mirror's stream from the start again. */
let resubscribe: (h: ProjectHandle, id: number) => void = () => {};
export function setResubscribe(f: typeof resubscribe) {
  resubscribe = f;
}

const watch = new TypingWatch();
let timer: ReturnType<typeof setInterval> | null = null;

function tick() {
  for (const v of watch.tick(Date.now())) {
    const [h, id] = v.key.split(":").map(Number);
    const slot = slotOf(h);
    if (get(hosts).get(slot)?.state !== "connected") {
      // The pane already says its host is offline.
      watch.forget(v.key);
      continue;
    }
    void inputReport(`remote ${v.what}: row ${id} on host ${slot}, ${v.facts}`);
    if (v.what === "stale") {
      resubscribe(h, id);
      continue;
    }
    if (v.what === "unanswered") setTrouble(v.key, `◆ ${hostName(slot)} didn't answer. What you typed may not have arrived. Reconnecting…`);
    watch.forget(v.key);
    void hostReconnect(slot).catch(() => {});
  }
  if (watch.idle() && timer) {
    clearInterval(timer);
    timer = null;
  }
}

let n = 0;

/** Send `data` to row (h, id). True when it went out; if not, its pane says why. */
export async function sendBytes(h: ProjectHandle, id: number, data: Uint8Array): Promise<boolean> {
  const key = keyOf(h, id);
  const mine = ++n;
  if (slotOf(h)) {
    watch.sent(key, mine, Date.now());
    timer ??= setInterval(tick, 500);
  }
  try {
    await sendInput(h, id, data, mine);
    if (!slotOf(h)) setTrouble(key, null);
    return true;
  } catch (e) {
    watch.forget(key);
    setTrouble(key, `Your typing did not arrive: ${e}`);
    return false;
  }
}

/** A mirror's stream (re)starts: answers for this row can arrive now. */
export function mirrorOpened(h: ProjectHandle, id: number) {
  watch.opened(keyOf(h, id));
}

/** The mirror is gone: its row's answers have nowhere to arrive. */
export function mirrorClosed(h: ProjectHandle, id: number) {
  watch.closed(keyOf(h, id));
}

/** The mirror shows its host's output up to `at`. */
export function mirrorAt(h: ProjectHandle, id: number, at: number) {
  watch.shows(keyOf(h, id), at, Date.now());
}

/** The host's answer to batch `n`. */
export function inputAnswered(h: ProjectHandle, id: number, a: { n: number; ok: boolean; at: number | null; err: string | null }) {
  const key = keyOf(h, id);
  watch.answered(key, a.n, a.at, Date.now());
  setTrouble(key, a.ok ? null : `Your typing did not arrive: ${a.err ?? "unknown reason"}`);
}

export function forgetTyping(h: ProjectHandle, id: number) {
  mirrorClosed(h, id);
  setTrouble(keyOf(h, id), null);
}

const queues = new Map<string, Promise<unknown>>();

/** Run `f` after everything queued for this row before it. A row's prompt is
 *  read (which can take a moment for a pane with no xterm) and then typed into;
 *  two callers doing that at once would glue their texts together. */
export function inOrder<T>(h: ProjectHandle, id: number, f: () => Promise<T>): Promise<T> {
  const key = keyOf(h, id);
  const run = (queues.get(key) ?? Promise.resolve()).then(f, f);
  const settled = run.catch(() => {}).then(() => {
    if (queues.get(key) === settled) queues.delete(key);
  });
  queues.set(key, settled);
  return run;
}
