// The computers this phone is paired with — a Mac, a Linux VM, … — each its
// own room on the relay, its own keys, its own `Link` (`link.ts`).
//
// Kept in localStorage as `mulpex.hosts`. The pairing link puts everything in
// the URL fragment — `#p=<host id>.<host public key>.<one-time secret>` — which
// the browser never sends to the relay. We read it once, strip it from the
// address bar, and keep what lasts (host id, the host's public key, this
// phone's key for it). The one-time secret is used once and never stored.
//
// Before multi-host the phone kept ONE pairing (`mulpex.pairing`). That key is
// dropped on load: the user chose to re-pair rather than migrate.

import { p256 } from "@noble/curves/nist.js";
import { b64, newKey, unb64 } from "./crypto";

export type Pairing = {
  /** The host's relay room — what tells hosts apart. */
  host: string;
  hostPub: string;
  dev: string;
  devSecret: string;
  /** Set once the host accepted this phone. */
  paired: boolean;
  /** The computer's name, as its last view gave it. */
  name?: string;
  /** What the user renamed it to on this phone. */
  label?: string;
};

const STORE = "mulpex.hosts";
const OLD = "mulpex.pairing";
const ACTIVE = "mulpex.activeHost";
const VAPID = "mulpex.vapid";

function get(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function put(key: string, value: string | null) {
  try {
    if (value == null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    // Private mode: it lasts only as long as this page.
  }
}

export function loadHosts(): Pairing[] {
  put(OLD, null);
  try {
    const list = JSON.parse(get(STORE) ?? "[]");
    return Array.isArray(list) ? list.filter((p) => p && typeof p.host === "string") : [];
  } catch {
    return [];
  }
}

export function saveHosts(list: Pairing[]) {
  put(STORE, JSON.stringify(list));
}

export function loadActive(): string | null {
  return get(ACTIVE);
}

export function saveActive(host: string | null) {
  put(ACTIVE, host);
}

/** A fresh QR scan: add that host to `list` (or refresh its keys, keeping
 *  this phone's own key for it). Returns its id and the one-time secret. */
export function readFragment(list: Pairing[]): { host: string; secret: Uint8Array } | null {
  if (!location.hash.startsWith("#p=")) return null;
  const hash = location.hash;
  history.replaceState(null, "", location.pathname + location.search);
  return addFromFragment(hash, list);
}

// The QR code's one-time secret, kept until the host accepts us. In memory
// alone it was lost to any reload in between — and a new `sw.js` reloads the
// page once when it takes over, which is exactly the first open after a
// deploy (2026-12-03: scanning showed nothing but "Open Remote Control…").
// sessionStorage survives a reload of this tab and nothing longer.
const SECRETS = "mulpex.pairSecrets";

function secrets(): Record<string, string> {
  try {
    return JSON.parse(sessionStorage.getItem(SECRETS) ?? "{}") ?? {};
  } catch {
    return {};
  }
}

function keepSecret(host: string, secret: string | null) {
  const all = secrets();
  if (secret) all[host] = secret;
  else delete all[host];
  try {
    sessionStorage.setItem(SECRETS, JSON.stringify(all));
  } catch {}
}

/** The one-time secret of a pairing still in flight, if this tab has it. */
export function pendingSecret(host: string): Uint8Array | null {
  const s = secrets()[host];
  return s ? unb64(s) : null;
}

/** Pairing finished (or was refused): the secret is spent. */
export function forgetSecret(host: string) {
  keepSecret(host, null);
}

/** A pairing link pasted into the app (an installed app on iOS never sees a
 *  QR code's link: the camera opens it in Safari). Throws why it isn't one. */
export function readPastedLink(text: string, list: Pairing[]): { host: string; secret: Uint8Array } {
  let url: URL;
  try {
    url = new URL(text);
  } catch {
    throw new Error("That isn't a pairing link.");
  }
  if (!url.hash.startsWith("#p=")) throw new Error("That isn't a pairing link.");
  if (url.host !== location.host) {
    throw new Error(`That computer uses another relay (${url.host}); this app talks to ${location.host}.`);
  }
  const r = addFromFragment(url.hash, list);
  if (!r) throw new Error("That pairing link is incomplete.");
  return r;
}

function addFromFragment(hash: string, list: Pairing[]): { host: string; secret: Uint8Array } | null {
  const m = hash.match(/^#p=([A-Za-z0-9-]+)\.([A-Za-z0-9_-]+)\.([A-Za-z0-9_-]+)$/);
  if (!m) return null;
  const [, host, hostPub, secret] = m;
  const i = list.findIndex((p) => p.host === host);
  const prev = i >= 0 ? list[i] : null;
  const next: Pairing = {
    host,
    hostPub,
    dev: prev?.dev ?? b64(newKey().slice(0, 12)),
    devSecret: prev?.devSecret ?? b64(newKey()),
    paired: false,
    name: prev?.name,
    label: prev?.label,
  };
  if (i >= 0) list[i] = next;
  else list.push(next);
  saveHosts(list);
  keepSecret(host, secret);
  return { host, secret: unb64(secret) };
}

/** What a host is called here: the user's name for it, else its own. */
export function hostTitle(p: Pairing | undefined | null): string {
  return p?.label || p?.name || "the computer";
}

// ---- Notifications ---------------------------------------------------------
// A browser push subscription takes exactly ONE VAPID key, and every host
// used to have its own. So the phone makes the key and gives it, sealed, to
// every host it pairs; each signs this phone's pushes with it
// (`src-tauri/src/remote/push.rs::vapid_key_from`).

export type Vapid = { secret: string; public: string };

export function vapidKey(): Vapid {
  const stored = get(VAPID);
  if (stored) {
    try {
      const v = JSON.parse(stored);
      if (typeof v.secret === "string" && typeof v.public === "string") return v;
    } catch {}
  }
  const sk = p256.utils.randomSecretKey();
  const v = { secret: b64(sk), public: b64(p256.getPublicKey(sk, false)) };
  put(VAPID, JSON.stringify(v));
  return v;
}

/** The VAPID key, only if one was ever made. */
export function storedVapid(): Vapid | null {
  const stored = get(VAPID);
  if (!stored) return null;
  try {
    return JSON.parse(stored);
  } catch {
    return null;
  }
}
