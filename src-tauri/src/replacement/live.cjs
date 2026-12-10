"use strict";

// Change system text at the final HTTP-dispatch boundary. No logging of auth,
// headers, prompts or replacement values is performed by this hook.
const fs = require("node:fs");

function install() {
  if (process.env.MULPEX_REPLACE_PROBE) {
    fs.writeFileSync(process.env.MULPEX_REPLACE_PROBE, "loaded\n", {
      mode: 0o600, flag: "wx",
    });
    process.exit(0);
  }
  // A plain Claude started by this instance's Bash tool inherits Bun options,
  // but is a different process and must not inherit replacement behavior.
  if (process.env.MULPEX_REPLACE_PID && process.env.MULPEX_REPLACE_PID !== String(process.pid)) return;
  const serialized = process.env.MULPEX_REPLACE_RULES;
  if (!serialized) return;
  const replacements = JSON.parse(serialized);
  if (!Array.isArray(replacements) || !replacements.length
      || replacements.some(pair => !Array.isArray(pair) || pair.length !== 2
        || typeof pair[0] !== "string" || !pair[0] || typeof pair[1] !== "string")) {
    throw new Error("claude --replace: invalid replacement configuration");
  }
  const originalFetch = globalThis.fetch;
  if (typeof originalFetch !== "function") {
    throw new Error("claude --replace: native fetch is unavailable");
  }

  async function replaceSystem(input, init) {
    const request = input instanceof Request ? input : null;
    const url = request ? request.url : String(input);
    const pathname = new URL(url).pathname;
    const method = String(init?.method ?? request?.method ?? "GET").toUpperCase();
    const modelEndpoint = /\/(?:messages|complete|completions)(?:\/|$)/.test(pathname)
      || /\/(?:invoke|invoke-with-response-stream)$/.test(pathname)
      || /:(?:rawPredict|streamRawPredict|generateContent|streamGenerateContent)$/.test(pathname);
    if (method !== "POST" || !modelEndpoint) {
      return originalFetch.call(this, input, init);
    }

    let body;
    try {
      let raw = init?.body;
      if (raw == null && request) raw = await request.clone().text();
      else if (raw != null && typeof raw !== "string") raw = await new Response(raw).text();
      body = JSON.parse(raw);
    } catch {
      throw new Error("claude --replace: could not read model request; request was not sent");
    }
    if (!body || !Object.hasOwn(body, "system")) {
      return originalFetch.call(this, input, init);
    }
    let changed = false;
    function replaceText(text) {
      const original = text;
      for (const [old, replacement] of replacements) {
        text = text.split(old).join(replacement);
      }
      changed ||= text !== original;
      return text;
    }
    if (typeof body.system === "string") {
      body.system = replaceText(body.system);
    } else if (Array.isArray(body.system)) {
      for (const block of body.system) {
        if (block?.type === "text" && typeof block.text === "string") {
          block.text = replaceText(block.text);
        }
      }
    }
    if (!changed) return originalFetch.call(this, input, init);
    const headers = new Headers(init?.headers ?? request?.headers);
    headers.delete("content-length");
    return originalFetch.call(this, input, {
      ...init, headers, body: JSON.stringify(body),
    });
  }

  // Keep Claude's cached-fetch identity check from selecting a different native
  // transport that would bypass our request transformation.
  Object.defineProperty(globalThis, "fetch", {
    configurable: false,
    get() { return replaceSystem.bind(globalThis); },
  });
}

install();
