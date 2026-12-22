// The project's Docs & Sheets (`src-tauri/src/docs.rs`): a mirror of the
// backend's list, like `board.ts`, plus which pages are open in the side panel.
//
// An open page is an iframe, and an iframe reloads (losing an unsaved edit) when
// it is taken out of the document or even moved in it. So opened pages stay
// mounted across tabs, projects and Back, in the order they were opened, up to
// MAX_OPEN; only the least recently shown one is dropped.

import { get, writable } from "svelte/store";
import { docsAdd, docsCreate, docsDelete, docsGet, docsRefresh, docsRemove, type DocPage } from "./ipc";
import { flashToast } from "./stores";

export const docs = writable<Map<number, DocPage[]>>(new Map());

export interface OpenPage {
  handle: number;
  url: string;
  /** Raised each time it is shown: the lowest goes first. */
  seen: number;
  /** Raised by Reload, which is a fresh iframe. */
  load: number;
}
export const openPages = writable<OpenPage[]>([]);
/** The page each project shows; none: its list. */
export const shownPage = writable<Map<number, string>>(new Map());

const MAX_OPEN = 4;
let seen = 0;

const without = <V>(m: Map<number, V>, handle: number) => {
  const next = new Map(m);
  next.delete(handle);
  return next;
};

export async function loadDocs(handle: number) {
  try {
    const v = await docsGet(handle);
    docs.update((m) => (v ? new Map(m).set(handle, v.pages) : without(m, handle)));
  } catch {
    /* a closed project, or a host that went away */
  }
}

export function dropDocs(handle: number) {
  docs.update((m) => without(m, handle));
  shownPage.update((m) => without(m, handle));
  openPages.update((l) => l.filter((p) => p.handle !== handle));
}

export function openPage(handle: number, url: string) {
  seen += 1;
  openPages.update((l) => {
    if (l.some((p) => p.handle === handle && p.url === url))
      return l.map((p) => (p.handle === handle && p.url === url ? { ...p, seen } : p));
    const next = [...l, { handle, url, seen, load: 0 }];
    if (next.length <= MAX_OPEN) return next;
    const oldest = Math.min(...next.map((p) => p.seen));
    return next.filter((p) => p.seen !== oldest);
  });
  shownPage.update((m) => new Map(m).set(handle, url));
}

export const closePage = (handle: number) => shownPage.update((m) => without(m, handle));

export const reloadPage = (handle: number, url: string) =>
  openPages.update((l) => l.map((p) => (p.handle === handle && p.url === url ? { ...p, load: p.load + 1 } : p)));

async function said<T>(p: Promise<T>): Promise<T | null> {
  try {
    return await p;
  } catch (err) {
    flashToast(String(err));
    return null;
  }
}

/** Make a page and open it. False: it failed, and the user was told. */
export async function createPage(handle: number, kind: DocPage["kind"], name: string): Promise<boolean> {
  const p = await said(docsCreate(handle, kind, name));
  if (!p) return false;
  await loadDocs(handle);
  openPage(handle, p.url);
  return true;
}

export async function addPage(handle: number, url: string): Promise<boolean> {
  const p = await said(docsAdd(handle, url));
  if (!p) return false;
  await loadDocs(handle);
  return true;
}

export async function setRemoved(handle: number, url: string, removed: boolean) {
  await said(docsRemove(handle, url, removed));
  if (removed) {
    if (get(shownPage).get(handle) === url) closePage(handle);
    openPages.update((l) => l.filter((p) => p.handle !== handle || p.url !== url));
  }
  await loadDocs(handle);
}

/** Delete a removed page for good, for everyone who has its link. */
export async function deletePage(handle: number, url: string) {
  await said(docsDelete(handle, url));
  await loadDocs(handle);
}

/** Names may have changed on the page itself; the backend limits how often it
 *  really asks, and `docs-changed` brings any news. */
export const refreshDocs = (handle: number) => void docsRefresh(handle).catch(() => {});

export const pageCount = (pages: DocPage[] | undefined) => pages?.filter((p) => !p.removed).length ?? 0;
