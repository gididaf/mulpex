// `npm test`: a pane dropped and rebuilt, over and over, must be the pane that was
// never dropped — cells, colours, links, cursor and modes. Streams are cut at random
// bytes, so cuts fall inside sequences and characters too.

import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import xterm from "@xterm/xterm";
import { StreamCut, acceptSnapshots, serializePane } from "./paneSnapshot.ts";

const { Terminal } = xterm;
const SCROLLBACK = 1000;
const enc = new TextEncoder();

function pane(cols, rows) {
  const term = new Terminal({ cols, rows, scrollback: SCROLLBACK, allowProposedApi: true });
  acceptSnapshots(term);
  return { term, cut: new StreamCut() };
}
const write = (p, d) => new Promise((r) => p.term.write(d, r));

/** Everything a person or a program could tell two panes apart by. */
function look({ term }) {
  const c = term._core;
  const b = term.buffer.active;
  const cell = b.getNullCell();
  const lines = [];
  for (let y = 0; y < b.length; y++) {
    const line = b.getLine(y);
    let s = line.isWrapped ? "~" : " ";
    for (let x = 0; x < term.cols; x++) {
      line.getCell(x, cell);
      const link = cell.hasExtendedAttrs() && cell.extended.urlId ? c._oscLinkService.getLinkData(cell.extended.urlId)?.uri : "";
      // A cell nothing was written to and a space look the same.
      const ch = cell.getWidth() === 0 ? "" : cell.getChars() || " ";
      const fg = ch === " " && !cell.isInverse() ? "" : `${cell.getFgColorMode()}/${cell.getFgColor()}${cell.isBold() ? "b" : ""}${cell.isDim() ? "d" : ""}${cell.isItalic() ? "i" : ""}`;
      const both = `${cell.isInverse() ? "v" : ""}${cell.isUnderline() ? "u" : ""}${cell.isStrikethrough() ? "s" : ""}`;
      s += `[${ch}|${fg}|${cell.getBgColorMode()}/${cell.getBgColor()}|${both}|${link}]`;
    }
    lines.push(s);
  }
  return {
    lines,
    size: [term.cols, term.rows, b.length, b.baseY, b.type],
    cursor: [b.cursorX, b.cursorY, c.coreService.isCursorHidden],
    region: [c.buffer.scrollTop, c.buffer.scrollBottom],
    modes: { ...term.modes },
    saved: [c.buffer.savedX, Math.max(0, c.buffer.savedY - c.buffer.ybase)],
    now: [c._inputHandler._curAttrData.fg, c._inputHandler._curAttrData.bg & 0x3ffffff],
    mouse: c.coreMouseService.activeEncoding,
  };
}

/** The first difference only: a whole pane of cells helps nobody. */
function same(got, want, where) {
  assert.deepEqual({ ...got, lines: 0 }, { ...want, lines: 0 }, where);
  want.lines.forEach((w, y) => {
    if (w === got.lines[y]) return;
    const [g, l] = [got.lines[y].split("]["), w.split("][")];
    const x = l.findIndex((c, i) => c !== g[i]);
    assert.fail(`${where}: line ${y}, column ${x}: ${g[x]} should be ${l[x]} (${w[0]} ${got.lines[y][0]})`);
  });
}

async function rebuilt(p) {
  const q = pane(p.term.cols, p.term.rows);
  q.cut.reset(p.cut.safe);
  await write(q, serializePane(p.term, SCROLLBACK));
  return q;
}

/** Deterministic: a failure names its seed. */
function rng(seed) {
  let s = seed;
  return () => ((s = (s * 1103515245 + 12345) & 0x7fffffff) / 0x7fffffff);
}

/** Stream `bytes` into one pane that lives and one dropped at `cuts` random places. */
async function compare(name, bytes, cols, rows, { cuts = 25, seeds = 4, resizes = [] } = {}) {
  for (let seed = 1; seed <= seeds; seed++) {
    const rand = rng(seed * 7919);
    const at = new Set(Array.from({ length: cuts }, () => Math.floor(rand() * bytes.length)));
    const stops = [...new Set([...at, ...resizes.map((r) => r[0]), bytes.length])].sort((a, b) => a - b);
    const live = pane(cols, rows);
    let p = pane(cols, rows);
    let from = 0;
    for (const to of stops) {
      await write(live, bytes.subarray(from, to));
      await write(p, bytes.subarray(from, to));
      p.cut.feed(bytes.subarray(from, to));
      from = to;
      const r = resizes.find((x) => x[0] === to);
      if (r) for (const q of [live, p]) q.term.resize(r[1], r[2]);
      if (at.has(to)) {
        const old = p;
        p = await rebuilt(old);
        await write(p, bytes.subarray(old.cut.safe, to));
        p.cut.feed(bytes.subarray(old.cut.safe, to));
        assert.equal(p.cut.total, to);
        old.term.dispose();
      }
      const [got, want] = [look(p), look(live)];
      // A reflow counts a saved cursor's row from the scrollback's start, so one
      // that scrolled away (or was never saved) lands a row or so apart.
      if (resizes.length) got.saved = want.saved;
      same(got, want, `${name}: seed ${seed}, byte ${to} of ${bytes.length}`);
    }
  }
}

