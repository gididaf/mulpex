// The project's roles (`src-tauri/src/roles.rs`, docs/roles.md): a mirror of the
// backend's list, like `docs.ts`, plus which role the side panel shows and which
// role dialog is open. A role's row in the sidebar comes with the sessions
// (`SessionInfo.role`), not from here.

import { confirm } from "@tauri-apps/plugin-dialog";
import { derived, get, writable } from "svelte/store";
import { roleDelete, roleDiscard, roleHandover, rolesGet, type Role, type RoleDraft, type RoleSettings } from "./ipc";
import { openPanel } from "./rightPanel";
import { activeProjectHandle, flashToast } from "./stores";

export interface ProjectRoles {
  roles: Role[];
  drafts: RoleDraft[];
}
export const roles = writable<Map<number, ProjectRoles>>(new Map());
/** The role or draft the Roles tab shows, by project; none: the list. */
export const shownRole = writable<Map<number, string>>(new Map());

export type RoleDialogState =
  /** "Make this a role…" on row `id`. */
  | { mode: "convert"; handle: number; id: number }
  | { mode: "new"; handle: number }
  | { mode: "settings"; handle: number; slug: string };
export const roleDialog = writable<RoleDialogState | null>(null);

const NONE: ProjectRoles = { roles: [], drafts: [] };
export const activeRoles = derived([roles, activeProjectHandle], ([$r, $h]) => ($h == null ? NONE : ($r.get($h) ?? NONE)));

const without = <V>(m: Map<number, V>, handle: number) => {
  const next = new Map(m);
  next.delete(handle);
  return next;
};

export async function loadRoles(handle: number) {
  let v;
  try {
    v = await rolesGet(handle);
  } catch {
    return; /* a closed project, a host that went away or is older */
  }
  const before = get(roles).get(handle);
  roles.update((m) => (v ? new Map(m).set(handle, v) : without(m, handle)));
  if (!v) return;
  // A draft got ready while you were elsewhere. Not on the first load: that one
  // was ready before this window opened, and the tab's badge says so.
  const done = before && v.drafts.find((d) => d.ready && !before.drafts.find((b) => b.slug === d.slug)?.ready);
  if (done) flashToast(`The role "${done.name}" is ready for you to look at — ⌘⇧L`, 6000);
  const shown = get(shownRole).get(handle);
  if (shown && !v.roles.some((r) => r.slug === shown) && !v.drafts.some((d) => d.slug === shown)) hideRole(handle);
}

export function dropRoles(handle: number) {
  roles.update((m) => without(m, handle));
  shownRole.update((m) => without(m, handle));
}

export const hideRole = (handle: number) => shownRole.update((m) => without(m, handle));

/** Open the Roles tab on one role or draft. */
export function showRole(handle: number, slug: string) {
  shownRole.update((m) => new Map(m).set(handle, slug));
  openPanel("roles");
}

/** What waits for the user in the tab: drafts to answer, roles that changed. */
export const waiting = (p: ProjectRoles) =>
  p.drafts.filter((d) => d.ready).length + p.roles.filter((r) => r.mark.changed).length;

/** Run `p`; a refusal is shown, and gives null. */
export async function said<T>(p: Promise<T>): Promise<T | null> {
  try {
    return await p;
  } catch (err) {
    flashToast(String(err), 6000);
    return null;
  }
}

/** App.svelte's `startRole`: it adds the row and moves the focus. */
let starter: (handle: number, slug: string) => Promise<void> = async () => {};
export const setRoleStarter = (f: typeof starter) => (starter = f);
export const startRole = (handle: number, slug: string) => starter(handle, slug);

export async function handOver(handle: number, slug: string, name: string) {
  const ok = await confirm(
    `Hand "${name}" over to a fresh claude?\n\nThe one on it now writes its notes first. Then a new one starts on the same row and continues.`,
    { title: "Hand Over", kind: "info", okLabel: "Hand over", cancelLabel: "Cancel" },
  ).catch(() => false);
  if (ok) await said(roleHandover(handle, slug, "start"));
}

/** Swap without waiting for the notes. */
export async function swapNow(handle: number, slug: string, name: string) {
  const ok = await confirm(`Swap "${name}" now?\n\nWhat the one on it has not written to the notes yet is lost.`, {
    title: "Swap Now",
    kind: "warning",
    okLabel: "Swap now",
    cancelLabel: "Cancel",
  }).catch(() => false);
  if (ok) await said(roleHandover(handle, slug, "now"));
}

export async function deleteRole(handle: number, slug: string, name: string, held: boolean) {
  const ok = await confirm(
    `Delete the role "${name}"?\n\nIts folder mulpex/roles/${slug} is deleted.` +
      (held ? " Its claude keeps running, as a normal row." : ""),
    { title: "Delete Role", kind: "warning", okLabel: "Delete", cancelLabel: "Cancel" },
  ).catch(() => false);
  if (ok) await said(roleDelete(handle, slug));
}

export async function discardDraft(handle: number, d: RoleDraft) {
  const ok = await confirm(
    `Discard the draft of "${d.name}"?\n\nIts folder mulpex/roles/${d.slug} is deleted.` +
      (d.kind === "convert" ? " The claude and its old setup stay as they were." : ""),
    { title: "Discard Draft", kind: "warning", okLabel: "Discard", cancelLabel: "Cancel" },
  ).catch(() => false);
  if (ok) await said(roleDiscard(handle, d.slug));
}

export const DEFAULT_SETTINGS: RoleSettings = { agent: "claude", model: "", worker_agent: null, auto_compact: null };
