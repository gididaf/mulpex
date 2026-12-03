// Explain's answers end with a ```for-claude block when the user decided
// something (`src-tauri/src/explain_prompt.md`). No imports, so `npm test`
// runs it under plain node.

/** An answer split at its ```for-claude block (`explain_prompt.md`): the
 *  Hebrew text to render, and the English prompt the "Send to claude" card
 *  offers. `pending` while the block is still streaming in. */
export interface SplitAnswer {
  body: string;
  prompt: string | null;
  pending: boolean;
}

const FENCE = /(^|\n)[ \t]*```+[ \t]*for-claude[ \t]*\n?/;

export function splitAnswer(text: string, streaming: boolean): SplitAnswer {
  const m = FENCE.exec(text);
  if (!m) {
    // A half-typed fence at the very end: hide it rather than flash "```for-c".
    const tail = /(^|\n)[ \t]*`{1,3}[a-z-]*$/.exec(text);
    if (streaming && tail && "```for-claude".startsWith(tail[0].trim())) {
      return { body: text.slice(0, tail.index), prompt: null, pending: true };
    }
    return { body: text, prompt: null, pending: false };
  }
  const body = text.slice(0, m.index).trimEnd();
  const rest = text.slice(m.index + m[0].length);
  const close = /(^|\n)[ \t]*```/.exec(rest);
  if (close) return { body, prompt: rest.slice(0, close.index).trim() || null, pending: false };
  if (streaming) return { body, prompt: null, pending: true };
  return { body, prompt: rest.trim() || null, pending: false };
}