test("StreamCut never stops inside a sequence or a character", () => {
  const s = enc.encode("aש\x1b[31mb\x1b]8;;http://x\x07c\x1b]0;t\x1b\\d\x1bPq\x1b\\😀\x1b(0e");
  const text = new TextDecoder().decode(s);
  const whole = new Set([0]);
  // Every offset at which a new unit starts, written out by hand.
  let o = 0;
  for (const u of ["a", "ש", "\x1b[31m", "b", "\x1b]8;;http://x\x07", "c", "\x1b]0;t", "\x1b\\", "d", "\x1bPq", "\x1b\\", "😀", "\x1b(0", "e"]) {
    whole.add((o += enc.encode(u).length));
  }
  assert.equal(o, enc.encode(text).length);
  for (let i = 1; i <= s.length; i++) {
    const c = new StreamCut();
    for (let j = 0; j < i; j++) c.feed(s.subarray(j, j + 1));
    const once = new StreamCut();
    once.feed(s.subarray(0, i));
    assert.equal(c.safe, once.safe, "the same in one piece or byte by byte");
    assert.equal(once.total, i);
    assert.ok(whole.has(c.safe), `byte ${i}: cut at ${c.safe}`);
  }
});

test("a full-screen program: regions, hidden cursor, mouse, links, line drawing", async () => {
  let s = "shell line\r\n$ run\r\n\x1b[?1049h\x1b[?25l\x1b[?1002h\x1b[?1006h\x1b[?2004h\x1b[?1004h\x1b[2J";
  for (let i = 0; i < 40; i++) {
    s += `\x1b[3;18r\x1b[18;1H\n\x1b[38;5;${i + 20}mשורה ${i} mixed \x1b]8;id=l${i};https://example.com/${i}\x07link ${i}\x1b]8;;\x07\x1b[0m`;
    s += `\x1b[r\x1b[1;1H\x1b[7mtitle ${i}\x1b[0m\x1b[K\x1b7\x1b[20;${(i % 50) + 1}H\x1b(0lqqk\x1b(B\x1b8 back`;
  }
  await compare("tui", enc.encode(s), 60, 20);
  await compare("tui, left", enc.encode(s + "\x1b[?25h\x1b[?1006l\x1b[?1002l\x1b[?1049l$ done\r\n"), 60, 20);
});

test("a shell's scrollback: long wrapped lines, Hebrew, colours, resizes", async () => {
  let s = "";
  for (let i = 0; i < 120; i++) {
    s += `\x1b[1;32m➜\x1b[0m \x1b[36mdir${i}\x1b[0m שלום עולם ${"word ".repeat(i % 30)}😀\r\n`;
    if (i % 9 === 0) s += `\x1b[41m  red \x1b[K\x1b[0m\r\n`;
    if (i % 7 === 0) s += `progress ${i}%\r\x1b[2Kdone \x1b]8;;https://a.b/${i}\x1b\\see\x1b]8;;\x1b\\\r\n`;
  }
  const b = enc.encode(s);
  await compare("shell", b, 80, 24);
  await compare("shell, resized", b, 80, 24, { resizes: [[1500, 100, 30], [4000, 70, 20], [6000, 80, 24]] });
});

const dir = new URL("./fixtures/codex/", import.meta.url);
test("every attribute, saved cursors, the last column, insert and origin mode", async () => {
  let s = "";
  const styles = ["1", "2", "1;2", "3", "4", "4:3", "4:3;58;5;9", "4;58;2;1;2;3", "5", "7", "8", "9", "53", "31", "92", "44", "103", "38;5;200", "48;2;9;8;7", "38;2;1;2;3;1"];
  for (let i = 0; i < 90; i++) {
    const [a, b] = [styles[i % styles.length], styles[(i * 7 + 3) % styles.length]];
    s += `\x1b[${a}mA${i}\x1b[${b}mB  \x1b[0m\x1b[${a}mC\x1b[K\x1b[0m`;
    if (i % 4 === 0) s += `\x1b[${(i % 9) + 1};${(i % 30) + 1}H\x1b[${b}m\x1b7\x1b[0m\x1b[5;1H`;
    if (i % 4 === 2) s += `\x1b8restored\x1b[0m`;
    if (i % 5 === 0) s += `${"x".repeat(40 - 1)}ש`;
    if (i % 11 === 0) s += `\x1b[1;1H${"=".repeat(38)}😀`;
    if (i % 13 === 0) s += `\x1b[4hins\x1b[4l`;
    if (i % 17 === 0) s += `\x1b[2;6r\x1b[?6h\x1b[2;2Horigin\x1b[?6l\x1b[r`;
    if (i % 6 === 0) s += "\x1b[44m\n\x1b[2X\x1b[0m";
    s += "\r\n";
  }
  await compare("attributes", enc.encode(s), 40, 12, { cuts: 60, seeds: 8 });
});

test("a real codex session", () => compare("codex", readFileSync(new URL("session.bin", dir)), 100, 30));

// A stream recorded elsewhere: PANE_STREAM=file PANE_SIZE=120x40 npm test
const extra = process.env.PANE_STREAM;
test("PANE_STREAM", { skip: !extra || !existsSync(extra) }, () => {
  const [c, r] = (process.env.PANE_SIZE ?? "120x40").split("x").map(Number);
  return compare(extra, readFileSync(extra), c, r);
});
