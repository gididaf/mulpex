// A pane's screen as a string, for the panes that have no xterm (docs/rendering.md
// "Light panes"): serialized when its xterm is dropped, written into a new one when
// it is shown again, then the stream goes on from `offset`. For that to be exact:
//
// - the cut must not fall inside an escape sequence or a character, or the rest
//   of it is printed as text (`StreamCut`);
// - everything the stream after the cut relies on must be there: cells with all
//   their attributes, links, both cursors, modes (`serializePane`).
//
// xterm's own serialize addon (0.13) was used until 2026-12-29. It drops bold from
// text that follows dim text (it writes `1;22`), links, the hidden cursor, the
// scroll region, the saved cursor and the mouse encoding — harmless once, not in a
// pane rebuilt every time it is opened. The internals read here are xterm 5.5.0's;
// `paneSnapshot.test.mjs` compares rebuilt panes with ones that were never dropped.

import type { Terminal } from "@xterm/xterm";

/** Follows a byte stream and knows the last offset where nothing was left
 *  unfinished. An unfinished sequence has had no effect on the screen yet, so a
 *  screen serialized now is exactly the screen at `safe`. */
export class StreamCut {
  /** Offset after every byte seen. */
  total = 0;
  /** Where the sequence or character now unfinished starts, else `total`. */
  private start = -1;
  private state: "ground" | "esc" | "csi" | "string" | "osc" | "utf8" = "ground";
  /** Continuation bytes still missing in `utf8`. */
  private need = 0;

  /** The stream continues from `offset`, with nothing unfinished. */
  reset(offset: number): void {
    this.total = offset;
    this.state = "ground";
  }

  get safe(): number {
    return this.state === "ground" ? this.total : this.start;
  }

  feed(b: Uint8Array): void {
    for (let i = 0; i < b.length; i++) {
      const c = b[i];
      if (this.state === "utf8") {
        if ((c & 0xc0) === 0x80) {
          if (--this.need === 0) this.state = "ground";
          continue;
        }
        this.state = "ground"; // broken character: `c` starts afresh
      }
      if (c === 0x1b) {
        this.state = "esc";
        this.start = this.total + i;
      } else if (this.state === "ground") {
        if (c < 0xc2 || c > 0xf4) continue;
        this.state = "utf8";
        this.start = this.total + i;
        this.need = c >= 0xf0 ? 3 : c >= 0xe0 ? 2 : 1;
      } else if (c === 0x18 || c === 0x1a) {
        this.state = "ground"; // CAN, SUB
      } else if (this.state === "osc") {
        if (c === 0x07) this.state = "ground";
      } else if (this.state === "csi") {
        if (c >= 0x40 && c <= 0x7e) this.state = "ground";
      } else if (this.state === "esc") {
        if (c === 0x5b) this.state = "csi"; // [
        else if (c === 0x5d) this.state = "osc"; // ]
        else if (c === 0x50 || c === 0x58 || c === 0x5e || c === 0x5f) this.state = "string"; // P X ^ _
        else if (c >= 0x30 && c <= 0x7e) this.state = "ground";
      }
      // "string" ends only by ESC \ (above).
    }
    this.total += b.length;
  }
}

/** Mulpex's own OSC: which rows continue the row above (soft wraps), counted from
 *  the live screen's top. Copying and reflow need it, and no sequence sets it.
 *  Any other terminal ignores it. */
const WRAPPED_OSC = 7717;

// xterm's internals: a cell with its raw attributes, a line, the core.
/* eslint-disable @typescript-eslint/no-explicit-any */
type Cell = any;
const core = (term: Terminal): any => (term as any)._core;

/** Let `term` read back what `serializePane` wrote. Before anything is painted. */
export function acceptSnapshots(term: Terminal): void {
  term.parser.registerOscHandler(WRAPPED_OSC, (data) => {
    const buf = core(term).buffer;
    for (const run of data.split(",")) {
      const [from, n] = run.split("+").map(Number);
      for (let y = from; y < from + n; y++) {
        const line = buf.lines.get(buf.ybase + y);
        if (line) line.isWrapped = true;
      }
    }
    return true;
  });
}

