// Which side-panel tab each project shows, and the saved form of it. Pure, so
// `panelTabs.test.mjs` can run it; the stores are in `rightPanel.ts`.

export type PanelTab = "board" | "docs" | "roles" | "pins" | "explain";
export const DEFAULT_TAB: PanelTab = "board";
const TABS: PanelTab[] = ["board", "docs", "roles", "pins", "explain"];

/** `tabKey(...)` → the tab last shown there. The Board is the default, so it is
 *  never stored: only projects left on another tab take room. */
export type ProjectTabs = Record<string, PanelTab>;

/** A project across restarts: its host's slot (0 = this Mulpex) and folder.
 *  Never its handle, which is new on every launch. */
export const tabKey = (slot: number, dir: string) => `${slot}:${dir}`;

export const tabOf = (tabs: ProjectTabs, key: string | null): PanelTab =>
  (key != null && Object.hasOwn(tabs, key) && tabs[key]) || DEFAULT_TAB;

/** `tabs` with `key` on `tab`; the same object when nothing changes. */
export function withTab(tabs: ProjectTabs, key: string, tab: PanelTab): ProjectTabs {
  if (tabOf(tabs, key) === tab) return tabs;
  const { [key]: _, ...rest } = tabs;
  return tab === DEFAULT_TAB ? rest : { ...rest, [key]: tab };
}

/** What was saved, minus anything that is not a tab. */
export function parseTabs(v: unknown): ProjectTabs {
  if (!v || typeof v !== "object") return {};
  return Object.fromEntries(
    Object.entries(v).filter(([, t]) => t !== DEFAULT_TAB && TABS.includes(t as PanelTab)),
  ) as ProjectTabs;
}
