// One xterm.js Terminal per row that is ON SCREEN OR RECENTLY WAS — "light panes",
// docs/rendering.md. Until 2026-12-29 every row of every project had one, drawing
// away while hidden; a host with 400 rows spent six CPU cores and 6 GB on that.
//
// - Every row is registered (`Row`), but only the last `LIVE_PANES` shown have an
//   xterm in the page. The next one over the limit is dropped: its screen is
//   serialized (`paneSnapshot.ts`) and kept by the backend, which has every byte
//   printed since in its ring. Showing the row again paints the one and then the
//   other, and is exact.
// - Reading a row that has no xterm (is its prompt empty?) builds one that never
//   enters the page, for a few seconds: a `warm` entry. The same thing answers a
//   program that asks its terminal a question, and renews a kept screen before
//   the ring rolls past it (`pane-refresh`).
// - While a remote desktop drives this Mulpex nothing here is on screen at all.
//
// All terminals share one geometry — the center pane — exactly as the TUI kept
// every PTY at one size.
//
// This module is imperative and owns its DOM subtree; Svelte never renders into
// a terminal's container after `open()`.
//
// The DOM renderer is DELIBERATE — do not re-add the WebGL addon for speed. WebGL
// draws one glyph quad per cell, so column n always gets character n and RTL text
// (Hebrew/Arabic) renders mirrored; the DOM renderer emits each styled run as a
// span of real text, which the browser's own BiDi engine reorders for free.
// Measured: the same frame through xterm 5.5.0 renders "שלום זאת בדיקה" under the
// DOM renderer and "הקידב תאז םולש" under WebGL. (xterm itself has zero BiDi code —
// `grep -c bidi` on the bundle is 0 — so the browser is the only implementation
// available to us.) Caveat: reordering is per styled run, so a color change
// mid-phrase still breaks ordering at that seam, and the caret is column-based.

import { Terminal } from "@xterm/xterm";
import type { ITheme } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { openUrl } from "@tauri-apps/plugin-opener";
import { invoke } from "@tauri-apps/api/core";
import { Channel, attachSession, detachSession, panesReset, resizeTerminals } from "./ipc";
import { forgetTyping, inputAnswered, mirrorAt, mirrorClosed, mirrorOpened, sendBytes, setResubscribe } from "./typing";
import { StreamCut, acceptSnapshots, serializePane } from "./paneSnapshot";
import { slotOf, hostClipboardImage } from "./hosts";
import { pastePaths } from "./paths";
import type { PaneScreen, PaneSnapshot, SessionKind } from "./ipc";
import { promptBoxReport, readPromptBox } from "./promptbox";
import { agentOf, isAgent } from "./agents";
import { projects } from "./stores";
import { get } from "svelte/store";
import type { PromptBox, PromptBoxReport } from "./promptbox";
import { captureSelection, plainText } from "./pins";
import { IS_LINUX, isSuper } from "./platform";
import { openShared } from "./xtermStyles";
import type { PinRun } from "./pins";

export const THEME: ITheme = {
  background: "#0d0d0f",
  foreground: "#e6e6e6",
  cursor: "#e6e6e6",
  selectionBackground: "#264f78",
  black: "#1a1a1a",
  red: "#e06c75",
  green: "#98c379",
  yellow: "#e5c07b",
  blue: "#61afef",
  magenta: "#c678dd",
  cyan: "#56b6c2",
  white: "#dcdcdc",
  brightBlack: "#5c6370",
  brightRed: "#e06c75",
  brightGreen: "#98c379",
  brightYellow: "#e5c07b",
  brightBlue: "#61afef",
  brightMagenta: "#c678dd",
  brightCyan: "#56b6c2",
  brightWhite: "#ffffff",
};

export const FONT_FAMILY =
  'ui-monospace, "SF Mono", "JetBrains Mono", Menlo, Monaco, "Cascadia Code", "DejaVu Sans Mono", "Noto Sans Mono", monospace';

export const FONT_SIZE = 13;
export const LINE_HEIGHT = 1.1;

const encoder = new TextEncoder();

