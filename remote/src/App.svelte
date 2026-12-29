<script lang="ts">
  import { Link, type LinkState } from "./link";
  import Chat, { type Item } from "./Chat.svelte";
  import type { DialogView } from "./Dialog.svelte";
  import Term from "./Term.svelte";
  import DocsView, { type DocPage } from "./Docs.svelte";
  import BoardView, { type Board, toB64 } from "./Board.svelte";
  import { unb64 } from "./crypto";
  import { dragSort, moveTo } from "./order";
  import { swipePages } from "./swipe";
  import { untrack } from "svelte";
  import {
    hostTitle,
    loadActive,
    loadHosts,
    readFragment,
    readPastedLink,
    pendingSecret,
    forgetSecret,
    saveActive,
    saveHosts,
    storedVapid,
    vapidKey,
    type Pairing,
  } from "./hosts";
  import { unb64 as unb64url } from "./crypto";
  import HostChips, { type Chip } from "./HostChips.svelte";
  import AskList, { type Ask, type AskRow } from "./AskList.svelte";

  // Mulpex Remote Control — the phone side: the project tabs and the sidebar,
  // live, and a chat view per claude. The Mac pushes a `state` view (see
  // `src-tauri/src/remote/mod.rs::workspace_view`) whenever it changes, and
  // `chat` items for the claude that is open here.

  type Row = {
    id: number;
    /** "claude" for every agent row — an older phone opens anything else as
     *  a terminal — with `agent` saying which (absent from an older Mac). */
    kind: "claude" | "shell";
    agent?: "claude" | "codex" | "local" | null;
    name: string | null;
    task: string | null;
    status: "working" | "waiting" | "needs" | null;
    ctx_pct: number | null;
    /** The Mac's ⌘⇧K compact request for this claude, if one is pending. */
    compact: "requested" | "compacting" | "resume" | null;
    muted: boolean;
    parent: number | null;
    exited: boolean;
    failed: string | null;
    /** It does not react to typing. Absent from an older host. */
    stuck?: "frozen" | "ignoring" | "not-reading" | null;
    /** The open question or plan, while the claude waits on it. */
    dialog: DialogView | null;
    /** The Board: its active cards outside the last column. */
    board_open?: number;
    /** Its cards a claude changed since the user last opened them. */
    board_unread?: number;
    /** Its cards marked urgent: the badge turns red. */
    board_urgent?: number;
    /** Open async questions (AskUserQuestion with `metadata.source: "async"`),
     *  oldest first. Absent from an older host. */
    questions?: Ask[];
    /** A saved job of the project. `held: false`: nobody is on it, so there is
     *  no chat to open, only Start. Absent from an older host. */
    role?: { slug: string; desc: string; held: boolean; mail: number; missing: boolean; known_here: boolean } | null;
  };
  /** `board_rev` changes whenever the project's Board does, `docs_rev` its
   *  Docs & Sheets list (absent from an older host: no Docs button). */
  type Project = { handle: number; name: string; sessions: Row[]; board_rev?: number; docs_rev?: number };
  /** `files`: the Mac takes `file-put` (older ones don't, and would never answer). */
  /** `push_vapid`: the host signs this phone's pushes with the phone's own key
   *  (needed with several hosts). `questions`: rows carry async questions. */
  type View = {
    t: "state";
    active: number | null;
    projects: Project[];
    files?: boolean;
    host?: string;
    push_vapid?: boolean;
    questions?: boolean;
  };

  /** The claude whose conversation is open, if any. */
  let chat = $state<{ handle: number; id: number; items: Item[]; gone: boolean; loading: boolean } | null>(
    null,
  );

  /** The Board screen, if open: one project's board, opened from one claude (or none). */
  let boardScreen = $state<{ handle: number; focus: number | null; board: Board | null; loading: boolean } | null>(
    null,
  );

  /** A card is open inside the Board screen (Back closes it first). */
  let boardCardOpen = $state(false);

  /** The Docs & Sheets list, if open. Only ever opened from the main list. */
  let docsScreen = $state<{ handle: number; pages: DocPage[] | null; loading: boolean } | null>(null);

  /** The terminal that is open, if any. */
  let term = $state<{ handle: number; id: number; gone: boolean } | null>(null);
  let termView: Term | undefined = $state();
  /** Frames that arrived before the terminal view mounted. */
  let termQueue: any[] = [];

  function feedTerm(msg: any) {
    if (!termView) {
      termQueue.push(msg);
      return;
    }
    if (msg.gone) {
      if (term) term.gone = true;
      return;
    }
    const data = unb64(msg.data ?? "");
    if (msg.reset) termView.reset(msg.cols, msg.rows, data);
    else termView.write(msg.cols, msg.rows, data);
  }

  $effect(() => {
    if (termView && termQueue.length) {
      const q = termQueue;
      termQueue = [];
      q.forEach(feedTerm);
    }
  });

  // ---- Hosts ---------------------------------------------------------------
  // Every computer this phone is paired with (`hosts.ts`), each with its own
  // `Link`, all connected at once so the chips can show who needs you. The
  // screens (list, chat, terminal, Board) show the ACTIVE host; a chat or
  // terminal always belongs to it, since hosts switch only from the list.

  type HostInfo = { state: LinkState; view: View | null };

  let pairings = $state<Pairing[]>(loadHosts());
  // svelte-ignore state_referenced_locally
  const fresh = readFragment(pairings);
  /** Not reactive: a Link holds a socket. */
  const links = new Map<string, Link>();
  let info = $state<Record<string, HostInfo>>({});
  let activeHost = $state<string | null>(null);
  /** Why a host just refused (and was forgotten), shown once on the list. */
  let notice = $state<string | null>(null);

  const savePairings = () => saveHosts($state.snapshot(pairings) as Pairing[]);

  const cur = $derived(activeHost ? pairings.find((p) => p.host === activeHost) : undefined);
  const view = $derived<View | null>(activeHost ? (info[activeHost]?.view ?? null) : null);
  const link = $derived<LinkState>(
    pairings.length === 0 ? "unpaired" : activeHost ? (info[activeHost]?.state ?? "connecting") : "connecting",
  );
  /** What to call the computer: the user's name for it, else its own name,
   *  once it said it. A Linux VM is not a Mac, and "Mac is offline" sent
   *  people looking at the wrong box. */
  const host = $derived(hostTitle(cur));
  /** At the start of a sentence. A real name is left as it is. */
  const Host = $derived(cur?.label || cur?.name || "The computer");

  /** Requests to the active host. */
  const conn = {
    send(msg: unknown) {
      if (activeHost) links.get(activeHost)?.send(msg);
    },
  };

  function startLink(p: Pairing, oneTime: Uint8Array | null) {
    info[p.host] = { state: "connecting", view: null };
    // The callbacks get the link itself: they first fire from inside the
    // constructor, before `links` has it.
    const l = new Link(p, oneTime, onLinkState, (msg) => onHostMessage(p.host, msg), savePairings);
    links.set(p.host, l);
  }

  function onLinkState(l: Link) {
    const h = info[l.host];
    if (!h) return;
    h.state = l.state;
    if (l.state === "online" || l.state === "unpaired") forgetSecret(l.host);
    if (l.state === "unpaired") {
      forgetHost(l.host, l.refusal);
      return;
    }
    if (l.state !== "online") {
      pushSynced.delete(l.host);
      return;
    }
    // The host skips a notification for the claude open here only while
    // the app is actually in front; a minimized app can stay connected.
    l.send({ t: "visible", on: document.visibilityState === "visible" });
    if (l.host !== activeHost) return;
    // A new connection is a new session on the host: ask for the chat again.
    if (chat) {
      chat.loading = true;
      l.send({ t: "open", handle: chat.handle, id: chat.id });
    }
    if (term) l.send({ t: "term-open", handle: term.handle, id: term.id });
    if (boardScreen) l.send({ t: "board-get", handle: boardScreen.handle });
    if (docsScreen) l.send({ t: "docs-get", handle: docsScreen.handle });
  }

  function onHostMessage(hostId: string, msg: any) {
    const h = info[hostId];
    if (!h) return;
    if (msg.t === "state") {
      h.view = msg as View;
      const p = pairings.find((x) => x.host === hostId);
      if (p && typeof msg.host === "string" && msg.host && p.name !== msg.host) {
        p.name = msg.host;
        savePairings();
      }
      syncPush(hostId);
      if (hostId === activeHost) openPending();
      return;
    }
    if (msg.t === "push-state") {
      if (!msg.on && push === "on" && pushSynced.has(hostId)) {
        pushNote = `${hostTitle(pairings.find((x) => x.host === hostId))} didn't accept notifications.`;
      }
      return;
    }
    if (msg.t === "typed") {
      typing.get(msg.rid)?.({ ok: msg.ok, why: msg.why ?? null, id: msg.id ?? null, value: msg.value ?? null });
      typing.delete(msg.rid);
      return;
    }
    // Everything else belongs to a screen, and screens show the active host.
    if (hostId !== activeHost) return;
    if (msg.t === "term" && term && msg.handle === term.handle && msg.id === term.id) feedTerm(msg);
    else if (msg.t === "board" && boardScreen && msg.handle === boardScreen.handle) {
      boardScreen.board = msg.board ?? null;
      boardScreen.loading = false;
    } else if (msg.t === "docs" && docsScreen && msg.handle === docsScreen.handle) {
      docsScreen.pages = msg.docs?.pages ?? [];
      docsScreen.loading = false;
    } else if (msg.t === "chat" && chat && msg.handle === chat.handle && msg.id === chat.id) {
      chat.items = msg.reset ? msg.items : [...chat.items, ...msg.items];
      chat.gone = !!msg.gone;
      chat.loading = false;
    }
  }

  /** Per host, the project tab last looked at there. */
  const pickedBy: Record<string, number | null> = {};

  function switchHost(id: string) {
    if (id === activeHost || !pairings.some((p) => p.host === id)) return;
    if (activeHost) pickedBy[activeHost] = picked;
    activeHost = id;
    picked = pickedBy[id] ?? null;
    saveActive(id);
  }

  /** Forget a host on this phone: it refused us, or the user removed it. */
  function forgetHost(id: string, why: string | null) {
    const p = pairings.find((x) => x.host === id);
    links.get(id)?.close();
    links.delete(id);
    pushSynced.delete(id);
    delete info[id];
    pairings = pairings.filter((x) => x.host !== id);
    savePairings();
    if (why) {
      const name = hostTitle(p);
      notice = why === "not paired" ? `This phone isn't paired with ${name}.`
        : why === "revoked" ? `This phone was removed on ${name}.`
        : `${name}: ${why}`;
    }
    if (activeHost === id) {
      if (chat || term || boardScreen || docsScreen) history.back();
      activeHost = null;
      picked = null;
      const next = pairings[0]?.host ?? null;
      if (next) switchHost(next);
      else saveActive(null);
    }
  }

  function addHost(text: string): string | null {
    try {
      const r = readPastedLink(text, pairings);
      const p = pairings.find((x) => x.host === r.host)!;
      links.get(r.host)?.close();
      startLink(p, r.secret);
      notice = null;
      switchHost(r.host);
      return null;
    } catch (e) {
      return e instanceof Error ? e.message : String(e);
    }
  }

  function removeHost(id: string) {
    // Tell the host to forget this phone too (best effort: it may be offline,
    // and then it keeps a device that will never connect again).
    links.get(id)?.send({ t: "unpair" });
    setTimeout(() => forgetHost(id, null), 150);
  }

  function renameHost(id: string, name: string) {
    const p = pairings.find((x) => x.host === id);
    if (!p) return;
    p.label = name || undefined;
    savePairings();
  }


  function openChat(handle: number, row: Row) {
    if (row.kind !== "claude") return openTerm(handle, row);
    chat = { handle, id: row.id, items: [], gone: false, loading: true };
    conn.send({ t: "open", handle, id: row.id });
    // So the phone's own back gesture closes the chat instead of the app.
    history.pushState({ chat: true }, "");
  }

  /** Typing requests waiting for the Mac's answer, by request id. */
  const typing = new Map<string, (r: Reply) => void>();

  /** `value`: what a Board request returns (an image chunk, an upload token). */
  type Reply = { ok: boolean; why: string | null; id?: number | null; value?: any };

  /** A request the Mac answers (`typed`, matched by request id). */
  function request(msg: Record<string, unknown>, timeoutMs = 15_000): Promise<Reply> {
    if (link !== "online") return Promise.resolve({ ok: false, why: `Not connected to ${host}` });
    const rid = Math.random().toString(36).slice(2);
    return new Promise((resolve) => {
      typing.set(rid, resolve);
      conn.send({ ...msg, rid });
      setTimeout(() => {
        if (typing.delete(rid)) resolve({ ok: false, why: `No answer from ${host}` });
      }, timeoutMs);
    });
  }

  function sendText(text: string): Promise<Reply> {
    if (!chat) return Promise.resolve({ ok: false, why: "No claude open" });
    return request({ t: "type", handle: chat.handle, id: chat.id, text });
  }

  /** One attached file → its path on the Mac. In chunks: a whole one would not fit a relay frame. */
  async function uploadFile(file: File): Promise<string> {
    const CHUNK = 2 * 1024 * 1024;
    const bytes = new Uint8Array(await file.arrayBuffer());
    let upload: string | null = null;
    for (let off = 0; ; off += CHUNK) {
      const end = Math.min(off + CHUNK, bytes.length);
      const done = end >= bytes.length;
      const r = await request(
        { t: "file-put", name: file.name || "file", data: toB64(bytes.subarray(off, end)), upload, done },
        60_000,
      );
      if (!r.ok) throw new Error(`${file.name}: ${r.why ?? "upload failed"}`);
      if (done) return r.value?.path;
      upload = r.value?.upload ?? null;
    }
  }

  function sendAnswer(answer: unknown): Promise<Reply> {
    if (!chat) return Promise.resolve({ ok: false, why: "No claude open" });
    return request({ t: "answer", handle: chat.handle, id: chat.id, answer });
  }

  // ---- Notifications ------------------------------------------------------
  // Each host sends them itself, encrypted to this browser (`remote/push.rs`).
  // A browser subscription takes ONE VAPID key, so the phone makes it
  // (`hosts.ts::vapidKey`) and gives it, sealed, to every host it pairs: one
  // subscription, every host signs with that key. Phones need the app
  // installed for this: iOS only offers push to a Home Screen app; Android
  // Chrome works in the browser too.
  type PushState = "unsupported" | "off" | "on" | "busy";
  let push = $state<PushState>("off");
  let pushNote = $state<string | null>(null);
  /** The subscription, as sent to the hosts, while notifications are on. */
  let pushSub: unknown = null;
  /** Hosts given the subscription on their current connection. */
  const pushSynced = new Set<string>();
  /** Hosts too old to sign with the phone's key (titles), for the note. */
  let pushOld = $state<string[]>([]);

  async function pushRegistration(): Promise<ServiceWorkerRegistration | null> {
    if (!("serviceWorker" in navigator) || !("PushManager" in window) || !("Notification" in window)) return null;
    return navigator.serviceWorker.ready;
  }

  /** Whether `sub` was made with the phone's own key (not an older single
   *  host's). A browser that doesn't report the key is trusted. */
  function madeWithOurKey(sub: PushSubscription): boolean {
    const v = storedVapid();
    if (!v) return false;
    const k = sub.options?.applicationServerKey;
    if (!k) return true;
    const a = new Uint8Array(k);
    const b = unb64url(v.public);
    return a.length === b.length && a.every((x, i) => x === b[i]);
  }

  (async () => {
    const reg = await pushRegistration();
    if (!reg) {
      push = "unsupported";
      return;
    }
    const sub = await reg.pushManager.getSubscription();
    if (sub && Notification.permission === "granted" && madeWithOurKey(sub)) {
      pushSub = sub.toJSON();
      push = "on";
      for (const id of Object.keys(info)) syncPush(id);
    }
  })();

  /** Give a host the subscription, once per connection, once its view says
   *  it can use the phone's key. */
  function syncPush(hostId: string) {
    if (push !== "on" || !pushSub || pushSynced.has(hostId)) return;
    const h = info[hostId];
    if (h?.state !== "online" || !h.view) return;
    const title = hostTitle(pairings.find((p) => p.host === hostId));
    if (!h.view.push_vapid) {
      if (!pushOld.includes(title)) pushOld = [...pushOld, title];
      return;
    }
    pushOld = pushOld.filter((t) => t !== title);
    pushSynced.add(hostId);
    links.get(hostId)?.send({ t: "push-sub", sub: pushSub, vapid: storedVapid()?.secret });
  }

  async function togglePush() {
    pushNote = null;
    const reg = await pushRegistration();
    if (!reg) {
      pushNote = /iPhone|iPad/.test(navigator.userAgent)
        ? "On iPhone, add Mulpex to the Home Screen first (Share → Add to Home Screen), then open it from there."
        : "This browser can't receive notifications.";
      return;
    }
    push = "busy";
    try {
      if (pushSub) {
        await (await reg.pushManager.getSubscription())?.unsubscribe();
        // Hosts offline now find out on their next push (the push service
        // answers "gone", and they forget it).
        for (const l of links.values()) l.send({ t: "push-off" });
        pushSub = null;
        pushSynced.clear();
        pushOld = [];
        push = "off";
        return;
      }
      if ((await Notification.requestPermission()) !== "granted") {
        pushNote = "Notifications are blocked for this site in the browser settings.";
        push = "off";
        return;
      }
      const v = vapidKey();
      let sub = await reg.pushManager.getSubscription();
      // One made with another key (an older app's, from one host) can't be reused.
      if (sub && !madeWithOurKey(sub)) {
        await sub.unsubscribe();
        sub = null;
      }
      sub ??= await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: v.public });
      pushSub = sub.toJSON();
      push = "on";
      pushSynced.clear();
      for (const id of Object.keys(info)) syncPush(id);
    } catch (e) {
      pushNote = String(e instanceof Error ? e.message : e);
      push = "off";
    }
  }

  /** A notification tap names a claude ("handle.id"): open it once the view
   *  has arrived. From the URL on a fresh start, by message when already open. */
  let pendingOpen: string | null = new URLSearchParams(location.search).get("open");
  /** A summary notification names its host: show that one. */
  const tappedHost = new URLSearchParams(location.search).get("host");
  if (pendingOpen || tappedHost) history.replaceState(null, "", location.pathname);
  if (tappedHost) saveActive(tappedHost);
  navigator.serviceWorker?.addEventListener("message", (e) => {
    if (e.data?.open) {
      pendingOpen = e.data.open;
      openPending();
    } else if (e.data?.home) {
      // The summary was tapped: back to that host's list.
      if (chat || term || boardScreen || docsScreen) history.back();
      if (typeof e.data.host === "string") setTimeout(() => switchHost(e.data.host), chat || term || boardScreen || docsScreen ? 300 : 0);
    }
  });
  function openPending() {
    if (!pendingOpen || !view) return;
    const [h, i] = pendingOpen.split(".").map(Number);
    pendingOpen = null;
    if (term || chat || docsScreen) history.back();
    setTimeout(() => {
      picked = h;
      openChat(h, { id: i, kind: "claude" } as Row);
    }, term || chat || docsScreen ? 300 : 0);
  }

  /** Start a claude or terminal in a project, then open it. The Mac adds the
   *  row without moving its own focus. */
  let starting = $state<string | null>(null);
  async function startInstance(handle: number, kind: "claude" | "codex" | "shell") {
    starting = null;
    const r = await request({ t: "new-instance", handle, kind }, 20_000);
    if (!r.ok || r.id == null) {
      starting = r.why ?? "Couldn't start it";
      return;
    }
    openChat(handle, { id: r.id, kind: kind === "shell" ? "shell" : "claude", agent: kind === "shell" ? null : kind } as Row);
  }

  /** The role being started: a second tap must not start another. */
  let roleBusy = $state<string | null>(null);
  /** Put a fresh claude on an empty role, then open it. */
  async function startRole(handle: number, row: Row) {
    const role = row.role;
    if (!role || roleBusy) return;
    const anyway = !role.known_here;
    if (
      anyway &&
      !confirm(`"${row.name ?? role.slug}" never ran on this computer.\n\nThis role may already run on another computer. Start here?`)
    )
      return;
    starting = null;
    roleBusy = role.slug;
    const r = await request({ t: "role-start", handle, slug: role.slug, anyway }, 20_000);
    roleBusy = null;
    if (!r.ok || r.id == null) {
      starting = r.why ?? "Couldn't start it";
      return;
    }
    openChat(handle, { id: r.id, kind: "claude", agent: row.agent } as Row);
  }

  async function closeInstance(handle: number, id: number, kind: "claude" | "codex" | "shell") {
    const label = `${kind === "shell" ? "term" : kind}#${id}`;
    if (!confirm(`Close ${label}?`)) return;
    const r = await request({ t: "close-instance", handle, id });
    if (r.ok) history.back();
    else alert(r.why ?? "Couldn't close it");
  }

  /** The Restart button of a claude that does not react to typing. */
  async function restartRow(handle: number, id: number) {
    const r = await request({ t: "restart-instance", handle, id }, 30_000);
    if (!r.ok) alert(r.why ?? "Couldn't restart it");
  }

  /** ⌘⇧K from the phone: start or cancel a compact request on the Mac. */
  async function toggleCompact(handle: number, id: number) {
    const r = await request({ t: "compact-request", handle, id });
    if (!r.ok) alert(r.why ?? "Couldn't do that");
  }

  function sendKey(key: string) {
    if (chat) conn.send({ t: "key", handle: chat.handle, id: chat.id, key });
  }

  function openTerm(handle: number, row: Row) {
    term = { handle, id: row.id, gone: false };
    termQueue = [];
    conn.send({ t: "term-open", handle, id: row.id });
    history.pushState({ term: true }, "");
  }

  function openBoard(handle: number, focus: number | null) {
    boardScreen = { handle, focus, board: null, loading: true };
    conn.send({ t: "board-get", handle });
    history.pushState({ board: true }, "");
  }

  // Re-read the board whenever the Mac says it changed.
  let boardRev: number | undefined;
  $effect(() => {
    const rev = boardScreen ? view?.projects.find((p) => p.handle === boardScreen!.handle)?.board_rev : undefined;
    if (boardScreen && rev !== undefined && rev !== boardRev && link === "online") {
      if (boardRev !== undefined) conn.send({ t: "board-get", handle: boardScreen.handle });
      boardRev = rev;
    }
    if (!boardScreen) boardRev = undefined;
  });

  function openDocs(handle: number) {
    docsScreen = { handle, pages: null, loading: true };
    conn.send({ t: "docs-get", handle });
    history.pushState({ docs: true }, "");
  }

  let docsRev: number | undefined;
  $effect(() => {
    const rev = docsScreen ? view?.projects.find((p) => p.handle === docsScreen!.handle)?.docs_rev : undefined;
    if (docsScreen && rev !== undefined && rev !== docsRev && link === "online") {
      if (docsRev !== undefined) conn.send({ t: "docs-get", handle: docsScreen.handle });
      docsRev = rev;
    }
    if (!docsScreen) docsRev = undefined;
  });

  function closeChat() {
    if (docsScreen) {
      docsScreen = null;
      return;
    }
    // The Board sits on top of whatever opened it: Back closes only it
    // (an open card inside it pushed its own entry and closes first).
    if (boardScreen) {
      if (boardCardOpen) {
        boardCardOpen = false;
        return;
      }
      boardScreen = null;
      return;
    }
    if (term) {
      term = null;
      termView = undefined;
      conn.send({ t: "term-close" });
    }
    if (!chat) return;
    chat = null;
    conn.send({ t: "close" });
  }

  window.addEventListener("popstate", closeChat);
  // A reload (pull-to-refresh, or Android killing the app in the background)
  // starts on the list, but the history still holds the entry an open chat or
  // terminal pushed: the first Back would pop it and do nothing visible. Drop it.
  if (history.state?.chat || history.state?.term || history.state?.board || history.state?.card || history.state?.docs) history.back();
  document.addEventListener("visibilitychange", () => {
    for (const l of links.values()) l.send({ t: "visible", on: document.visibilityState === "visible" });
    clearNotifications();
  });

  /** In the app, the bar's Mulpex notifications are old news: clear them on
   *  open and on every return. New ones aren't shown while it's in front
   *  (`sw.js`). */
  function clearNotifications() {
    if (document.visibilityState !== "visible") return;
    navigator.serviceWorker?.ready
      .then((reg) => reg.getNotifications())
      .then((ns) => ns.forEach((n) => n.close()))
      .catch(() => {});
  }
  clearNotifications();

  const chatRow = $derived(
    chat ? view?.projects.find((p) => p.handle === chat!.handle)?.sessions.find((s) => s.id === chat!.id) : null,
  );

  /** The tab the phone is looking at; follows the Mac until the user picks one. */
  let picked = $state<number | null>(null);

  const shown = $derived.by(() => {
    if (!view) return null;
    const h = picked ?? view.active;
    return view.projects.find((p) => p.handle === h) ?? view.projects[0] ?? null;
  });

  // ---- Reordering (order.ts) -----------------------------------------------
  // The order is the Mac's, both ways: tabs and rows arrive in it, and a drag
  // here is sent there to be committed like a desktop drag. It is also applied
  // to the view at once, so the drop doesn't jump back until the Mac answers.

  const tabs = $derived(view?.projects ?? []);

  function dropTab(from: string, to: string) {
    if (!view) return;
    const handles = moveTo(view.projects.map((p) => p.handle), Number(from), Number(to));
    view.projects = handles.map((h) => view!.projects.find((p) => p.handle === h)!);
    conn.send({ t: "reorder", handles });
  }

  const rows = $derived(shown ? ordered(shown.sessions) : []);

  /** Rows that may trade places — the desktop's rule: same parent and the same
   *  block (role / unmuted claude / muted claude / terminal). */
  function siblings(a: number, b: number): boolean {
    const list = shown?.sessions ?? [];
    const ra = list.find((r) => r.id === a);
    const rb = list.find((r) => r.id === b);
    if (!ra || !rb) return false;
    return parentOf(list, ra) === parentOf(list, rb) && rank(ra) === rank(rb);
  }

  function dropRow(from: string, to: string) {
    if (!shown) return;
    const moved = moveTo(rows.map((r) => r.row.id), Number(from), Number(to));
    const byId = new Map(shown.sessions.map((s) => [s.id, s]));
    // Grouped again, so what's sent is exactly what the desktop will show.
    const ids = ordered(moved.map((id) => byId.get(id)!)).map((r) => r.row.id);
    shown.sessions = ids.map((id) => byId.get(id)!);
    conn.send({ t: "reorder", handle: shown.handle, ids });
  }

  const rank = (r: Row) => (r.kind === "shell" ? 3 : r.role ? 0 : r.muted ? 2 : 1);
  const emptyRole = (r: Row) => !!r.role && !r.role.held;
  /** The first row under the roles and their workers: a line goes above it. */
  const underRoles = $derived(rows[0]?.row.role ? rows.find((r) => r.depth === 0 && !r.row.role)?.row.id : undefined);

  /** A row's parent, if it is a claude in `list` (`stores.ts::parentOf`). */
  function parentOf(list: Row[], r: Row): number | null {
    if (r.kind === "shell" || r.parent == null) return null;
    const p = list.find((x) => x.id === r.parent);
    return p && p.kind === "claude" ? p.id : null;
  }

  /** Sidebar order, as the desktop's `displayOrder`: roles, then claudes (unmuted, then
   *  muted) above terminals, each family right under its parent, and every
   *  set of siblings sorted the same way; otherwise the order `rows` come in. */
  function ordered(rows: Row[]): Array<{ row: Row; depth: number }> {
    const byRank = (a: Row, b: Row) => rank(a) - rank(b);
    const out: Array<{ row: Row; depth: number }> = [];
    const walk = (r: Row, depth: number) => {
      out.push({ row: r, depth });
      for (const c of rows.filter((x) => parentOf(rows, x) === r.id).sort(byRank)) walk(c, depth + 1);
    };
    for (const t of rows.filter((r) => parentOf(rows, r) == null).sort(byRank)) walk(t, 0);
    return out;
  }

  function label(r: Row): string {
    return r.kind === "shell" ? `term#${r.id}` : `${r.agent === "codex" || r.agent === "local" ? r.agent : "claude"}#${r.id}`;
  }

  /** Context window used, as the desktop colors it: gray, then yellow at 50%,
   *  red at 75%. A muted row stays gray — mute drops every attention signal. */
  function ctxLevel(r: Row): string {
    if (r.muted || r.ctx_pct == null) return "";
    return r.ctx_pct >= 75 ? "crit" : r.ctx_pct >= 50 ? "warn" : "";
  }

  function statusWord(r: Row): string {
    if (emptyRole(r)) return "nobody on it";
    if (r.failed) return "failed";
    if (r.kind === "shell") return r.exited ? "exited" : "";
    return r.status === "needs" || r.questions?.length ? "needs you" : (r.status ?? "");
  }

  // The desktop tab's two badges: red = needs you (an open dialog, or an open
  // async question — as the desktop counts it), green = idle. Working is left
  // unbadged, and muted claudes never count.
  const needsYou = (s: Row) => !s.muted && (s.status === "needs" || !!s.questions?.length);
  function needsCount(p: Project): number {
    return p.sessions.filter(needsYou).length;
  }

  /** Every (host, project) in chip and tab order, starting with the active
   *  host — what the "needs you" pill counts and cycles through. */
  const everywhere = $derived(
    pairings
      .map((p) => p.host)
      .sort((a, b) => (a === activeHost ? -1 : b === activeHost ? 1 : 0))
      .flatMap((h) => (info[h]?.state === "online" ? (info[h]?.view?.projects ?? []) : []).map((p) => ({ host: h, p }))),
  );

  /** Claudes that need you in the projects not on screen, on any host — with
   *  many tabs, the one badge that matters can be scrolled out of sight. */
  const elsewhere = $derived(
    everywhere
      .filter((x) => !(x.host === activeHost && x.p.handle === shown?.handle))
      .reduce((n, x) => n + needsCount(x.p), 0),
  );

  /** Swipe left/right on the main screen: the next/previous tab, stopping at
   *  the ends (`swipe.ts`). */
  function canSwipe(dir: -1 | 1): boolean {
    if (!view || !shown) return false;
    const i = view.projects.findIndex((p) => p.handle === shown!.handle) + dir;
    return i >= 0 && i < view.projects.length;
  }

  function swipeTo(dir: -1 | 1) {
    if (!view || !shown) return;
    const p = view.projects[view.projects.findIndex((x) => x.handle === shown!.handle) + dir];
    if (!p) return;
    picked = p.handle;
    showTab(p.handle);
  }

  /** Bring a project's tab into view on the strip. */
  function showTab(handle: number) {
    setTimeout(() => document.querySelector(`.tab[data-key="${handle}"]`)?.scrollIntoView({ inline: "center", block: "nearest" }), 0);
  }

  /** Jump to the next project, in tab order after this one, with a claude
   *  that needs you; tapping again cycles through them. */
  function nextNeeds() {
    const ps = everywhere;
    const here = (x: { host: string; p: Project }) => x.host === activeHost && x.p.handle === shown?.handle;
    const at = ps.findIndex(here);
    for (let k = 1; k <= ps.length; k++) {
      const x = ps[(at + k) % ps.length];
      if (!here(x) && needsCount(x.p) > 0) {
        switchHost(x.host);
        picked = x.p.handle;
        showTab(x.p.handle);
        return;
      }
    }
  }

  function readyCount(p: Project): number {
    return p.sessions.filter((s) => s.status === "waiting" && !emptyRole(s) && !s.muted && !s.questions?.length).length;
  }

  /** The host chips: each host's badges summed over its projects. */
  const chips = $derived<Chip[]>(
    pairings.map((p) => {
      const v = info[p.host]?.view;
      return {
        id: p.host,
        title: hostTitle(p),
        state: info[p.host]?.state ?? "connecting",
        needs: v ? v.projects.reduce((n, x) => n + needsCount(x), 0) : 0,
        ready: v ? v.projects.reduce((n, x) => n + readyCount(x), 0) : 0,
      };
    }),
  );

  /** The open async questions of a project (or of one claude in it). */
  function asksOf(p: Project | null | undefined, id: number | null = null): AskRow[] {
    if (!p) return [];
    return p.sessions
      .filter((s) => id == null || s.id === id)
      .flatMap((s) => (s.questions ?? []).map((ask) => ({ id: s.id, who: label(s), ask })));
  }

  // Last, once everything the links call back into exists: connect to every
  // host, and show the one just paired, else the one last looked at.
  untrack(() => {
    // A pairing never accepted, whose secret this tab no longer has, can only
    // be refused: drop it quietly rather than show "isn't paired".
    const dead = pairings.filter((p) => !p.paired && fresh?.host !== p.host && !pendingSecret(p.host));
    if (dead.length) {
      pairings = pairings.filter((p) => !dead.includes(p));
      savePairings();
    }
    for (const p of pairings) startLink(p, fresh?.host === p.host ? fresh.secret : pendingSecret(p.host));
    const want = fresh?.host ?? loadActive();
    const first = pairings.find((p) => p.host === want)?.host ?? pairings[0]?.host ?? null;
    if (first) switchHost(first);
  });

  // A QR code scanned while the app is already open (an installed app that
  // captures its own links) changes only the fragment: no reload, so pair here.
  // The service worker's first activation navigates this window back to the
  // URL it opened with — the same link again, as a fragment change. A host
  // that already has a live link (pairing, or paired) is not scanned again:
  // its one-time secret would be spent twice and the second try refused.
  window.addEventListener("hashchange", () => {
    if (!location.hash.startsWith("#p=")) return;
    const host = location.hash.slice(3).split(".")[0];
    const live = links.get(host);
    if (live && live.state !== "unpaired") {
      history.replaceState(null, "", location.pathname + location.search);
      return;
    }
    const r = readFragment(pairings);
    if (!r) return;
    const p = pairings.find((x) => x.host === r.host)!;
    links.get(r.host)?.close();
    startLink(p, r.secret);
    notice = null;
    switchHost(r.host);
  });

