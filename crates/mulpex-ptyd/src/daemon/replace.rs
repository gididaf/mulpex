//! System Text Replacements (docs/system-replace.md), done in the daemon's
//! proxy (`live_token.rs`, `codex_proxy.rs`): an agent whose base URL carries
//! `/r/<id>` gets rule set `<id>` applied to the system text of every model
//! request it sends.
//!
//! Two dialects:
//! - **Claude** (Messages API): the `system` field — a string, or every
//!   `type: text` block.
//! - **Codex** (Responses API): `instructions`, plus every `role: developer`
//!   (or `system`) message in `input`. Codex 0.177 sends `instructions` empty and
//!   puts its whole base prompt in a developer message (measured 2026-12-16).
//!   The same shape rides a WebSocket frame (`response.create`).
//!
//! It used to be a Bun `--preload` hook in front of the native CLI. Claude Code
//! 2.1.346 is built without `BUN_OPTIONS` support ("this executable doesn't
//! include support for --compile-exec-argv and BUN_OPTIONS", measured
//! 2026-12-12), so a preload can never load again. An HTTP proxy does not care
//! how the CLI is built.
//!
//! A rule set is registered by the app at spawn (`register`) and kept for the
//! daemon's lifetime, so an agent keeps the rules it started with even after
//! the app saves new ones or restarts. Sets are tiny; nothing is ever removed.
//!
//! **Capture** (the proof): for a request that went through a rule set and
//! carries a chat's **whole** system prompt ([`main_prompt`]), the system text
//! as it was actually forwarded is kept — the last one per conversation, so
//! two rows never overwrite each other, in memory (`stats`, `sent`), and the
//! last one per agent in a file (`set_capture`). Only the system parts; never
//! the conversation. Follow-ups, title requests and subagents are rewritten
//! like everything else but not captured.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

pub type Rules = Vec<(String, String)>;

/// Which API shape a request is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dialect {
    Claude,
    Codex,
}

impl Dialect {
    pub fn word(self) -> &'static str {
        match self {
            Dialect::Claude => "claude",
            Dialect::Codex => "codex",
        }
    }
}

static SETS: LazyLock<Mutex<HashMap<String, Rules>>> = LazyLock::new(Default::default);

/// (agent, OLD, NEW) → (requests it changed, when last in ms).
type Hits = HashMap<(Dialect, String, String), (u64, u64)>;
static HITS: LazyLock<Mutex<Hits>> = LazyLock::new(Default::default);

/// The id of a rule set: a hash of its content, so the same rules always map
/// to the same id (and the same base URL).
pub fn id_of(rules: &Rules) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for (old, new) in rules {
        h.update((old.len() as u64).to_le_bytes());
        h.update(old.as_bytes());
        h.update((new.len() as u64).to_le_bytes());
        h.update(new.as_bytes());
    }
    h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect()
}

/// The `system_replace` op: `{"rules": [[old, new], …]}` → the set id.
pub fn register(v: &Value) -> Result<String, String> {
    let rules: Rules = serde_json::from_value(v.clone()).map_err(|e| format!("system replace rules: {e}"))?;
    if rules.is_empty() {
        return Err("system replace: no rules".into());
    }
    if rules.iter().any(|(old, _)| old.is_empty()) {
        return Err("system replace: OLD must not be empty".into());
    }
    let id = id_of(&rules);
    SETS.lock().unwrap().entry(id.clone()).or_insert(rules);
    Ok(id)
}

pub fn rules(id: &str) -> Option<Rules> {
    SETS.lock().unwrap().get(id).cloned()
}

/// Split an optional `/r/<id>` off the front of a (secret-stripped) path.
pub fn split_set(rest: &str) -> (Option<&str>, &str) {
    let Some(after) = rest.strip_prefix("/r/") else {
        return (None, rest);
    };
    let end = after.find(['/', '?']).unwrap_or(after.len());
    let id = &after[..end];
    if id.is_empty() {
        return (None, rest);
    }
    let tail = &after[end..];
    (Some(id), if tail.is_empty() { "/" } else { tail })
}

