//! System Text Replacements (docs/system-replace.md), done in the daemon's
//! proxy (`live_token.rs`): a claude whose base URL carries `/r/<id>` gets rule
//! set `<id>` applied to the `system` text of every model request it sends.
//!
//! It used to be a Bun `--preload` hook in front of the native CLI. Claude Code
//! 2.1.346 is built without `BUN_OPTIONS` support ("this executable doesn't
//! include support for --compile-exec-argv and BUN_OPTIONS", measured
//! 2026-12-12), so a preload can never load again. An HTTP proxy does not care
//! how the CLI is built.
//!
//! A rule set is registered by the app at spawn (`register`) and kept for the
//! daemon's lifetime, so a claude keeps the rules it started with even after
//! the app saves new ones or restarts. Sets are tiny; nothing is ever removed.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

pub type Rules = Vec<(String, String)>;

static SETS: LazyLock<Mutex<HashMap<String, Rules>>> = LazyLock::new(Default::default);

/// Per rule (OLD, NEW): how many requests it changed, and when last (ms).
static HITS: LazyLock<Mutex<HashMap<(String, String), (u64, u64)>>> = LazyLock::new(Default::default);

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

/// Apply `rules` in order to one string; returns the indexes of rules that
/// changed something.
fn apply(text: &mut String, rules: &Rules, hit: &mut [bool]) {
    for (i, (old, new)) in rules.iter().enumerate() {
        if text.contains(old.as_str()) {
            *text = text.replace(old.as_str(), new);
            hit[i] = true;
        }
    }
}

/// What to do with a request body.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Send it as it came (no `system`, or nothing matched).
    Unchanged,
    /// Send this instead.
    Changed(Vec<u8>),
}

/// Rewrite the `system` field of a model request. A body that is not JSON is
/// refused (`Err`) rather than sent unchanged: the user asked for this text
/// not to go out as written, and we cannot tell whether it would.
pub fn rewrite(body: &[u8], rules: &Rules) -> Result<Outcome, String> {
    let mut v: Value = serde_json::from_slice(body)
        .map_err(|_| "System Text Replacements: could not read the model request; it was not sent".to_string())?;
    let mut hit = vec![false; rules.len()];
    match v.get_mut("system") {
        Some(Value::String(s)) => apply(s, rules, &mut hit),
        Some(Value::Array(blocks)) => {
            for b in blocks.iter_mut() {
                if b.get("type").and_then(Value::as_str) == Some("text") {
                    if let Some(Value::String(t)) = b.get_mut("text") {
                        apply(t, rules, &mut hit);
                    }
                }
            }
        }
        _ => return Ok(Outcome::Unchanged),
    }
    if !hit.iter().any(|h| *h) {
        return Ok(Outcome::Unchanged);
    }
    let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let mut hits = HITS.lock().unwrap();
    for (i, r) in rules.iter().enumerate() {
        if hit[i] {
            let e = hits.entry(r.clone()).or_default();
            e.0 += 1;
            e.1 = at;
        }
    }
    serde_json::to_vec(&v).map(Outcome::Changed).map_err(|e| e.to_string())
}

/// The `system_replace_stats` op: every rule that has changed a request since
/// the daemon started.
pub fn stats() -> Value {
    let hits = HITS.lock().unwrap();
    let rules: Vec<Value> = hits
        .iter()
        .map(|((old, new), (count, at))| json!({"old": old, "new": new, "changed": count, "at": at}))
        .collect();
    json!({ "rules": rules })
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
        let out = rewrite(body.to_string().as_bytes(), &rules).unwrap();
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
        assert_eq!(system_of(rewrite(body.as_bytes(), &r(&[("You are X. ", "")])).unwrap()), "Hello");
    }

    #[test]
    fn no_match_and_no_system_are_sent_as_is() {
        let rules = r(&[("ABSENT", "x")]);
        assert_eq!(rewrite(br#"{"system":"hi","messages":[]}"#, &rules).unwrap(), Outcome::Unchanged);
        assert_eq!(rewrite(br#"{"messages":[]}"#, &rules).unwrap(), Outcome::Unchanged);
    }

    #[test]
    fn unreadable_body_is_refused() {
        assert!(rewrite(b"\x1f\x8b gzip", &r(&[("a", "b")])).is_err());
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
    }
}
