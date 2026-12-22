// The side panel: one column right of the terminal with four fixed tabs —
// Board · Docs · Pins · Explain. It is always shown; ⌘⇧B / ⌘⇧F / ⌘⇧P / ⌘⇧E (or a click)
// pick the tab, and ⌘⇧A shows the Board with a question open (the async
// questions sit in a strip on top of the Board since 2026-11-30). There is no way to hide it (the user's call,
// 2026-11-30: one key per tab replaced ⌘⇧L's show/hide).
//
// One column for the whole app, not per instance: every PTY shares one
// geometry (docs/rendering.md), so a column that came and went with the focused
// instance would resize every claude on each switch. `frac` is its share of the
// pane's width. Remembered in localStorage — a per-viewer nicety.

import { writable } from "svelte/store";

export type PanelTab = "board" | "docs" | "pins" | "explain";

export interface RightPanel {
  frac: number;
  tab: PanelTab;
}

const KEY = "mulpex.rightPanel";
/** The pins panel's own key, before it became a tab; read once to migrate. */
const OLD_KEY = "mulpex.pinsPanel";
export const PANEL_MIN_FRAC = 0.15;
export const PANEL_MAX_FRAC = 0.6;
export const clampFrac = (f: number) => Math.min(PANEL_MAX_FRAC, Math.max(PANEL_MIN_FRAC, f));

const TABS: PanelTab[] = ["board", "docs", "pins", "explain"];

/** A saved `open: false` (the panel could hide until
 *  2026-11-30) is ignored: the panel is always shown now. */
function parsePanel(saved: string | null, old: string | null): RightPanel {
  const def: RightPanel = { frac: 0.3, tab: "board" };
  try {
    const v = JSON.parse(saved ?? "null");
    if (v && typeof v.frac === "number") {
      // "todo" was the Board's tab before it replaced the To Do list, and
      // "questions" had its own tab until it moved into the Board's.
      const tab = v.tab === "todo" || v.tab === "questions" ? "board" : v.tab;
      return { frac: clampFrac(v.frac), tab: TABS.includes(tab) ? tab : "board" };
    }
    const o = JSON.parse(old ?? "null");
    if (o && typeof o.frac === "number") return { frac: clampFrac(o.frac), tab: "pins" };
  } catch {
    /* unreadable: defaults */
  }
  return def;
}

function load(): RightPanel {
  try {
    return parsePanel(localStorage.getItem(KEY), localStorage.getItem(OLD_KEY));
  } catch {
    return parsePanel(null, null);
  }
}

export const rightPanel = writable<RightPanel>(load());
rightPanel.subscribe((v) => {
  try {
    localStorage.setItem(KEY, JSON.stringify(v));
  } catch {
    /* not remembered, still works */
  }
});

/** Show `tab`. Already showing it: nothing changes. */
export const openPanel = (tab: PanelTab) => rightPanel.update((p) => (p.tab === tab ? p : { ...p, tab }));
export const setTab = openPanel;
export const setPanelFrac = (frac: number) =>
  rightPanel.update((p) => ({ ...p, frac: clampFrac(frac) }));
