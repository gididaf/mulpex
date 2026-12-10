"use strict";

// Loaded by the native CLI's Bun runtime before Claude's application code.
// Capture at fetch(), after request assembly, before any model HTTP dispatch.
const fs = require("node:fs");
const originalFetch = globalThis.fetch;
const outputPath = process.env.MULPEX_REPLACE_CAPTURE;
const exitCode = 86;

if (process.env.MULPEX_REPLACE_CAPTURE_PROBE) {
  fs.writeFileSync(process.env.MULPEX_REPLACE_CAPTURE_PROBE, "preload-ok\n", {
    mode: 0o600, flag: "wx",
  });
  process.exit(0);
}

if (!outputPath || typeof originalFetch !== "function") {
  process.stderr.write("claude-system: capture hook could not initialize\n");
  process.exit(1);
}

function modelEndpoint(url) {
  const path = new URL(url).pathname;
  return /\/(?:messages|complete|completions)(?:\/|$)/.test(path)
    || /\/(?:invoke|invoke-with-response-stream)$/.test(path)
    || /:(?:rawPredict|streamRawPredict|generateContent|streamGenerateContent)$/.test(path);
}

async function captureSystem(input, init) {
  const request = input instanceof Request ? input : null;
  const url = request ? request.url : String(input);
  if (!modelEndpoint(url)) {
    return originalFetch.call(this, input, init);
  }

  // Model endpoints are never forwarded, even if capture fails or the body
  // format changes in a future CLI version.
  try {
    const pathname = new URL(url).pathname;
    if (pathname.endsWith("/count_tokens")) {
      throw new Error("a token-count request preceded the main request; stopped without sending it");
    }
    let rawBody = init && init.body;
    if (rawBody == null && request) {
      rawBody = await request.clone().text();
    } else if (rawBody != null && typeof rawBody !== "string") {
      rawBody = await new Response(rawBody).text();
    }
    const body = JSON.parse(rawBody);
    if (!Object.hasOwn(body, "system")) {
      throw new Error("the model request has no system field");
    }
    fs.writeFileSync(outputPath, JSON.stringify(body.system, null, 2) + "\n", {
      encoding: "utf8", mode: 0o600, flag: "wx",
    });
    process.exit(exitCode);
  } catch (error) {
    process.stderr.write("claude-system: " + error.message + "\n");
    process.exit(1);
  }
}

// Claude's SDK caches the startup fetch identity. When fetch still has that
// identity, its transport wrapper dispatches through a separate native path.
// A fresh callable on each read keeps that optimization from bypassing capture.
Object.defineProperty(globalThis, "fetch", {
  configurable: false,
  get() { return captureSystem.bind(globalThis); },
});
