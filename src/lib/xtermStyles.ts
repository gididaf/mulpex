// One stylesheet for every xterm on the page.
//
// xterm's DOM renderer gives each terminal two `<style>` elements of its own —
// ~100 rules, the same ones every time but for a class naming the terminal.
// WebKit re-reads every rule on the page whenever one is added, so opening
// terminals costs the square of how many there are: 300 of them took 60 s
// (docs/rendering.md "One stylesheet for all terminals"). Mulpex's terminals
// share one theme and font, so the first one's rules, aimed at any terminal,
// serve them all.
//
// The other terminals' own `<style>`s are made with a type that is not CSS, so
// the browser never reads them. xterm goes on writing to them, to no effect: a
// theme or font that differs per terminal, or changes while running, would need
// this undone.

import type { Terminal } from "@xterm/xterm";

const OWNER = /\.xterm-dom-renderer-owner-\d+/g;
const SHARED_ID = "xterm-shared-styles";

/** `term.open(container)`, using the shared stylesheet. */
export function openShared(term: Terminal, container: HTMLElement): void {
  if (!document.getElementById(SHARED_ID)) {
    term.open(container);
    const own = [...container.querySelectorAll<HTMLStyleElement>(".xterm-screen > style")];
    if (!own.length) return;
    const shared = document.createElement("style");
    shared.id = SHARED_ID;
    shared.textContent = own.map((s) => s.textContent).join("\n").replace(OWNER, ".xterm");
    document.head.appendChild(shared);
    for (const s of own) s.remove();
    return;
  }
  // xterm has no hook for this; `open` is synchronous, so the swap ends with it.
  const create = Document.prototype.createElement;
  document.createElement = ((tag: string, opts?: ElementCreationOptions) => {
    const el = create.call(document, tag, opts);
    if (tag === "style") (el as HTMLStyleElement).type = "text/plain";
    return el;
  }) as typeof document.createElement;
  try {
    term.open(container);
  } finally {
    delete (document as { createElement?: unknown }).createElement;
  }
}
