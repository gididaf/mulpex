// `npm test`: Explain's quotes (explainQuote.ts).

import { test } from "node:test";
import assert from "node:assert/strict";
import { cleanQuote, composeQuestion } from "./explainQuote.ts";

const q = (text, from = "terminal") => ({ uid: text, text, from });

test("outer blank lines, trailing spaces and the shared margin go", () => {
  assert.equal(cleanQuote("\n  def f():  \n      return 1\n\n"), "def f():\n    return 1");
});

test("a selection from mid-line loses only claude's margin on the rest", () => {
  assert.equal(cleanQuote("the end of it\n  next line\n      code"), "the end of it\nnext line\n    code");
  assert.equal(cleanQuote("one\ntwo"), "one\ntwo");
});

test("a single line, and nothing", () => {
  assert.equal(cleanQuote("   שלום world  "), "שלום world");
  assert.equal(cleanQuote("idempotent"), "idempotent");
  assert.equal(cleanQuote(" \n  \n"), "");
});

test("no quotes: just the question", () => {
  assert.equal(composeQuestion([], "  למה? "), "למה?");
});

test("every quote goes in full, with its source, before the question", () => {
  const s = composeQuestion([q("a\nb"), q("c", "answer")], "מה זה?");
  assert.match(s, /<quote from="the main conversation">\na\nb\n<\/quote>/);
  assert.match(s, /<quote from="your earlier answer in this side panel">\nc\n<\/quote>/);
  assert.ok(s.endsWith("\n\nמה זה?"));
});

test("a quote alone asks to explain it", () => {
  assert.ok(composeQuestion([q("a")], " ").endsWith("Explain what I quoted."));
});
