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
//
// The WIDTH is one for the whole app; the TAB is each project's own (the user's
// call, 2026-12-29): switching projects shows the tab last picked there, the
// Board if none was. Switching tabs never resizes anything.

import { derived, get, writable } from "svelte/store";
import { slotOf } from "./hosts";
import { parseTabs, tabKey, tabOf, withTab, type PanelTab, type ProjectTabs } from "./panelTabs";
import { activeProject, type ProjectState } from "./stores";

export type { PanelTab } from "./panelTabs";

export interface RightPanel {
  /** null = never dragged: the default width. */
  frac: number | null;
  /** The tab each project was left on (`panelTabs.ts`). */
  tabs: ProjectTabs;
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

/** Saved values from before are read for their width only: `open: false` (the
 *  panel could hide until 2026-11-30) and the one `tab` for every project (until
 *  2026-12-29). */
function parsePanel(saved: string | null, old: string | null): RightPanel {
  try {
    const v = JSON.parse(saved ?? "null");
    if (v && (v.frac === null || typeof v.frac === "number"))
      return { frac: v.frac === null ? null : savedFrac(v.frac), tabs: parseTabs(v.tabs) };
    const o = JSON.parse(old ?? "null");
    if (o && typeof o.frac === "number") return { frac: savedFrac(o.frac), tabs: {} };
  } catch {
    /* unreadable: defaults */
  }
  return { frac: null, tabs: {} };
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

const keyOf = (p: ProjectState | null) => (p ? tabKey(slotOf(p.handle), p.dir) : null);

/** The tab the active project shows; the Board while none is open. */
export const panelTab = derived([rightPanel, activeProject], ([$r, $p]): PanelTab => tabOf($r.tabs, keyOf($p)));

/** Show `tab` in the active project. Already showing it, or no project open:
 *  nothing changes. */
export function openPanel(tab: PanelTab) {
  const key = keyOf(get(activeProject));
  if (key == null) return;
  rightPanel.update((r) => {
    const tabs = withTab(r.tabs, key, tab);
    return tabs === r.tabs ? r : { ...r, tabs };
  });
}
export const setTab = openPanel;
export const setPanelFrac = (frac: number) =>
  rightPanel.update((p) => ({ ...p, frac: clampFrac(frac) }));
/** Back to the default width. */
export const resetPanelWidth = () => rightPanel.update((p) => ({ ...p, frac: null }));
