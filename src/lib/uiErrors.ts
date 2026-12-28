// Errors nothing caught, written to `<mulpex home>/diag/ui-errors.log`.
//
// An error in the middle of a Svelte page update leaves the parts it had not
// reached frozen for good: new panes stay black and only a reload helps. That
// used to leave no trace anywhere (docs/frontend.md "One bad render freezes the
// page"), so it is logged, and the page says so and offers the reload.

import { invoke } from "@tauri-apps/api/core";

/** Per page load: an error that repeats on every hub poll must not flood. */
const MAX_LOGGED = 200;
let logged = 0;

/** Svelte's own errors, which name their page: `https://svelte.dev/e/…`. */
const isRenderError = (text: string) => text.includes("svelte.dev/e/");

function report(kind: string, err: unknown, where = ""): void {
  const e = err as { message?: unknown; stack?: unknown } | null | undefined;
  const text = `${String(e?.message ?? err)}${where}`;
  // Not an error: the browser put a size notification off to the next frame.
  if (text.includes("ResizeObserver loop")) return;
  if (logged++ < MAX_LOGGED) {
    const stack = typeof e?.stack === "string" ? `\n${e.stack}` : "";
    void invoke("ui_error", { text: `${new Date().toISOString()} ${kind}: ${text}${stack}` }).catch(() => {});
  }
  if (isRenderError(text)) offerReload();
}

/** Plain DOM on purpose: Svelte may be the part that no longer draws. */
function offerReload(): void {
  if (document.getElementById("ui-frozen")) return;
  const bar = document.createElement("div");
  bar.id = "ui-frozen";
  bar.setAttribute("role", "alert");
  bar.append("Part of the window stopped updating. Reloading fixes it; your claudes keep running.");
  const reload = document.createElement("button");
  reload.textContent = "Reload";
  reload.onclick = () => location.reload();
  const close = document.createElement("button");
  close.textContent = "✕";
  close.setAttribute("aria-label", "Close");
  close.onclick = () => bar.remove();
  bar.append(reload, close);
  document.body.append(bar);
}

export function watchErrors(): void {
  window.addEventListener("error", (e) => report("error", e.error ?? e.message, e.filename ? ` (${e.filename}:${e.lineno}:${e.colno})` : ""));
  window.addEventListener("unhandledrejection", (e) => report("rejection", e.reason));
}
