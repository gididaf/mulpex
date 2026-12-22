// Quotes for Explain (⌘⇧E with text selected): how a selection is cleaned up,
// and how quotes and a question become the one string the fork is asked. Kept
// free of Svelte and Tauri so `npm test` can run it.

export interface ExplainQuote {
  uid: string;
  text: string;
  /** The claude's pane, or an earlier answer in the Explain chat itself. */
  from: "terminal" | "answer";
}

/** Claude indents its replies by 2 columns. */
const MARGIN = 2;

/** A selection as a quote: no outer blank lines, no trailing spaces, and the
 *  shared left margin gone. When the selection starts mid-line its first line
 *  says nothing about the margin, so only claude's own is taken off the rest. */
export function cleanQuote(raw: string): string {
  const lines = raw.replace(/\r\n?/g, "\n").split("\n").map((l) => l.trimEnd());
  while (lines.length && !lines[0]) lines.shift();
  while (lines.length && !lines[lines.length - 1]) lines.pop();
  if (!lines.length) return "";
  const indent = (l: string) => l.length - l.trimStart().length;
  const least = (ls: string[]) => Math.min(...ls.filter(Boolean).map(indent));
  const cut = indent(lines[0]) > 0 ? least(lines) : Math.min(MARGIN, least(lines.slice(1)));
  return lines.map((l, i) => (i === 0 && indent(l) === 0 ? l : l.slice(cut))).join("\n");
}

/** What the fork is asked. Quotes alone mean "explain this". */
export function composeQuestion(quotes: ExplainQuote[], question: string): string {
  const q = question.trim();
  if (!quotes.length) return q;
  const blocks = quotes.map(({ from, text }) => {
    const src = from === "terminal" ? "the main conversation" : "your earlier answer in this side panel";
    return `<quote from="${src}">\n${text}\n</quote>`;
  });
  const ask = q || (quotes.length > 1 ? "Explain what I quoted, each quote in turn." : "Explain what I quoted.");
  return `I selected this text to show you what I am asking about:\n\n${blocks.join("\n\n")}\n\n${ask}`;
}