/// A request that carries a prompt: the Messages API (and token counting,
/// which must count what will be sent), plus the Bedrock/Vertex shapes.
pub fn model_endpoint(path: &str) -> bool {
    let path = path.split('?').next().unwrap_or(path);
    path.ends_with("/messages")
        || path.ends_with("/messages/count_tokens")
        || path.ends_with("/complete")
        || path.ends_with("/invoke")
        || path.ends_with("/invoke-with-response-stream")
        || path.ends_with(":rawPredict")
        || path.ends_with(":streamRawPredict")
}

/// A Codex request that carries a prompt: the Responses API, and its remote
/// compaction (which sends the same instructions).
pub fn codex_endpoint(path: &str) -> bool {
    let path = path.split('?').next().unwrap_or(path);
    path.ends_with("/responses") || path.ends_with("/responses/compact")
}

/// Apply `rules` in order to one string, marking the rules that changed it.
fn apply(text: &mut String, rules: &Rules, hit: &mut [bool]) {
    for (i, (old, new)) in rules.iter().enumerate() {
        if text.contains(old.as_str()) {
            *text = text.replace(old.as_str(), new);
            hit[i] = true;
        }
    }
}

/// Every system string of a request, mutable, in order.
fn system_texts_mut(v: &mut Value, d: Dialect) -> Vec<&mut String> {
    let mut out = Vec::new();
    match d {
        Dialect::Claude => match v.get_mut("system") {
            Some(Value::String(s)) => out.push(s),
            Some(Value::Array(blocks)) => {
                for b in blocks.iter_mut() {
                    if b.get("type").and_then(Value::as_str) == Some("text") {
                        if let Some(Value::String(t)) = b.get_mut("text") {
                            out.push(t);
                        }
                    }
                }
            }
            _ => {}
        },
        Dialect::Codex => {
            let Some(obj) = v.as_object_mut() else { return out };
            // `instructions` first, then `input` — split borrows of one map.
            let mut instructions = None;
            let mut input = None;
            for (k, val) in obj.iter_mut() {
                match k.as_str() {
                    "instructions" => instructions = Some(val),
                    "input" => input = Some(val),
                    _ => {}
                }
            }
            if let Some(Value::String(s)) = instructions {
                out.push(s);
            }
            if let Some(Value::Array(items)) = input {
                for it in items.iter_mut() {
                    let role = it.get("role").and_then(Value::as_str);
                    let is_msg = it.get("type").and_then(Value::as_str).is_none_or(|t| t == "message");
                    if !is_msg || !matches!(role, Some("developer" | "system")) {
                        continue;
                    }
                    match it.get_mut("content") {
                        Some(Value::String(s)) => out.push(s),
                        Some(Value::Array(parts)) => {
                            for p in parts.iter_mut() {
                                if matches!(p.get("type").and_then(Value::as_str), Some("input_text" | "text")) {
                                    if let Some(Value::String(t)) = p.get_mut("text") {
                                        out.push(t);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    out
}

/// The conversation a request belongs to, when the request is the **main chat's**
/// and carries its **whole** system prompt; `None` for everything else an agent
/// sends beside it. Without this the dialog showed a 48-character follow-up, or
/// the title request's prompt, as "the" system prompt.
///
/// Measured 2026-12-27 (docs/system-replace.md):
/// - **Codex 0.177.4** describes each request in `client_metadata`'s
///   `x-codex-turn-metadata` (JSON text; also a header, `header`): a title request
///   has `thread_source: "thread_title"`, a subagent `"subagent"` plus a
///   `subagent_kind`. A follow-up carries only what is new, sometimes with a
///   small developer message (`<command_sessions>…`), and a
///   `previous_response_id` — but so does the first real frame after a warm-up,
///   so the whole prompt is told by the tool list that comes with it.
/// - **Claude 2.1.358** always sends the whole `system`; a title request has no
///   tools, a subagent and a `claude -p` say so in the first system block.
///
/// A request with no such description (another version) counts as the main
/// chat's, under the empty name.
pub fn main_prompt(v: &Value, d: Dialect, header: Option<&str>) -> Option<String> {
    let nonempty = |v: &Value, k: &str| v.get(k).and_then(Value::as_array).is_some_and(|a| !a.is_empty());
    match d {
        Dialect::Claude => {
            // `max_tokens`: not a token count, which may hold any piece of a prompt.
            if v.get("max_tokens").is_none() || !nonempty(v, "tools") {
                return None;
            }
            let first = match v.get("system")? {
                Value::Array(b) => b.first().and_then(|b| b.get("text")).and_then(Value::as_str).unwrap_or(""),
                _ => "",
            };
            if first.starts_with("x-anthropic-billing-header")
                && (first.contains("cc_is_subagent=true") || first.contains("cc_entrypoint=sdk"))
            {
                return None;
            }
            let user = v.pointer("/metadata/user_id").and_then(Value::as_str).unwrap_or("");
            Some(match serde_json::from_str::<Value>(user) {
                Ok(u) => u.get("session_id").and_then(Value::as_str).unwrap_or("").to_string(),
                // The older shape: `user_<hash>_account_<uuid>_session_<uuid>`.
                Err(_) => user.rsplit_once("_session_").map_or("", |(_, s)| s).to_string(),
            })
        }
        Dialect::Codex => {
            // Older frames nest the request under `response`.
            let v = v.get("response").filter(|r| r.is_object()).unwrap_or(v);
            let instructions = v.get("instructions").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
            let tools = v.get("input").and_then(Value::as_array).is_some_and(|items| {
                items.iter().any(|i| i.get("type").and_then(Value::as_str) == Some("additional_tools"))
            });
            if !instructions && !tools && v.get("previous_response_id").is_some_and(|p| !p.is_null()) {
                return None;
            }
            let meta = v.pointer("/client_metadata/x-codex-turn-metadata").and_then(Value::as_str).or(header);
            let Some(m) = meta.and_then(|m| serde_json::from_str::<Value>(m).ok()) else {
                return Some(String::new());
            };
            let word = |k: &str| m.get(k).and_then(Value::as_str);
            if word("subagent_kind").is_some()
                || word("thread_source").is_some_and(|s| s == "thread_title" || s == "subagent")
                || word("request_kind").is_some_and(|k| k != "turn")
            {
                return None;
            }
            Some(word("thread_id").or(word("session_id")).unwrap_or("").to_string())
        }
    }
}

/// What to do with a request body.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Send it as it came (no system text, or nothing matched).
    Unchanged,
    /// Send this instead.
    Changed(Vec<u8>),
}

/// Rewrite the system text of a model request in place; the indexes of the
/// rules that changed something.
fn rewrite_value(v: &mut Value, rules: &Rules, d: Dialect) -> Vec<bool> {
    let mut hit = vec![false; rules.len()];
    for t in system_texts_mut(v, d) {
        apply(t, rules, &mut hit);
    }
    hit
}

fn count_hits(rules: &Rules, hit: &[bool], d: Dialect) {
    if !hit.iter().any(|h| *h) {
        return;
    }
    let at = now_ms();
    let mut hits = HITS.lock().unwrap();
    for (i, (old, new)) in rules.iter().enumerate() {
        if hit[i] {
            let e = hits.entry((d, old.clone(), new.clone())).or_default();
            e.0 += 1;
            e.1 = at;
        }
    }
}

/// Rewrite the system text of a model request. A body that is not JSON is
/// refused (`Err`) rather than sent unchanged: the user asked for this text
/// not to go out as written, and we cannot tell whether it would.
///
/// Whatever is sent (changed or not) is captured, when it is a [`main_prompt`].
pub fn rewrite(body: &[u8], rules: &Rules, d: Dialect) -> Result<Outcome, String> {
    rewrite_with(body, rules, d, None)
}

/// [`rewrite`], with the codex's `x-codex-turn-metadata` header.
pub fn rewrite_with(body: &[u8], rules: &Rules, d: Dialect, header: Option<&str>) -> Result<Outcome, String> {
    let mut v: Value = serde_json::from_slice(body)
        .map_err(|_| "System Text Replacements: could not read the model request; it was not sent".to_string())?;
    let before = system_parts(&mut v, d);
    let hit = rewrite_value(&mut v, rules, d);
    let changed = hit.iter().any(|h| *h);
    count_hits(rules, &hit, d);
    let out = if changed {
        let b = serde_json::to_vec(&v).map_err(|e| e.to_string())?;
        Outcome::Changed(b)
    } else {
        Outcome::Unchanged
    };
    // Captured from what will be sent: `v` IS the forwarded body (re-serialized
    // when changed, identical to `body` when not).
    if let Some(session) = main_prompt(&v, d, header) {
        store_capture(d, &session, before, system_parts(&mut v, d), rules, &hit, "http");
    }
    Ok(out)
}

/// A client→server WebSocket text frame from a codex. A `response.create`
/// carries the same fields as an HTTP body — at the top level, or (older
/// shapes) under `response`. Anything else passes untouched. `None` = send the
/// frame as it came.
pub fn rewrite_ws_frame(text: &str, rules: &Rules) -> Result<Option<String>, String> {
    let mut v: Value = serde_json::from_str(text)
        .map_err(|_| "System Text Replacements: could not read a model request frame; it was not sent".to_string())?;
    if v.get("type").and_then(Value::as_str) != Some("response.create") {
        return Ok(None);
    }
    let mut before = system_parts(&mut v, Dialect::Codex);
    if let Some(inner) = v.get_mut("response") {
        before.extend(system_parts(inner, Dialect::Codex));
    }
    let mut hit = rewrite_value(&mut v, rules, Dialect::Codex);
    if let Some(inner) = v.get_mut("response") {
        for (i, h) in rewrite_value(inner, rules, Dialect::Codex).into_iter().enumerate() {
            hit[i] |= h;
        }
    }
    count_hits(rules, &hit, Dialect::Codex);
    let changed = hit.iter().any(|h| *h);
    let out = if changed { Some(serde_json::to_string(&v).map_err(|e| e.to_string())?) } else { None };
    // The frame's system texts, top level then nested.
    let mut parts = system_parts(&mut v, Dialect::Codex);
    if let Some(inner) = v.get_mut("response") {
        parts.extend(system_parts(inner, Dialect::Codex));
    }
    if let Some(session) = main_prompt(&v, Dialect::Codex, None) {
        store_capture(Dialect::Codex, &session, before, parts, rules, &hit, "websocket");
    }
    Ok(out)
}

/// The non-empty system texts (Codex sends `instructions: ""` beside its
/// developer messages).
fn system_parts(v: &mut Value, d: Dialect) -> Vec<String> {
    system_texts_mut(v, d).into_iter().filter(|s| !s.is_empty()).map(|s| s.clone()).collect()
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

// ---- capture ----

/// Where captures go. The daemon writes `<home>/system-replace/sent-<agent>.json`;
/// the standalone `mulpex-ptyd codex` writes the one file `--capture` names
/// (or nowhere).
#[derive(Debug, Clone)]
pub enum CaptureTo {
    Dir(PathBuf),
    File(PathBuf),
}

static CAPTURE_TO: OnceLock<CaptureTo> = OnceLock::new();
/// (agent, conversation) → its last captured prompt.
static SENT: LazyLock<Mutex<HashMap<(Dialect, String), Value>>> = LazyLock::new(Default::default);
/// Conversations kept; past it the oldest capture goes. Each is up to ~100 KB.
const SENT_MAX: usize = 64;

pub fn set_capture(to: CaptureTo) {
    let _ = CAPTURE_TO.set(to);
}

/// `before` is the system text as the agent sent it, `parts` as it went on to
/// the server — the dialog diffs the two. The same blocks in the same order
/// (a rule changes text, never the blocks); a block a rule emptied is dropped
/// from `parts`, so the dialog joins each side as one text and diffs that.
fn store_capture(d: Dialect, session: &str, before: Vec<String>, parts: Vec<String>, rules: &Rules, hit: &[bool], via: &str) {
    // A codex's warm-up frame has no text yet.
    if before.is_empty() {
        return;
    }
    let rec = record(d, session, before, parts, rules, hit, via);
    let path = match CAPTURE_TO.get() {
        Some(CaptureTo::Dir(dir)) => Some(dir.join(format!("sent-{}.json", d.word()))),
        Some(CaptureTo::File(f)) => Some(f.clone()),
        None => None,
    };
    if let Some(path) = path {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Write-then-rename, so a reader never sees half a file.
        let tmp = path.with_extension("json.tmp");
        if let Ok(text) = serde_json::to_string_pretty(&rec) {
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }
    let mut sent = SENT.lock().unwrap();
    sent.insert((d, session.to_string()), rec);
    while sent.len() > SENT_MAX {
        let Some(oldest) = sent.iter().min_by_key(|(_, r)| r["at"].as_u64()).map(|(k, _)| k.clone()) else { break };
        sent.remove(&oldest);
    }
}

fn record(d: Dialect, session: &str, before: Vec<String>, parts: Vec<String>, rules: &Rules, hit: &[bool], via: &str) -> Value {
    let changed: Vec<Value> = rules
        .iter()
        .zip(hit)
        .filter(|(_, h)| **h)
        .map(|((old, new), _)| json!({"old": old, "new": new}))
        .collect();
    json!({
        "agent": d.word(),
        "session": session,
        "at": now_ms(),
        "via": via,
        "changed_by": changed,
        "before": before,
        "system": parts,
    })
}

/// What `rules` would do to a request's system text, without counting or
/// keeping it: the record a capture would hold, or `None` when this is not a
/// chat's whole prompt. For the app's "View system prompt" (`view.rs`).
pub fn preview(body: &[u8], rules: &Rules, d: Dialect, header: Option<&str>, via: &str) -> Option<Value> {
    let mut v: Value = serde_json::from_slice(body).ok()?;
    let session = main_prompt(&v, d, header)?;
    // Rules and texts live under `response` in the older frames.
    if d == Dialect::Codex && v.get("response").is_some_and(Value::is_object) {
        v = v["response"].take();
    }
    let before = system_parts(&mut v, d);
    if before.is_empty() {
        return None;
    }
    let hit = rewrite_value(&mut v, rules, d);
    Some(record(d, &session, before, system_parts(&mut v, d), rules, &hit, via))
}

/// The `system_replace_stats` op: every rule that has changed a request since
/// the daemon started (per agent), and the captures: `sessions` lists them
/// without their text (`sent` has it), `last` is each agent's newest in full, for
/// an app from before `sessions`. `codex: true` says this daemon understands
/// codex sets.
pub fn stats() -> Value {
    let hits = HITS.lock().unwrap();
    let rules: Vec<Value> = hits
        .iter()
        .map(|((d, old, new), (count, at))| json!({"agent": d.word(), "old": old, "new": new, "changed": count, "at": at}))
        .collect();
    let sent = SENT.lock().unwrap();
    let mut last = serde_json::Map::new();
    for d in [Dialect::Claude, Dialect::Codex] {
        if let Some((_, r)) = sent.iter().filter(|((k, _), _)| *k == d).max_by_key(|(_, r)| r["at"].as_u64()) {
            last.insert(d.word().to_string(), r.clone());
        }
    }
    let sessions: Vec<Value> = sent
        .values()
        .map(|r| json!({"agent": r["agent"], "session": r["session"], "at": r["at"], "via": r["via"], "changed_by": r["changed_by"]}))
        .collect();
    json!({ "rules": rules, "last": last, "sessions": sessions, "codex": true })
}

/// The `system_replace_sent` op: one conversation's capture, in full.
pub fn sent(agent: &str, session: &str) -> Option<Value> {
    let d = [Dialect::Claude, Dialect::Codex].into_iter().find(|d| d.word() == agent)?;
    SENT.lock().unwrap().get(&(d, session.to_string())).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(pairs: &[(&str, &str)]) -> Rules {
        pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    fn system_of(o: Outcome) -> Value {
        match o {
            Outcome::Changed(b) => serde_json::from_slice::<Value>(&b).unwrap()["system"].clone(),
            Outcome::Unchanged => panic!("expected a change"),
        }
    }

    #[test]
    fn ordered_literal_replacement_in_text_blocks() {
        // The same witness the Bun adapter's compatibility check used.
        let rules = r(&[("AA", "BB"), ("BB", "猫🙂"), ("DELETE", ""), (".*", "$&")]);
        let body = json!({
            "model": "m",
            "system": [
                {"type": "text", "text": "x-anthropic-billing-header"},
                {"type": "text", "text": "COMPAT_WITNESS: AA AA aa DELETE .*", "cache_control": {"type": "ephemeral"}},
                {"type": "image", "text": "AA"},
            ],
            "messages": [{"role": "user", "content": "AA"}],
        });
        let out = rewrite(body.to_string().as_bytes(), &rules, Dialect::Claude).unwrap();
        let Outcome::Changed(bytes) = out else { panic!() };
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["system"][1]["text"], "COMPAT_WITNESS: 猫🙂 猫🙂 aa  $&");
        assert_eq!(v["system"][1]["cache_control"]["type"], "ephemeral");
        assert_eq!(v["system"][2]["text"], "AA", "only text blocks change");
        assert_eq!(v["messages"][0]["content"], "AA", "messages never change");
    }

    #[test]
    fn a_string_system_changes_too() {
        let body = json!({"system": "You are X. Hello", "messages": []}).to_string();
        assert_eq!(system_of(rewrite(body.as_bytes(), &r(&[("You are X. ", "")]), Dialect::Claude).unwrap()), "Hello");
    }

    #[test]
    fn no_match_and_no_system_are_sent_as_is() {
        let rules = r(&[("ABSENT", "x")]);
        assert_eq!(rewrite(br#"{"system":"hi","messages":[]}"#, &rules, Dialect::Claude).unwrap(), Outcome::Unchanged);
        assert_eq!(rewrite(br#"{"messages":[]}"#, &rules, Dialect::Claude).unwrap(), Outcome::Unchanged);
    }

    #[test]
    fn unreadable_body_is_refused() {
        assert!(rewrite(b"\x1f\x8b gzip", &r(&[("a", "b")]), Dialect::Claude).is_err());
        assert!(rewrite(b"\x28\xb5\x2f\xfd zstd", &r(&[("a", "b")]), Dialect::Codex).is_err());
    }

    /// The shape Codex 0.177.4 sends (measured 2026-12-16): empty
    /// `instructions`, the base prompt as a developer message, the tool list
    /// as a developer `additional_tools` item, context and the prompt as user
    /// messages.
    fn codex_body() -> Value {
        json!({
            "model": "gpt",
            "instructions": "INSTR AA",
            "input": [
                {"type": "additional_tools", "role": "developer", "tools": [{"name": "exec", "description": "AA"}]},
                {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "You are Codex AA"}]},
                {"type": "message", "role": "developer", "content": "plain AA"},
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "user AA"}]},
                {"type": "function_call_output", "output": "AA"},
            ],
        })
    }

    #[test]
    fn codex_instructions_and_developer_messages_change_nothing_else() {
        let out = rewrite(codex_body().to_string().as_bytes(), &r(&[("AA", "ZZ")]), Dialect::Codex).unwrap();
        let Outcome::Changed(b) = out else { panic!() };
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["instructions"], "INSTR ZZ");
        assert_eq!(v["input"][1]["content"][0]["text"], "You are Codex ZZ");
        assert_eq!(v["input"][2]["content"], "plain ZZ");
        assert_eq!(v["input"][0]["tools"][0]["description"], "AA", "tool specs are not system text");
        assert_eq!(v["input"][3]["content"][0]["text"], "user AA", "user messages never change");
        assert_eq!(v["input"][4]["output"], "AA");
    }

    #[test]
    fn the_claude_dialect_ignores_codex_fields_and_vice_versa() {
        let rules = r(&[("AA", "ZZ")]);
        assert_eq!(rewrite(codex_body().to_string().as_bytes(), &rules, Dialect::Claude).unwrap(), Outcome::Unchanged);
        let claude = json!({"system": "AA", "messages": []}).to_string();
        assert_eq!(rewrite(claude.as_bytes(), &rules, Dialect::Codex).unwrap(), Outcome::Unchanged);
    }

    #[test]
    fn websocket_frames() {
        let rules = r(&[("AA", "ZZ")]);
        let mut f = codex_body();
        f["type"] = json!("response.create");
        let out = rewrite_ws_frame(&f.to_string(), &rules).unwrap().expect("changed");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["input"][1]["content"][0]["text"], "You are Codex ZZ");
        assert_eq!(v["input"][3]["content"][0]["text"], "user AA");
        // Nested under `response`.
        let nested = json!({"type": "response.create", "response": codex_body()});
        let v: Value = serde_json::from_str(&rewrite_ws_frame(&nested.to_string(), &rules).unwrap().unwrap()).unwrap();
        assert_eq!(v["response"]["instructions"], "INSTR ZZ");
        // Other frames and non-matches pass as they came.
        assert_eq!(rewrite_ws_frame(r#"{"type":"response.cancel"}"#, &rules).unwrap(), None);
        assert_eq!(rewrite_ws_frame(r#"{"type":"response.create","input":[]}"#, &rules).unwrap(), None);
        assert!(rewrite_ws_frame("not json", &rules).is_err());
    }

    fn claude_req(tag: &str, tools: Value) -> Value {
        json!({
            "max_tokens": 1, "tools": tools,
            "metadata": {"user_id": "{\"session_id\":\"s1\"}"},
            "system": [{"type": "text", "text": format!("x-anthropic-billing-header: cc_version=2; {tag}")}, {"type": "text", "text": "P"}],
        })
    }

    #[test]
    fn only_a_claudes_main_chat_is_captured() {
        let who = |v: &Value| main_prompt(v, Dialect::Claude, None);
        let tools = json!([{"name": "Bash"}]);
        assert_eq!(who(&claude_req("cc_entrypoint=cli;", tools.clone())), Some("s1".into()));
        assert_eq!(who(&claude_req("cc_entrypoint=cli;", json!([]))), None, "a title request has no tools");
        assert_eq!(who(&claude_req("cc_entrypoint=cli; cc_is_subagent=true;", tools.clone())), None);
        assert_eq!(who(&claude_req("cc_entrypoint=sdk-cli;", tools.clone())), None, "claude -p");
        let mut count = claude_req("cc_entrypoint=cli;", tools.clone());
        count.as_object_mut().unwrap().remove("max_tokens");
        assert_eq!(who(&count), None);
        let old = json!({"max_tokens": 1, "tools": tools, "system": "P", "metadata": {"user_id": "user_a_account_b_session_s2"}});
        assert_eq!(who(&old), Some("s2".into()));
    }

    fn codex_frame(meta: Value, prev: bool, full: bool) -> Value {
        let mut input = vec![json!({"type": "message", "role": "developer", "content": "<command_sessions>running 1</command_sessions>"})];
        if full {
            input.insert(0, json!({"type": "additional_tools", "role": "developer"}));
        }
        let mut v = json!({"type": "response.create", "input": input,
            "client_metadata": {"x-codex-turn-metadata": meta.to_string()}});
        if prev {
            v["previous_response_id"] = json!("resp_1");
        }
        v
    }

    #[test]
    fn only_a_codexs_main_prompt_is_captured() {
        let who = |v: &Value| main_prompt(v, Dialect::Codex, None);
        let main = json!({"thread_id": "t1", "session_id": "t1", "thread_source": "user", "request_kind": "turn"});
        assert_eq!(who(&codex_frame(main.clone(), false, true)), Some("t1".into()));
        assert_eq!(who(&codex_frame(main.clone(), true, true)), Some("t1".into()), "the first frame after a warm-up");
        assert_eq!(who(&codex_frame(main.clone(), true, false)), None, "a follow-up");
        let title = json!({"thread_id": "t2", "thread_source": "thread_title", "request_kind": "turn"});
        assert_eq!(who(&codex_frame(title, false, true)), None);
        let sub = json!({"thread_id": "t3", "session_id": "t1", "thread_source": "subagent", "subagent_kind": "thread_spawn"});
        assert_eq!(who(&codex_frame(sub, true, true)), None);
        assert_eq!(who(&codex_body()), Some(String::new()), "no description: taken as the main chat");
        assert_eq!(main_prompt(&codex_body(), Dialect::Codex, Some(&main.to_string())), Some("t1".into()));
    }

    #[test]
    fn a_preview_shows_both_sides_and_counts_nothing() {
        let rules = r(&[("PREVIEW-AA", "ZZ")]);
        let mut v = claude_req("cc_entrypoint=cli;", json!([{"name": "Bash"}]));
        v["system"][1]["text"] = json!("say PREVIEW-AA");
        let p = preview(v.to_string().as_bytes(), &rules, Dialect::Claude, None, "http").unwrap();
        assert_eq!((&p["before"][1], &p["system"][1]), (&json!("say PREVIEW-AA"), &json!("say ZZ")));
        assert_eq!(p["changed_by"][0]["old"], "PREVIEW-AA");
        assert!(!stats()["rules"].to_string().contains("PREVIEW-AA"));
        let same = preview(v.to_string().as_bytes(), &Vec::new(), Dialect::Claude, None, "http").unwrap();
        assert_eq!(same["before"], same["system"]);
    }

    #[test]
    fn set_id_is_content_addressed_and_split_off_the_path() {
        let id = register(&json!([["a", "b"]])).unwrap();
        assert_eq!(id, id_of(&r(&[("a", "b")])));
        assert_ne!(id, id_of(&r(&[("a", "c")])));
        assert_ne!(id_of(&r(&[("ab", "")])), id_of(&r(&[("a", "b")])));
        assert_eq!(rules(&id), Some(r(&[("a", "b")])));
        assert_eq!(split_set(&format!("/r/{id}/v1/messages?beta=true")), (Some(id.as_str()), "/v1/messages?beta=true"));
        assert_eq!(split_set("/v1/messages"), (None, "/v1/messages"));
        assert!(register(&json!([["", "b"]])).is_err());
        assert!(register(&json!([])).is_err());
    }

    #[test]
    fn model_endpoints() {
        assert!(model_endpoint("/v1/messages?beta=true"));
        assert!(model_endpoint("/v1/messages/count_tokens?beta=true"));
        assert!(!model_endpoint("/api/oauth/profile"));
        assert!(!model_endpoint("/v1/models"));
        assert!(codex_endpoint("/responses"));
        assert!(codex_endpoint("/responses/compact"));
        assert!(!codex_endpoint("/models?client_version=0.177.4"));
    }
}