function color(kind: 3 | 4 | 5, mode: number, c: number): string {
  if (mode === 0) return "";
  if (mode === 0x3000000) return `;${kind}8;2;${(c >> 16) & 255};${(c >> 8) & 255};${c & 255}`;
  if (mode === 0x2000000 || kind === 5) return `;${kind}8;5;${c}`;
  return c < 8 ? `;${kind}${c}` : `;${kind + 6}${c - 8}`;
}

/** The SGR that sets exactly `a`'s attributes, whatever was set before. */
function sgr(a: Cell): string {
  const underlined = a.fg & 0x10000000;
  const ext = a.hasExtendedAttrs() ? a.extended : null;
  return (
    "\x1b[0" +
    (a.isBold() ? ";1" : "") +
    (a.isDim() ? ";2" : "") +
    (a.isItalic() ? ";3" : "") +
    // A link's own dashes hide which underline the text had.
    (underlined ? (ext && !ext.urlId && ext.underlineStyle > 1 ? `;4:${ext.underlineStyle}` : ";4") : "") +
    (a.isBlink() ? ";5" : "") +
    (a.isInverse() ? ";7" : "") +
    (a.isInvisible() ? ";8" : "") +
    (a.isStrikethrough() ? ";9" : "") +
    (a.isOverline() ? ";53" : "") +
    color(3, a.getFgColorMode(), a.getFgColor()) +
    color(4, a.getBgColorMode(), a.getBgColor()) +
    (ext && ext.underlineColor & 0x3000000 ? color(5, a.getUnderlineColorMode(), a.getUnderlineColor()) : "") +
    "m"
  );
}

/** Rows `from`… of `buf`, painted from the top left of an empty screen. */
class Painter {
  private out: string[] = [];
  private fg = 0;
  private bg = 0;
  private ext = 0;
  private link = 0;
  private term: Terminal;
  private cell: Cell;

  constructor(term: Terminal) {
    this.term = term;
    this.cell = term.buffer.active.getNullCell();
  }

  /** Attributes only; `a` is a cell or xterm's current attributes. */
  style(a: Cell): void {
    const ext = a.hasExtendedAttrs() ? a.extended.ext : 0;
    if (a.fg === this.fg && a.bg === this.bg && ext === this.ext) return;
    this.fg = a.fg;
    this.bg = a.bg;
    this.ext = ext;
    this.out.push(sgr(a));
  }

  linkOf(a: Cell): void {
    const id: number = a.hasExtendedAttrs() ? a.extended.urlId : 0;
    if (id === this.link) return;
    const d = id ? core(this.term)._oscLinkService.getLinkData(id) : null;
    this.out.push(`\x1b]8;${d?.id ? `id=${d.id}` : ""};${d?.uri ?? ""}\x1b\\`);
    this.link = id;
  }

  plain(): void {
    if (this.link) this.out.push("\x1b]8;;\x1b\\");
    if (this.fg || this.bg || this.ext) this.out.push("\x1b[0m");
    this.fg = this.bg = this.ext = this.link = 0;
  }

  raw(s: string): void {
    this.out.push(s);
  }

  rows(buf: any, from: number): void {
    const cols = this.term.cols;
    const end = buf.ybase + this.term.rows;
    const wrapped: [number, number][] = [];
    for (let y = from; y < end; y++) {
      // A line fed while a background is set is filled with it.
      if (y > from) {
        this.plain();
        this.out.push("\r\n");
      }
      const line = buf.lines.get(y);
      if (!line) continue;
      if (line.isWrapped && y > from) {
        const last = wrapped[wrapped.length - 1];
        if (last && last[0] + last[1] === y - buf.ybase) last[1]++;
        else wrapped.push([y - buf.ybase, 1]);
      }
      this.line(line, Math.min(cols, line.length));
    }
    this.plain();
    if (wrapped.length) this.out.push(`\x1b]${WRAPPED_OSC};${wrapped.map((r) => r.join("+")).join(",")}\x07`);
  }

