// The side panel: one column right of the terminal with five fixed tabs —
// Board · Docs · Roles · Pins · Explain. It is always shown; ⌘⇧B / ⌘⇧F / ⌘⇧L / ⌘⇧P / ⌘⇧E (or a click)
// pick the tab, and ⌘⇧A shows the Board with a question open (the async
// questions sit in a strip on top of the Board since 2026-11-30). There is no way to hide it (the user's call,
// 2026-11-30: one key per tab replaced ⌘⇧L's show/hide; ⌘⇧L is the Roles tab now).
//
// One column for the whole app, not per instance: every PTY shares one
// geometry (docs/rendering.md), so a column that came and went with the focused
// instance would resize every claude on each switch. `frac` is its share of the
// pane's width once the user dragged it; null = the default, exactly as wide as
// the five tabs on one line (`tabsWidth`). Remembered in localStorage — a
// per-viewer nicety.

import { writable } from "svelte/store";

export type PanelTab = "board" | "docs" | "roles" | "pins" | "explain";

export interface RightPanel {
  /** null = never dragged: the default width. */
  frac: number | null;
  tab: PanelTab;
}

const KEY = "mulpex.rightPanel";
/** The pins panel's own key, before it became a tab; read once to migrate. */
const OLD_KEY = "mulpex.pinsPanel";
export const PANEL_MIN_FRAC = 0.15;
export const PANEL_MAX_FRAC = 0.6;
export const clampFrac = (f: number) => Math.min(PANEL_MAX_FRAC, Math.max(PANEL_MIN_FRAC, f));

/** What the panel needs to show its tabs on one line, in px, without counters.
 *  Measured once by `RightPanel.svelte`: a default that followed the counters
 *  would resize every PTY whenever one appeared. */
export const tabsWidth = writable<number | null>(null);

/** The default until 2026-12-24. It was saved even when nobody dragged, so a
 *  saved one means "default"; a drag never lands on it exactly. */
const OLD_DEFAULT = 0.3;
const savedFrac = (f: number) => (f === OLD_DEFAULT ? null : clampFrac(f));

/** The panel's CSS width. The default leaves a small window's terminal room. */
export const panelWidth = (frac: number | null, tabs: number | null) =>
  frac != null ? `${frac * 100}%` : tabs != null ? `min(${tabs}px, 40%)` : "30%";

const TABS: PanelTab[] = ["board", "docs", "roles", "pins", "explain"];

/** A saved `open: false` (the panel could hide until
 *  2026-11-30) is ignored: the panel is always shown now. */
function parsePanel(saved: string | null, old: string | null): RightPanel {
  const def: RightPanel = { frac: null, tab: "board" };
  try {
    const v = JSON.parse(saved ?? "null");
    if (v && (v.frac === null || typeof v.frac === "number")) {
      // "todo" was the Board's tab before it replaced the To Do list, and
      // "questions" had its own tab until it moved into the Board's.
      const tab = v.tab === "todo" || v.tab === "questions" ? "board" : v.tab;
      return { frac: v.frac === null ? null : savedFrac(v.frac), tab: TABS.includes(tab) ? tab : "board" };
    }
    const o = JSON.parse(old ?? "null");
    if (o && typeof o.frac === "number") return { frac: savedFrac(o.frac), tab: "pins" };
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
/** Back to the default width. */
export const resetPanelWidth = () => rightPanel.update((p) => ({ ...p, frac: null }));