function b64ToBytes(s: string): Uint8Array {
  const bin = atob(s);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

/** A row's xterm. */
interface Entry {
  row: Row;
  term: Terminal;
  fit: FitAddon;
  /** The remote host this pane mirrors (`hosts.ts`), or 0 for a local one. A
   *  mirror's size follows its host's stream, never this window's refit. */
  slot: number;
  /** In the page. Otherwise it is only being read (`warm`). */
  opened: boolean;
  /** Gone: frames still in flight are ignored. */
  gone: boolean;
  /** Local: the attach this xterm streams from. */
  gen: number;
  /** Local: how far into the stream it is, and where it may be cut. */
  cut: StreamCut;
  /** Local: how many of Mulpex's own lines it shows. */
  notes: number;
  /** It may answer what the program asks its terminal. Not while it replays
   *  output another xterm already answered. */
  answers: boolean;
  /** It has caught up with the stream. */
  live: boolean;
  /** Resolves then: whether the program was asked to redraw (no exact screen). */
  ready: Promise<boolean>;
  setReady: (partial: boolean) => void;
  /** Warm only: when it is let go. */
  until: ReturnType<typeof setTimeout> | undefined;
}

/** A row's place on the page, with or without an xterm. */
interface Row {
  handle: number;
  id: number;
  container: HTMLElement;
  kind: SessionKind;
  exited: boolean;
  entry: Entry | null;
  /** How long a warm xterm is kept, and when the last one was let go: a row
   *  that needs it again right away keeps it longer. */
  hold: number;
  letGo: number;
}

/** How many panes exist at once, local and remote together: the one shown and the
 *  most recently shown ones. For a remote one it also saves the relay: mirroring
 *  every pane of every host made an app restart pull ~2 MB of history per pane at
 *  once — measured 77 MB for 40 panes, with a typed line taking 1.8 s to echo
 *  (`scripts/bench-remote-restart.sh`). docs/remote-hosts.md "Lazy mirrors". */
export const LIVE_PANES = 8;

const WARM_MS = 10_000;
const WARM_MAX_MS = 5 * 60_000;
/** A program asked to redraw gets this long to do it before its screen is read. */
const REDRAW_MS = 600;
/** How many warm panes are caught up at once for `pane-refresh`. */
const REFRESH_AT_ONCE = 4;

/** One frame of a remote pane's stream (`client.rs::on_message`). `at`: the
 *  stream offset it leaves the pane at. */
type MirrorFrame =
  | { t: "snap"; d: string; cols: number; rows: number; partial: boolean; at: number | null }
  | { t: "o"; d: string; at: number | null }
  | { t: "r"; cols: number; rows: number }
  | { t: "ia"; n: number; ok: boolean; at: number | null; err: string | null }
  | { t: "gone" };

/** A control frame of a local pane's stream (`pty.rs::compose`). */
type PaneFrame =
  | { t: "snap"; cols: number; rows: number; offset: number; s: string; notes: number }
  | { t: "r"; cols: number; rows: number }
  | { t: "at"; offset: number }
  | { t: "n"; s: string }
  | { t: "q" }
  | { t: "live"; partial: boolean };

/** How much scrollback a remote host's snapshot of a pane carries. */
const SNAPSHOT_SCROLLBACK = 2000;

/** Whether the keyboard is free: nothing the user is typing into has it. */
function keyboardFree(): boolean {
  if (document.querySelector("[role=dialog], [role=menu]")) return false;
  const el = document.activeElement;
  return !el || el === document.body || el.classList.contains("xterm-helper-textarea");
}

/** xterm redraws every row to update the selection each time a line scrolls, with
 *  nothing selected and even for a pane that is not visible. Measured: a pane off
 *  screen was drawn twice per line printed. With no selection before or now there
 *  is nothing to update. */
function quietSelection(term: Terminal): void {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const rs = (term as any)._core._renderService;
  const update = rs.handleSelectionChanged.bind(rs);
  let had = false;
  rs.handleSelectionChanged = (start?: [number, number], end?: [number, number], column?: boolean) => {
    // A click leaves an empty one behind.
    const has = !!(start && end) && (start[0] !== end[0] || start[1] !== end[1]);
    if (has || had) update(start, end, column);
    had = has;
  };
}

/** Composite key: instance ids are per-project, so (handle, id) disambiguates. */
function keyOf(handle: number, id: number): string {
  return `${handle}:${id}`;
}

class TerminalManager {
  private all = new Map<string, Row>();
  /** Keys of the rows whose xterm is in the page, most recently shown first. */
  private shown: string[] = [];
  /** Counts attaches; seeded so a reloaded page starts above the last one. */
  private gen = Date.now();
  private refreshing = 0;
  private refreshQueue: string[] = [];
  private activeKey: string | null = null;
  private cols = 80;
  private rows = 24;
  /** A remote desktop drives this Mulpex's geometry (`geometry-changed`): the
   *  PTYs are its size, and no local pane is shown (`TerminalPane` says who). */
  private lock: { cols: number; rows: number } | null = null;
  /** The pane has been measured at least once — until then `cols`/`rows` are
   *  the backend's spawn default, not this window's size. */
  private measured = false;
  /** Each remote host's PTY size, for building a mirror before its first frame. */
  private hostGeo = new Map<number, { cols: number; rows: number }>();
  /** Told this window's pane size whenever it changes (`remoteHosts.ts` passes
   *  it on to the hosts whose geometry this Mulpex drives). */
  onGeometry: ((cols: number, rows: number) => void) | null = null;

  constructor() {
    setResubscribe((h, id) => {
      const e = this.entry(h, id);
      if (e?.slot) this.streamMirror(e);
    });
  }

  /** This page holds no pane yet. Before any `create`. */
  async start(): Promise<void> {
    await panesReset(this.gen);
  }

  /** Adopt the geometry the backend spawned every PTY at, before any terminal is
   *  built. Called once from `bootstrap()`; after that `refit` owns the value and
   *  moves both sides together. */
  setGeometry(cols: number, rows: number): void {
    if (cols >= 1 && rows >= 1) {
      this.cols = cols;
      this.rows = rows;
    }
  }

  private entry(handle: number, id: number): Entry | null {
    return this.all.get(keyOf(handle, id))?.entry ?? null;
  }

  private active(): Entry | null {
    const e = this.activeKey ? this.all.get(this.activeKey)?.entry : null;
    return e?.opened ? e : null;
  }

  private *entries(): Generator<Entry> {
    for (const r of this.all.values()) if (r.entry) yield r.entry;
  }

  /** This window's pane size, as last measured. */
  geometry(): { cols: number; rows: number } | null {
    return this.measured ? { cols: this.cols, rows: this.rows } : null;
  }

  setHostGeo(slot: number, cols: number, rows: number): void {
    if (cols >= 1 && rows >= 1) this.hostGeo.set(slot, { cols, rows });
  }

  /** A remote desktop took the geometry: nobody is looking here, so no local
   *  pane stays (they cost this machine CPU to draw). `null`: it gave it back —
   *  build the one in front and size every PTY to it. */
  setLock(geo: { cols: number; rows: number } | null): void {
    this.lock = geo;
    if (geo) {
      this.cols = geo.cols;
      this.rows = geo.rows;
      for (const key of [...this.shown]) if (!this.all.get(key)?.entry?.slot) this.drop(key);
    } else if (this.activeKey) {
      this.show(this.activeKey);
      this.place();
      this.refit(true);
      if (keyboardFree()) this.refocus();
    }
  }

  /** Row (handle, id) mounted at `container`. It gets its xterm when shown.
   *  `kind` gates only the Shift+Enter carve-out and the scrollback length below —
   *  everything else is one code path for all kinds, deliberately (the
   *  DOM-renderer / no-WebGL rule that makes RTL work is not a Claude-specific
   *  concern). */
  create(handle: number, id: number, container: HTMLElement, kind: SessionKind = "claude"): void {
    const key = keyOf(handle, id);
    if (this.all.has(key)) return;
    container.classList.add("away");
    this.all.set(key, { handle, id, container, kind, exited: false, entry: null, hold: WARM_MS, letGo: 0 });
    if (key !== this.activeKey) return;
    // Focused before it was mounted. Without its xterm there was nothing to give
    // the keyboard to, and typing went nowhere until the row was clicked.
    this.show(key);
    this.place();
    this.refit();
    if (keyboardFree()) this.refocus();
  }

  /** An xterm for `row`, bound to its stream but not in the page. */
  private build(row: Row): Entry {
    const { handle, id, kind } = row;
    const slot = slotOf(handle);
    // Its first frame (`snap`) sets the exact size before a single byte is
    // written. Bytes rendered at a size the PTY never had are not a transient
    // glitch that the next frame repairs: Claude Code draws on the ALT SCREEN and
    // repaints it DIFFERENTIALLY (it skips unchanged rows with CUD rather than
    // redrawing them), so any row the emulator gets wrong stays wrong until
    // claude happens to write to that row again — which for a blank row is never.
    // Measured (scratchpad harness, real claude on a PTY, replayed through this
    // exact xterm build): a stream rendered for 120x32 fed to an 80x24 emulator
    // and then resized leaves permanent debris. A resize while the two agree
    // is fully self-healing (claude repaints everything on SIGWINCH).
    const geo = (slot ? this.hostGeo.get(slot) : null) ?? { cols: this.cols, rows: this.rows };
    const term = new Terminal({
      cols: geo.cols,
      rows: geo.rows,
      // A full pane costs ~26 MB at 120 columns (measured).
      scrollback: isAgent(kind) ? 10000 : 3000,
      macOptionIsMeta: true,
      allowProposedApi: true,
      fontFamily: FONT_FAMILY,
      fontSize: FONT_SIZE,
      lineHeight: LINE_HEIGHT,
      theme: THEME,
      cursorBlink: !row.exited,
      disableStdin: row.exited,
      // Links a program prints as links (OSC 8). xterm's own handler asks with
      // `window.confirm`, which a Tauri page does not have: a click did nothing.
      linkHandler: {
        activate: (_e, uri) => {
          if (/^https?:/i.test(uri)) openUrl(uri).catch(() => {});
        },
      },
    });
    acceptSnapshots(term);
    let setReady!: (partial: boolean) => void;
    const ready = new Promise<boolean>((r) => (setReady = r));
    const entry: Entry = {
      row, term, fit: new FitAddon(), slot, opened: false, gone: false, gen: 0,
      cut: new StreamCut(), notes: 0, answers: false, live: false, ready, setReady, until: undefined,
    };
    term.loadAddon(entry.fit);

    // xterm encodes all keys → PTY bytes; forward them raw. What it sends by
    // itself (an answer to a question the program asked its terminal, a focus
    // report) is not typing, and must reach the program once, from one xterm.
    let typed = false;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (term as any)._core.coreService.onUserInput(() => (typed = true));
    term.onData((data) => {
      const byUser = typed;
      typed = false;
      if (!byUser) {
        // A mirror's host answers for it, in its own window.
        if (slot && !/^\x1b\[[IO]$/.test(data)) return;
        if (!slot && !entry.answers) return;
      }
      void sendBytes(handle, id, encoder.encode(data));
    });
    row.entry = entry;
    if (slot) this.streamMirror(entry);
    else this.stream(entry);
    return entry;
  }

  /** Put `e`'s xterm in the page, with what only a visible one needs. */
  private open(e: Entry): void {
    clearTimeout(e.until);
    if (e.opened) return;
    e.opened = true;
    const { term, slot } = e;
    const { handle, id, kind, container } = e.row;
    term.loadAddon(
      new WebLinksAddon((_e, uri) => {
        openUrl(uri).catch(() => {});
      }),
    );
    openShared(term, container);
    quietSelection(term);
    // The one carve-out: Shift+Enter (and Option+Enter) insert a newline instead
    // of submitting. We send ESC+CR — meta-Return, what `/terminal-setup` installs
    // for VS Code / Terminal.app / Alacritty (a bare \n also works, but this is the
    // sequence Claude documents). The two bytes cross the IPC in one write, which
    // matters: split across reads, the ESC is consumed alone and the CR submits.
    //
    // `preventDefault()` is load-bearing. Returning false makes xterm bail out of
    // `_keyDown` *before* it sets `_keyDownHandled`, and it never calls
    // preventDefault itself on that path — so the browser goes on to fire
    // `keypress`, and xterm's `_keyPress` (which only short-circuits on
    // `_keyDownHandled`) turns charCode 13 into a `\r` and submits the message.
    // That extra `\r` was the actual bug: our newline byte arrived, and Claude
    // then got a submit right behind it. Cancelling the event suppresses the
    // keypress entirely; the `keypress` arm below is a second line of defence.
    //
    // Claude sessions only. In a shell, Shift+Enter has no "insert a newline in
    // my multi-line composer" meaning to rescue — ESC+CR there is meta-Return,
    // which bash/zsh bind to something else entirely.
    const isNewlineKey = (e: KeyboardEvent): boolean =>
      e.key === "Enter" && (e.shiftKey || e.altKey);
    //
    // On Linux every kind gets a handler as well: a Super chord is a Mulpex
    // shortcut there (lib/linuxKeys.ts), never input, so xterm must not encode it.
    // Ctrl+V in a remote claude: Claude Code would read the clipboard of the
    // machine IT runs on. The image on this Mac's clipboard goes there first
    // and its path is pasted; with no image, the Ctrl+V goes through as is.
    // Both agents: codex reads its own machine's clipboard on Ctrl+V too, and
    // takes ESC+CR as a newline in its composer (measured, codex 0.149.1). A
    // row keeps its pane when ⌘⌥S swaps its agent, so this is by agent-ness.
    const agent = isAgent(kind);
    const isImagePaste = (e: KeyboardEvent): boolean =>
      slot > 0 && agent && e.ctrlKey && !e.metaKey && !e.altKey && e.code === "KeyV";
    if (agent || IS_LINUX) {
      term.attachCustomKeyEventHandler((e) => {
        if (IS_LINUX && isSuper(e)) return false;
        if (!agent) return true;
        if (isImagePaste(e)) {
          if (e.type === "keydown") {
            e.preventDefault();
            hostClipboardImage(slot)
              .then((path) => sendBytes(handle, id, path ? pastePaths([path]) : new Uint8Array([0x16])))
              .catch(() => sendBytes(handle, id, new Uint8Array([0x16])));
          }
          return false;
        }
        if (e.type === "keydown" && isNewlineKey(e)) {
          e.preventDefault();
          e.stopPropagation();
          void sendBytes(handle, id, new Uint8Array([0x1b, 0x0d]));
          return false;
        }
        if (e.type === "keypress" && isNewlineKey(e)) return false;
        return true;
      });
    }
  }

  /** Row `key` is on screen: give it an xterm if it has none, and drop the one
   *  shown longest ago beyond `LIVE_PANES`. */
  private show(key: string): void {
    const row = this.all.get(key);
    if (!row || (this.lock && !slotOf(row.handle))) return;
    this.shown = [key, ...this.shown.filter((k) => k !== key)];
    this.open(row.entry ?? this.build(row));
    for (const old of this.shown.slice(LIVE_PANES)) this.drop(old);
  }

  /** Exactly one pane on screen. The others are off to the side, where xterm
   *  sees it is not visible and stops drawing (`TerminalView.svelte`). */
  private place(): void {
    for (const key of this.shown) {
      const row = this.all.get(key);
      if (!row) continue;
      const away = key !== this.activeKey;
      if (!away && row.container.classList.contains("away")) row.entry?.term.refresh(0, row.entry.term.rows - 1);
      row.container.classList.toggle("away", away);
    }
  }

  /** Free row `key`'s xterm. A local one hands its screen over first, and stays
   *  if it is shown again before that is done. */
  private drop(key: string): void {
    this.shown = this.shown.filter((k) => k !== key);
    const row = this.all.get(key);
    const e = row?.entry;
    if (!row || !e) return;
    if (e.opened) {
      row.container.classList.add("away");
      // The program hears it lost the focus while there is someone to say so.
      e.term.blur();
    }
    if (e.slot || !e.live) return this.free(e, null);
    void this.screen(e, e.term.options.scrollback ?? 0).then((s) => {
      if (e.gone || this.shown.includes(key)) return;
      this.free(e, s);
    });
  }

  private free(e: Entry, screen: PaneScreen | null): void {
    if (e.gone) return;
    e.gone = true;
    clearTimeout(e.until);
    const { handle, id, container } = e.row;
    if (e.slot) {
      mirrorClosed(handle, id);
      void invoke("host_detach", { host: e.slot, projectHandle: handle, id }).catch(() => {});
    } else {
      void detachSession(handle, id, e.gen, screen).catch(() => {});
    }
    // A reader waiting for a pane that is going away gets what there is.
    e.setReady(false);
    if (e.row.entry === e) e.row.entry = null;
    e.row.letGo = Date.now();
    e.term.dispose();
    if (e.opened) container.replaceChildren();
  }

  /** What `e` shows now, serialized at an exact stream offset: taken before an
   *  empty write that xterm processes in order, so by its callback every byte up
   *  to the offset is on screen. */
  private screen(e: Entry, scrollback: number): Promise<PaneScreen | null> {
    const offset = e.cut.safe;
    const notes = e.notes;
    return new Promise((resolve) => {
      e.term.write("", () => {
        if (e.gone) return resolve(null);
        try {
          resolve({ data: serializePane(e.term, scrollback), offset, cols: e.term.cols, rows: e.term.rows, notes });
        } catch (err) {
          console.error("pane not serialized:", err);
          resolve(null);
        }
      });
    });
  }

  /** Row (handle, id)'s xterm once it shows everything printed so far — the one
   *  in the page, or one built for the occasion and kept a few seconds. Null: no
   *  such row, or a remote one that is not open here. */
  private async read(handle: number, id: number): Promise<Entry | null> {
    const row = this.all.get(keyOf(handle, id));
    if (!row) return null;
    if (!row.entry && slotOf(handle)) return null;
    const e = row.entry ?? this.build(row);
    const partial = await e.ready;
    if (partial && !e.opened) await new Promise((r) => setTimeout(r, REDRAW_MS));
    this.keepWarm(e);
    return e.gone ? null : e;
  }

  private keepWarm(e: Entry): void {
    clearTimeout(e.until);
    if (e.opened || e.gone) return;
    e.until = setTimeout(() => {
      if (!e.opened) this.drop(keyOf(e.row.handle, e.row.id));
    }, e.row.hold);
  }

  /** The backend asks for a dormant row's screen again: the ring is about to roll
   *  past the one it keeps, or the program asked its terminal something. */
  refresh(handle: number, id: number): void {
    const key = keyOf(handle, id);
    const row = this.all.get(key);
    if (!row || row.entry || this.refreshQueue.includes(key)) return;
    row.hold = Date.now() - row.letGo < WARM_MS ? Math.min(row.hold * 2, WARM_MAX_MS) : WARM_MS;
    this.refreshQueue.push(key);
    void this.pumpRefresh();
  }

  private async pumpRefresh(): Promise<void> {
    if (this.refreshing >= REFRESH_AT_ONCE) return;
    this.refreshing++;
    try {
      for (let key = this.refreshQueue.shift(); key; key = this.refreshQueue.shift()) {
        const row = this.all.get(key);
        if (row) await this.read(row.handle, row.id);
      }
    } finally {
      this.refreshing--;
    }
  }

  /** (handle, id)'s screen for a remote desktop starting to mirror it
   *  (`remote/desktop.rs`). */
  async serialize(handle: number, id: number): Promise<PaneScreen | null> {
    if (slotOf(handle)) return null;
    const e = await this.read(handle, id);
    return e && this.screen(e, SNAPSHOT_SCROLLBACK);
  }

  /** Bind a mirror to its host: its screen there, then every byte and resize
   *  after it, in the order they happened (`remote/desktop.rs`). */
  private streamMirror(entry: Entry): void {
    const { term, slot } = entry;
    const { handle, id } = entry.row;
    const gen = ++this.gen;
    entry.gen = gen;
    const channel = new Channel<MirrorFrame>();
    // A resize reflows the scrollback, and xterm can leave the view
    // scrolled up afterwards; a mirror that was following the bottom keeps
    // following it. Queued behind the writes, so it runs in stream order.
    const resize = (cols: number, rows: number) =>
      term.write("", () => {
        if (term.cols === cols && term.rows === rows) return;
        const buf = term.buffer.active;
        const atBottom = buf.viewportY >= buf.baseY;
        term.resize(cols, rows);
        if (atBottom) term.scrollToBottom();
      });
    const at = (f: { at: number | null }) => {
      if (typeof f.at === "number") mirrorAt(handle, id, f.at);
    };
    channel.onmessage = (f) => {
      if (entry.gone || entry.gen !== gen) return;
      if (f.t === "snap") {
        term.reset();
        if (term.cols !== f.cols || term.rows !== f.rows) term.resize(f.cols, f.rows);
        term.write(b64ToBytes(f.d), () => {
          term.scrollToBottom();
          entry.live = true;
          entry.setReady(f.partial);
        });
        at(f);
      } else if (f.t === "o") {
        term.write(b64ToBytes(f.d));
        at(f);
      } else if (f.t === "r") {
        resize(f.cols, f.rows);
      } else if (f.t === "ia") {
        inputAnswered(handle, id, f);
      }
    };
    mirrorOpened(handle, id);
    void invoke("host_attach", { host: slot, projectHandle: handle, id, channel });
  }

  /** An exited terminal stays visible and scrollable but stops accepting input. */
  setExited(handle: number, id: number, exited: boolean): void {
    const row = this.all.get(keyOf(handle, id));
    if (!row) return;
    row.exited = exited;
    if (row.entry && row.entry.term.options.disableStdin !== exited) {
      row.entry.term.options.disableStdin = exited;
      row.entry.term.options.cursorBlink = !exited;
    }
  }

  /** Rebind (handle, id) to the process that replaced it (⌘⇧R restart): wipe the
   *  pane and hand the backend a fresh `Channel`, since the old session — and the
   *  channel it was streaming into — is gone. A row with no xterm has nothing to
   *  rebind.
   *
   *  The xterm itself is deliberately kept rather than rebuilt: it is already at
   *  the one shared geometry the new PTY spawned at (see `build`). `reset()` is
   *  what makes the wipe safe: the dead claude was drawing on the alt screen and
   *  left the pane mid-frame, and the resumed one repaints from scratch. */
  reattach(handle: number, id: number): void {
    const e = this.entry(handle, id);
    forgetTyping(handle, id);
    if (!e || e.slot) return;
    e.term.reset();
    this.stream(e);
  }

  /** Bind a local pane to its PTY's stream. Output arrives base64-chunked; a
   *  message that starts with `{` (which base64 never does) is a control frame
   *  from `pty.rs::compose`, which rebuilds the pane first: `snap` resets the
   *  xterm to a size, paints a kept screen and says which stream offset it shows;
   *  `r` resizes it at exactly that point in the stream, the way the PTY did
   *  (docs/rendering.md: bytes drawn for one size must never reach an xterm of
   *  another); `q` lets it answer the program from there on; `live` ends the
   *  catch-up. */
  private stream(e: Entry): void {
    const { term } = e;
    const { handle, id } = e.row;
    const gen = ++this.gen;
    e.gen = gen;
    e.answers = false;
    e.notes = 0;
    e.cut.reset(0);
    const channel = new Channel<string>();
    channel.onmessage = (chunk) => {
      if (e.gone || e.gen !== gen) return;
      if (chunk.charCodeAt(0) !== 123) {
        const bytes = b64ToBytes(chunk);
        e.cut.feed(bytes);
        term.write(bytes);
        return;
      }
      const f = JSON.parse(chunk) as PaneFrame;
      if (f.t === "snap") {
        term.reset();
        if (term.cols !== f.cols || term.rows !== f.rows) term.resize(f.cols, f.rows);
        if (f.s) term.write(f.s);
        e.cut.reset(f.offset);
        e.notes = f.notes;
      } else if (f.t === "r") {
        term.write("", () => {
          if (term.cols !== f.cols || term.rows !== f.rows) term.resize(f.cols, f.rows);
        });
      } else if (f.t === "at") {
        e.cut.reset(f.offset);
      } else if (f.t === "n") {
        e.notes++;
        term.write(f.s);
      } else if (f.t === "q") {
        term.write("", () => (e.answers = true));
      } else if (f.t === "live") {
        term.write("", () => this.caughtUp(e, f.partial));
      }
    };
    void attachSession(handle, id, channel, gen);
  }

  private caughtUp(e: Entry, partial: boolean): void {
    if (e.gone) return;
    e.live = true;
    e.term.scrollToBottom();
    if (!this.lock && (e.term.cols !== this.cols || e.term.rows !== this.rows)) {
      // Its PTY never heard of this window's size.
      e.term.resize(this.cols, this.rows);
      void resizeTerminals(this.cols, this.rows);
    }
    // It was focused before the program's wish to hear about that was restored.
    if (e.opened && e.term.modes.sendFocusMode && e.term.textarea && document.activeElement === e.term.textarea) {
      void sendBytes(e.row.handle, e.row.id, encoder.encode("\x1b[I"));
    }
    e.setReady(partial);
  }

  /** Every local pane that has an xterm, serialized, for a restart that keeps the
   *  sessions running (`ptyd-snapshot`). The backend has the others' screens;
   *  remote mirrors belong to their hosts. */
  async snapshotAll(): Promise<PaneSnapshot[]> {
    const out: PaneSnapshot[] = [];
    for (const e of [...this.entries()]) {
      if (e.slot || !e.live) continue;
      const s = await this.screen(e, e.term.options.scrollback ?? 0);
      if (s) out.push({ projectHandle: e.row.handle, id: e.row.id, ...s });
    }
    return out;
  }

  dispose(handle: number, id: number): void {
    const key = keyOf(handle, id);
    const e = this.all.get(key)?.entry;
    this.shown = this.shown.filter((k) => k !== key);
    if (e) this.free(e, null);
    this.all.delete(key);
    forgetTyping(handle, id);
  }

  /** Dispose every terminal belonging to a project (on project close). */
  disposeProject(handle: number): void {
    for (const r of [...this.all.values()]) if (r.handle === handle) this.dispose(handle, r.id);
  }

  /** Show (handle, id) — exactly one terminal visible across ALL projects — and
   *  give it the keyboard. A key with no row (a project with no sessions) hides
   *  everything. */
  focus(handle: number, id: number): void {
    this.activeKey = keyOf(handle, id);
    this.show(this.activeKey);
    this.place();
    this.refit();
    this.active()?.term.focus();
  }

  /** Measure the visible terminal and bring every xterm + all backend PTYs to
   *  that one shared geometry. */
  refit(force = false): void {
    // A remote desktop drives the size: nothing here may resize a PTY.
    if (this.lock) return;
    const active = this.active();
    if (!active) return;
    const dims = active.fit.proposeDimensions();
    if (
      !dims ||
      !Number.isFinite(dims.cols) ||
      !Number.isFinite(dims.rows) ||
      dims.cols < 1 ||
      dims.rows < 1
    ) {
      return;
    }
    const first = !this.measured;
    this.measured = true;
    const changed = dims.cols !== this.cols || dims.rows !== this.rows || first;
    let resized = changed || force;
    this.cols = dims.cols;
    this.rows = dims.rows;
    for (const e of this.entries()) {
      // A mirror is sized by its host's stream, and one still catching up by its
      // own (`caughtUp` brings it here): the bytes it replays are of another size.
      if (e.slot || !e.live) continue;
      if (e.term.cols !== this.cols || e.term.rows !== this.rows) {
        e.term.resize(this.cols, this.rows);
        resized = true;
      }
    }
    // Every PTY of every project, background ones included: they share this one
    // geometry whether or not they have an xterm now.
    if (resized) void resizeTerminals(this.cols, this.rows);
    if (changed || force) this.onGeometry?.(this.cols, this.rows);
  }

  /** Whether (handle, id)'s input box is empty, holds a draft, or can't be
   *  found on screen — read the way its agent draws it, looked up now rather
   *  than at create (⌘⌥S swaps a row's agent under the same pane). A terminal
   *  has no box. See `promptbox.ts`. Takes a moment for a row with no xterm. */
  async promptBox(handle: number, id: number): Promise<PromptBox> {
    return (await this.promptBoxReport(handle, id)).box;
  }

  /** `promptBox`, with why and the screen it read — for a refusal the user
   *  can't explain from what they see (`promptbox.ts::promptBoxReport`). */
  async promptBoxReport(handle: number, id: number): Promise<PromptBoxReport> {
    const kind = get(projects).get(handle)?.sessions.find((s) => s.id === id)?.kind;
    const agent = agentOf(kind);
    if (!agent) return { box: "none", reason: `not an agent row (kind=${kind ?? "unknown"})`, dump: "" };
    const e = await this.read(handle, id);
    if (!e) return { box: "none", reason: "no terminal for this row in this window", dump: "" };
    const { buffer, rows, cols } = e.term;
    const box = readPromptBox(buffer.active, rows, cols, agent);
    return box === "none" ? promptBoxReport(buffer.active, rows, cols, agent) : { box, reason: box, dump: "" };
  }

  /** (handle, id)'s screen as plain text, one line per row. */
  async screenText(handle: number, id: number): Promise<string> {
    const e = await this.read(handle, id);
    if (!e) return "";
    const buf = e.term.buffer.active;
    const lines: string[] = [];
    for (let y = buf.baseY; y < buf.baseY + e.term.rows; y++) {
      lines.push(buf.getLine(y)?.translateToString(true) ?? "");
    }
    return lines.join("\n");
  }

  /** Whether (handle, id)'s program asked for application cursor keys
   *  (DECCKM), which changes the bytes an arrow key must send: `ESC O A`
   *  instead of `ESC [ A`. Remote Control's key bar sends what xterm would. */
  async appCursorKeys(handle: number, id: number): Promise<boolean> {
    return (await this.read(handle, id))?.term.modes.applicationCursorKeysMode ?? false;
  }

  /** (handle, id)'s current selection, colors and all, for a pin (⌘⇧P). The
   *  selection is cleared once taken, so the pane shows it went somewhere. */
  pinSelection(handle: number, id: number): PinRun[][] | null {
    const e = this.entry(handle, id);
    if (!e) return null;
    const lines = captureSelection(e.term, THEME);
    if (lines) e.term.clearSelection();
    return lines;
  }

  /** The selection as plain text, deselecting it (⌘⇧E's quote). */
  takeSelection(handle: number, id: number): string | null {
    const lines = this.pinSelection(handle, id);
    return lines && plainText(lines);
  }

  hasSelection(handle: number, id: number): boolean {
    return this.entry(handle, id)?.term.hasSelection() ?? false;
  }

  /** The focused terminal's selection as plain text, left selected — Linux
   *  Super+C, where no native Edit menu does it. */
  activeSelection(): string | null {
    const e = this.active();
    return e?.term.hasSelection() ? e.term.getSelection() : null;
  }

  /** Paste into the focused terminal as a real paste (bracketed when the app
   *  asked for it) — Linux Super+V. */
  pasteActive(text: string): void {
    this.active()?.term.paste(text);
  }

  /** Select the focused terminal's whole buffer — Linux Super+A. */
  selectAllActive(): void {
    this.active()?.term.selectAll();
  }

  /** Every pane's buffer as text, with its size and scroll position — the
   *  headless-test dump (`App.svelte`, `debug_dump`). A row with no xterm is
   *  read through a warm one, unless there are too many to be testing that. */
  async dumpAll(): Promise<{ key: string; text: string }[]> {
    const all = [...this.all.values()];
    const out = [];
    for (const r of all) {
      const e = r.entry?.live ? r.entry : all.length <= 20 ? await this.read(r.handle, r.id) : null;
      if (!e) continue;
      const b = e.term.buffer.active;
      const lines: string[] = [];
      for (let i = 0; i < b.length; i++) lines.push(b.getLine(i)?.translateToString(true) ?? "");
      const head = `cols=${e.term.cols} rows=${e.term.rows} viewportY=${b.viewportY} baseY=${b.baseY} slot=${e.slot} received=${e.cut.total} opened=${e.opened}`;
      out.push({ key: `${r.handle}-${r.id}`, text: `${head}\n${lines.join("\n")}` });
    }
    return out;
  }

  /** Headless testing: type into the focused pane exactly as a keyboard
   *  would — through xterm, so its `onData` handler sends it. */
  inputActive(text: string): void {
    this.active()?.term.input(text, true);
  }

  /** Re-focus the active terminal (after a dialog/menu action steals focus). */
  refocus(): void {
    this.active()?.term.focus();
  }
}

export const terminals = new TerminalManager();
