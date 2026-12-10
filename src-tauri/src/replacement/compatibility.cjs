"use strict";
// Automated update check only. All request data is synthetic; no network fetch
// is forwarded. The real native CLI assembles a request through the live hook.
const fs = require("node:fs");
const expected = process.env.MULPEX_REPLACE_CHECK_EXPECTED;
const output = process.env.MULPEX_REPLACE_CHECK_OUTPUT;
if (!expected || !output) throw new Error("compatibility check configuration missing");
async function blockedFetch(input, init) {
  const request = input instanceof Request ? input : null;
  const url = new URL(request ? request.url : String(input));
  if (!/\/messages$/.test(url.pathname)) throw new Error("compatibility check egress blocked");
  try {
    const body = JSON.parse(init?.body ?? await request.clone().text());
    const text = typeof body.system === "string" ? body.system
      : (body.system ?? []).filter(x => x?.type === "text").map(x => x.text).join("\n");
    const headers = new Headers(init?.headers ?? request?.headers);
    const valid = text.includes(expected)
      && JSON.stringify(body.messages).includes("USER_ORIGINAL_COMPAT_20261118")
      && headers.get("x-api-key") === "compatibility-synthetic-key";
    if (!valid) process.exit(1);
    fs.writeFileSync(output, "verified\n", {mode:0o600, flag:"wx"});
    process.exit(87);
  } catch {
    process.exit(1);
  }
}
Object.defineProperty(globalThis, "fetch", {
  configurable:true,
  get() { return blockedFetch.bind(globalThis); },
});