</script>

{#snippet chatAsks()}
  {#if chat}
    {@const p = view?.projects.find((x) => x.handle === chat!.handle)}
    <AskList place="chat" handle={chat.handle} asks={asksOf(p, chat.id)} req={request} max="50vh" />
  {/if}
{/snippet}

{#snippet boardAsks()}
  {#if boardScreen}
    {@const p = view?.projects.find((x) => x.handle === boardScreen!.handle)}
    <AskList place="board" handle={boardScreen.handle} asks={asksOf(p)} req={request} />
  {/if}
{/snippet}

<main>
  {#if pairings.length === 0}
    <div class="empty">
      {#if notice}<p class="refusal" dir="auto">{notice}</p>{/if}
      Open Remote Control in Mulpex (⌘⇧O, or Super+Shift+O on Linux) and scan its QR code — or press its
      <b>Copy link</b> and paste it with <b>+</b> below.
    </div>
    <HostChips hosts={[]} active={null} onpick={() => {}} onadd={addHost} onrename={() => {}} onremove={() => {}} />
  {:else if boardScreen}
    {@const fp = view?.projects.find((p) => p.handle === boardScreen!.handle)}
    {@const fpAsks = asksOf(fp)}
    <BoardView
      asks={fpAsks.length ? boardAsks : undefined}
      handle={boardScreen.handle}
      claudes={ordered(fp?.sessions ?? []).filter((r) => r.row.kind === "claude").map((r) => ({ id: r.row.id, name: r.row.name ?? r.row.task }))}
      board={boardScreen.board}
      focus={boardScreen.focus}
      loading={boardScreen.loading}
      bind:cardOpen={boardCardOpen}
      onback={() => history.back()}
      req={request}
      onrefresh={() => boardScreen && conn.send({ t: "board-get", handle: boardScreen.handle })}
    />
  {:else if docsScreen}
    <DocsView
      project={view?.projects.find((p) => p.handle === docsScreen!.handle)?.name ?? ""}
      pages={docsScreen.pages}
      loading={docsScreen.loading}
      onback={() => history.back()}
    />
  {:else if term}
    <Term
      bind:this={termView}
      title={`term#${term.id}`}
      gone={term.gone}
      onback={() => history.back()}
      oninput={(data) => term && conn.send({ t: "input", handle: term.handle, id: term.id, data })}
      onclose={() => term && closeInstance(term.handle, term.id, "shell")}
      onkey={(key) => term && conn.send({ t: "key", handle: term.handle, id: term.id, key })}
    />
  {:else if chat}
    <Chat
      title={chatRow ? `${label(chatRow)}${chatRow.name || chatRow.task ? " · " + (chatRow.name ?? chatRow.task) : ""}` : `#${chat.id}`}
      agent={chatRow?.agent === "codex" ? "codex" : "claude"}
      status={chatRow?.status ?? null}
      ctx={chatRow?.ctx_pct != null ? { pct: chatRow.ctx_pct, level: ctxLevel(chatRow) } : null}
      items={chat.items}
      gone={chat.gone}
      loading={chat.loading}
      onback={() => history.back()}
      onsend={sendText}
      onupload={view?.files ? uploadFile : null}
      onclose={() => chat && closeInstance(chat.handle, chat.id, chatRow?.agent === "codex" ? "codex" : "claude")}
      compact={chatRow?.compact ?? null}
      oncompact={() => chat && toggleCompact(chat.handle, chat.id)}
      stuck={!!chatRow?.stuck}
      onrestart={() => (chat ? restartRow(chat.handle, chat.id) : Promise.resolve())}
      onkey={sendKey}
      dialog={chatRow?.status === "needs" ? (chatRow.dialog ?? null) : null}
      onanswer={sendAnswer}
      board={chatRow?.board_open ?? 0}
      onboard={() => chat && openBoard(chat.handle, chat.id)}
      asks={chatRow?.questions?.length ? chatAsks : undefined}
    />
  {:else}
    <header>
      <span class="title">Mulpex</span>
      {#if elsewhere > 0}
        <button class="elsewhere" onclick={nextNeeds} aria-label="Claudes that need you in other projects">
          ● {elsewhere} need{elsewhere === 1 ? "s" : ""} you
        </button>
      {/if}
      <span class="link {link}">
        {link === "online"
          ? "connected · encrypted"
          : link === "mac-offline"
            ? `${Host} is offline`
            : link === "pairing"
              ? "pairing…"
              : link === "offline"
                ? "reconnecting…"
                : "connecting…"}
      </span>
      {#if push !== "unsupported" || /iPhone|iPad/.test(navigator.userAgent)}
        <button class="bell" class:on={push === "on"} disabled={push === "busy"} onclick={togglePush}>
          {push === "on" ? "🔔 On" : "🔕 Notify me"}
        </button>
      {/if}
    </header>
    <HostChips
      hosts={chips}
      active={activeHost}
      onpick={switchHost}
      onadd={addHost}
      onrename={renameHost}
      onremove={removeHost}
    />
    {#if notice}
      <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
      <div class="pushnote" dir="auto" onclick={() => (notice = null)}>{notice}</div>
    {/if}
    {#if pushNote}<div class="pushnote" dir="auto">{pushNote}</div>{/if}
    {#if push === "on" && pushOld.length}
      <div class="pushnote" dir="auto">
        Update Mulpex on {pushOld.join(", ")} to get {pushOld.length === 1 ? "its" : "their"} notifications.
      </div>
    {/if}

    {#if view}
      <nav class="tabs" use:dragSort={{ selector: ".tab", canDrop: () => true, onDrop: dropTab }}>
        {#each tabs as p (p.handle)}
          {@const ready = readyCount(p)}
          {@const needs = needsCount(p)}
          <button
            class="tab"
            data-key={p.handle}
            class:active={shown?.handle === p.handle}
            onclick={() => (picked = p.handle)}
          >
            <span dir="auto">{p.name}</span>
            {#if ready > 0}<span class="badge ready">{ready}</span>{/if}
            {#if needs > 0}<span class="badge needs">{needs}</span>{/if}
          </button>
        {/each}
      </nav>

      {#if shown}
        <div class="page" use:swipePages={{ can: canSwipe, go: swipeTo }}>
        <div class="actions">
          <button onclick={() => startInstance(shown.handle, "claude")}>+ Claude</button>
          <button onclick={() => startInstance(shown.handle, "codex")}>+ Codex</button>
          <button onclick={() => startInstance(shown.handle, "shell")}>+ Terminal</button>
          {#if shown.docs_rev !== undefined}
            <button onclick={() => openDocs(shown.handle)}>📄 Docs</button>
          {/if}
          {#if starting}<span class="err" dir="auto">{starting}</span>{/if}
        </div>
        <ul
          class="rows"
          use:dragSort={{ selector: ".row", canDrop: (a, b) => siblings(Number(a), Number(b)), onDrop: dropRow }}
        >
          {#each rows as { row, depth }, i (row.id)}
            {#if i === 0 && row.role}<li class="group">Roles</li>{/if}
            <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
            <li
              class="row"
              data-key={row.id}
              class:muted={row.muted}
              class:tappable={!emptyRole(row)}
              class:under={row.id === underRoles}
              style="padding-inline-start: {0.9 + depth * 1.1}rem"
              onclick={() => !emptyRole(row) && openChat(shown.handle, row)}
            >
              <span class="dot {emptyRole(row) ? 'nobody' : row.failed ? 'failed' : (row.status ?? row.kind)}"></span>
              <div class="text">
                <div class="top">
                  {#if row.role}<span class="flag" aria-label="Role">⚑</span>{/if}
                  <span class="id">{label(row)}</span>
                  <span class="st {row.questions?.length ? 'needs' : emptyRole(row) ? '' : (row.status ?? '')}">{statusWord(row)}</span>
                  {#if row.questions?.length}
                    <span class="asks" aria-label="Open questions">? {row.questions.length}</span>
                  {/if}
                  {#if row.board_open || row.board_unread}
                    <button
                      class="cards"
                      class:unread={!!row.board_unread}
                      class:urgent={!!row.board_urgent}
                      aria-label="Board"
                      onclick={(e) => {
                        e.stopPropagation();
                        openBoard(shown.handle, row.id);
                      }}>▦ {row.board_open ?? 0}</button
                    >
                  {/if}
                  {#if emptyRole(row) && row.role?.mail}
                    <span class="st" aria-label="Messages waiting">✉ {row.role.mail}</span>
                  {/if}
                  {#if !emptyRole(row) && row.ctx_pct != null}<span class="ctx {ctxLevel(row)}">{row.ctx_pct}%</span>{/if}
                </div>
                {#if row.name || row.task}
                  <div class="name" dir="auto">{row.name ?? row.task}</div>
                {/if}
              </div>
              {#if emptyRole(row)}
                <button
                  class="start"
                  disabled={roleBusy != null || !!row.role?.missing}
                  onclick={(e) => {
                    e.stopPropagation();
                    void startRole(shown.handle, row);
                  }}>{roleBusy === row.role?.slug ? "Starting…" : row.role?.missing ? "No folder" : "Start"}</button
                >
              {/if}
            </li>
          {:else}
            <li class="none">No instances in this project.</li>
          {/each}
        </ul>
        </div>
      {:else}
        <div class="empty">No projects are open on {host}.</div>
      {/if}
    {:else if link === "mac-offline"}
      <div class="empty">Remote Control is off on {host}, or {host} can't reach the relay.</div>
    {:else}
      <div class="empty">Waiting for {host}…</div>
    {/if}
  {/if}
</main>

<style>
  :global(:root) {
    --bg: #ffffff;
    --bg-elev: #f4f5f7;
    --text: #1f2328;
    --label: #656d76;
    --border: #d0d7de;
    --accent: #0969da;
    --green: #1a7f37;
    --yellow: #9a6700;
    --red: #cf222e;
    --on-green: #fff;
    --on-red: #fff;
    color-scheme: light dark;
  }
  @media (prefers-color-scheme: dark) {
    :global(:root) {
      --bg: #0d1117;
      --bg-elev: #161b22;
      --text: #e6edf3;
      --label: #8b949e;
      --border: #30363d;
      --accent: #58a6ff;
      --green: #3fb950;
      --yellow: #d29922;
      --red: #f85149;
      /* Dark text on the bright dark-mode pills — white fails contrast. */
      --on-green: #0c2110;
      --on-red: #2a0a0d;
    }
  }
  :global(html, body) {
    margin: 0;
    background: var(--bg);
    color: var(--text);
    font: 16px/1.4 -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif;
    -webkit-text-size-adjust: 100%;
  }
  main {
    min-height: 100dvh;
    /* A swiped page slides past the screen edge. */
    overflow-x: hidden;
    padding-top: env(safe-area-inset-top);
    padding-bottom: env(safe-area-inset-bottom);
  }
  header {
    display: flex;
    align-items: center;
    padding: 0.75rem 1rem;
    border-bottom: 1px solid var(--border);
  }
  .elsewhere {
    margin-inline-start: 0.5rem;
    padding: 0.2rem 0.55rem;
    border: 0;
    border-radius: 999px;
    background: var(--red);
    color: var(--on-red);
    font: inherit;
    font-size: 0.75rem;
    font-weight: 700;
    white-space: nowrap;
  }
  .title {
    font-weight: 600;
  }
  .link {
    margin-inline-start: auto;
    font-size: 0.8rem;
    color: var(--label);
  }
  .link.online {
    color: var(--green);
  }
  .link.mac-offline {
    color: var(--red);
  }
  .tabs {
    display: flex;
    gap: 0.4rem;
    overflow-x: auto;
    padding: 0.6rem 1rem;
    border-bottom: 1px solid var(--border);
    scrollbar-width: none;
  }
  .tab {
    flex: 0 0 auto;
    display: inline-flex;
    align-items: center;
    gap: 0.4rem;
    padding: 0.4rem 0.8rem;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: var(--bg-elev);
    color: var(--text);
    font: inherit;
    font-size: 0.9rem;
  }
  .tab.active {
    border-color: var(--accent);
    color: var(--accent);
  }
  .badge {
    min-width: 1.2rem;
    padding: 0 0.3rem;
    border-radius: 999px;
    font-size: 0.75rem;
    font-weight: 700;
    text-align: center;
  }
  .badge.ready {
    background: var(--green);
    color: var(--on-green);
  }
  .badge.needs {
    background: var(--red);
    color: var(--on-red);
  }
  /* Long-press drag (order.ts): the item in hand fades, the slot it would
     take gets an accent edge — the desktop's look. */
  .tab,
  .row {
    -webkit-user-select: none;
    user-select: none;
    -webkit-touch-callout: none;
  }
  :global([data-drag="src"]) {
    opacity: 0.45;
  }
  .tab:global([data-drag="target"]) {
    box-shadow: 0 0 0 2px var(--accent);
  }
  .row:global([data-drag="target"]) {
    box-shadow: inset 0 3px 0 var(--accent);
  }
  .page {
    /* The swipe needs the empty space below the rows too. */
    min-height: 70dvh;
  }
  .rows {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .row {
    display: flex;
    align-items: flex-start;
    gap: 0.7rem;
    padding: 0.75rem 1rem;
    border-bottom: 1px solid var(--border);
  }
  .bell {
    margin-inline-start: 0.6rem;
    padding: 0.25rem 0.6rem;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: none;
    color: var(--label);
    font: inherit;
    font-size: 0.78rem;
  }
  .bell.on {
    color: var(--green);
    border-color: var(--green);
  }
  .pushnote {
    padding: 0.5rem 1rem;
    font-size: 0.85rem;
    color: var(--label);
    border-bottom: 1px solid var(--border);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.5rem;
    padding: 0.6rem 1rem;
    border-bottom: 1px solid var(--border);
  }
  .actions button {
    padding: 0.4rem 0.8rem;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--bg-elev);
    color: var(--text);
    font: inherit;
    font-size: 0.85rem;
  }
  .actions .err {
    color: var(--red);
    font-size: 0.8rem;
  }
  .row.tappable {
    cursor: pointer;
  }
  .row.tappable:active {
    background: var(--bg-elev);
  }
  .row.muted {
    opacity: 0.5;
  }
  .dot {
    flex: 0 0 auto;
    width: 0.65rem;
    height: 0.65rem;
    margin-top: 0.4rem;
    border-radius: 50%;
    background: var(--border);
  }
  .dot.waiting {
    background: var(--green);
  }
  .dot.working {
    background: var(--yellow);
  }
  .dot.needs,
  .dot.failed {
    background: var(--red);
  }
  .dot.nobody {
    background: none;
    border: 2px solid var(--border);
    box-sizing: border-box;
  }
  .flag {
    color: var(--accent);
    font-size: 0.85rem;
  }
  .group {
    padding: 0.6rem 1rem 0.2rem;
    color: var(--label);
    font-size: 0.78rem;
    font-weight: 600;
  }
  .row.under {
    border-top: 3px solid var(--border);
  }
  .start {
    flex: none;
    align-self: center;
    padding: 0.4rem 0.9rem;
    border: 1px solid var(--accent);
    border-radius: 8px;
    background: none;
    color: var(--accent);
    font: inherit;
    font-size: 0.85rem;
  }
  .start:disabled {
    opacity: 0.6;
  }
  .dot.shell {
    background: var(--label);
    border-radius: 2px;
  }
  .text {
    min-width: 0;
    flex: 1;
  }
  .top {
    display: flex;
    gap: 0.5rem;
    align-items: baseline;
  }
  .id {
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 0.9rem;
  }
  .st {
    font-size: 0.8rem;
    color: var(--label);
  }
  .st.needs {
    color: var(--red);
  }
  .asks {
    padding: 0.05rem 0.5rem;
    border-radius: 999px;
    background: var(--red);
    color: var(--on-red);
    font-size: 0.75rem;
    font-weight: 700;
  }
  .cards {
    padding: 0.05rem 0.5rem;
    border: 0;
    border-radius: 999px;
    background: var(--accent);
    color: var(--bg);
    font: inherit;
    font-size: 0.75rem;
    font-weight: 700;
  }
  .cards.unread {
    box-shadow: 0 0 0 2px var(--yellow);
  }
  .cards.urgent {
    background: var(--red);
    color: #fff;
  }
  .ctx {
    margin-inline-start: auto;
    font-size: 0.75rem;
    color: var(--label);
  }
  .ctx.warn {
    color: var(--yellow);
  }
  .ctx.crit {
    color: var(--red);
  }
  .name {
    margin-top: 0.15rem;
    font-size: 0.9rem;
    color: var(--label);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    unicode-bidi: plaintext;
  }
  .refusal {
    color: var(--red);
  }
  .none,
  .empty {
    padding: 2rem 1rem;
    color: var(--label);
    text-align: center;
  }
</style>