  private line(line: any, cols: number): void {
    const cell = this.cell;
    /** Columns nothing was written to, not yet stepped over. */
    let gap = 0;
    for (let x = 0; x < cols; x++) {
      line.loadCell(x, cell);
      const chars: string = cell.getChars();
      if (chars === "") {
        if (cell.getWidth() === 0) continue; // the right half of a wide one
        if (!(cell.bg & 0x3000000)) {
          gap++;
          continue;
        }
      }
      if (gap) this.out.push(`\x1b[${gap}C`);
      gap = 0;
      if (chars !== "") {
        this.style(cell);
        this.linkOf(cell);
        this.out.push(chars);
        continue;
      }
      // Erased with a background colour.
      const bg = cell.bg & 0x3ffffff;
      let n = 1;
      const next = this.term.buffer.active.getNullCell() as Cell;
      while (x + n < cols && line.loadCell(x + n, next).getChars() === "" && next.getWidth() === 1 && (next.bg & 0x3ffffff) === bg) n++;
      cell.fg = 0;
      cell.bg = bg;
      this.style(cell);
      this.out.push(`\x1b[${n}X`);
      gap = n;
      x += n - 1;
    }
  }

  toString(): string {
    return this.out.join("");
  }
}

/** The whole pane: at most `scrollback` lines above the screen. For a terminal
 *  of the same size that was just made or reset. */
export function serializePane(term: Terminal, scrollback: number): string {
  const c = core(term);
  const { normal, alt } = c.buffers;
  const buf = c.buffer;
  const p = new Painter(term);
  const goto = (x: number, y: number) => p.raw(`\x1b[${y + 1};${Math.min(x, term.cols - 1) + 1}H`);
  const save = (b: any) => {
    const a = b.savedCurAttrData;
    if (!b.savedX && !b.savedY && !a.fg && !a.bg) return; // never saved
    p.style(a);
    goto(b.savedX, Math.max(0, b.savedY - b.ybase));
    p.raw("\x1b7");
    p.plain();
  };

  p.rows(normal, Math.max(0, normal.ybase - scrollback));
  save(normal);
  if (buf === alt) {
    // 1047, not 1049: that one would save the cursor over the one just set.
    p.raw("\x1b[?1047h\x1b[H");
    p.rows(alt, 0);
    save(alt);
  }

  const m = term.modes;
  if (buf.scrollTop !== 0 || buf.scrollBottom !== term.rows - 1) p.raw(`\x1b[${buf.scrollTop + 1};${buf.scrollBottom + 1}r`);
  if (m.originMode) p.raw("\x1b[?6h");
  const y = buf.y - (m.originMode ? buf.scrollTop : 0);
  if (buf.x < term.cols) {
    goto(buf.x, y);
  } else {
    // Just past the last column: only writing there gets the cursor to it.
    const cell = term.buffer.active.getNullCell() as Cell;
    const line = buf.lines.get(buf.ybase + buf.y);
    let x = term.cols - 1;
    if (line.loadCell(x, cell).getWidth() === 0 && x > 0) line.loadCell(--x, cell);
    goto(x, y);
    p.style(cell);
    p.linkOf(cell);
    p.raw(cell.getChars() || " ");
  }
  const cur = c._inputHandler._curAttrData;
  p.linkOf(cur);
  p.style(cur);

  if (m.applicationCursorKeysMode) p.raw("\x1b[?1h");
  if (m.applicationKeypadMode) p.raw("\x1b[?66h");
  if (m.bracketedPasteMode) p.raw("\x1b[?2004h");
  if (m.insertMode) p.raw("\x1b[4h");
  if (m.reverseWraparoundMode) p.raw("\x1b[?45h");
  if (m.sendFocusMode) p.raw("\x1b[?1004h");
  if (!m.wraparoundMode) p.raw("\x1b[?7l");
  const mouse = { none: 0, x10: 9, vt200: 1000, drag: 1002, any: 1003 }[m.mouseTrackingMode];
  if (mouse) p.raw(`\x1b[?${mouse}h`);
  const enc = c.coreMouseService.activeEncoding;
  if (enc === "SGR") p.raw("\x1b[?1006h");
  else if (enc === "SGR_PIXELS") p.raw("\x1b[?1016h");
  // Line drawing left switched on: the letters after the cut are box corners.
  const sets = c._charsetService;
  if (sets._charsets[0]?.q === "─") p.raw("\x1b(0");
  if (sets._charsets[1]?.q === "─") p.raw("\x1b)0");
  if (sets.glevel === 1) p.raw("\x0e");
  if (c.coreService.isCursorHidden) p.raw("\x1b[?25l");
  return p.toString();
}
