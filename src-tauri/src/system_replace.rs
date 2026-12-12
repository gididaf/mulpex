//! Mulpex ▸ System Text Replacements…: OLD → NEW rules applied to the system
//! text of every interactive `claude` this Mulpex starts. See
//! docs/system-replace.md.
//!
//! The daemon's proxy does the rewriting (`crates/mulpex-ptyd/src/daemon/replace.rs`):
//! a claude with rules gets `ANTHROPIC_BASE_URL=http://127.0.0.1:<port>/<secret>/r/<set>`.
//! It was a Bun preload hook before; Claude Code 2.1.346 is built without
//! `BUN_OPTIONS` support, so that can never load again. With the feature off,
//! not one argument or variable changes.
//!
//! Only interactive claudes get the rules (⌘T, restore, hub_spawn, ⌘⇧R, ⌘L) —
//! the hidden `-p` runs (explain, ⌘⇧D summary, handoff) do not.
//! A change applies on the next launch; running claudes keep what they started with.

use std::path::PathBuf;
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

/// One OLD → NEW pair. Literal and case-sensitive; an empty `new` deletes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    #[serde(default)]
    pub old: String,
    #[serde(default)]
    pub new: String,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

/// Saved as `<mulpex home>/system-replace.json` (the machine's own — on a remote
/// host's tab, the remote machine's).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// The master switch. Off (the default) = no replacements anywhere.
    #[serde(default)]
    pub enabled: bool,
    /// Applied in this order.
    #[serde(default)]
    pub rules: Vec<Rule>,
}

impl Settings {
    /// The pairs a claude launched now gets, in order. Empty unless switched on.
    pub fn pairs(&self) -> Vec<(String, String)> {
        if !self.enabled {
            return Vec::new();
        }
        self.rules
            .iter()
            .filter(|r| r.enabled && !r.old.is_empty())
            .map(|r| (r.old.clone(), r.new.clone()))
            .collect()
    }

    fn validate(&self) -> Result<(), String> {
        match self.rules.iter().position(|r| r.old.is_empty()) {
            Some(i) => Err(format!("rule {}: OLD must not be empty", i + 1)),
            None => Ok(()),
        }
    }
}

fn settings_path() -> PathBuf {
    mulpex_core::mulpex_home().join("system-replace.json")
}

static SETTINGS: RwLock<Option<Settings>> = RwLock::new(None);

/// The current settings (read from disk once, then kept in memory).
pub fn settings() -> Settings {
    if let Some(s) = SETTINGS.read().unwrap().as_ref() {
        return s.clone();
    }
    let s = std::fs::read_to_string(settings_path())
        .ok()
        .and_then(|t| serde_json::from_str::<Settings>(&t).ok())
        .unwrap_or_default();
    SETTINGS.write().unwrap().get_or_insert(s).clone()
}

/// Save new settings. Used from the next launch on.
pub fn set_settings(s: Settings) -> Result<Settings, String> {
    s.validate()?;
    let path = settings_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(&s).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("write {}: {e}", path.display()))?;
    *SETTINGS.write().unwrap() = Some(s.clone());
    Ok(s)
}

/// What an older daemon (one from before this feature moved into it) makes a
/// launch say. It keeps running across app updates, so only a real quit
/// replaces it.
pub const OLD_DAEMON: &str = "System Text Replacements need Mulpex's background process to restart. \
    Quit Mulpex fully (⌘Q, or Mulpex ▸ Quit) and open it again once — your claudes will be restored.";

/// The env an interactive claude spawn adds: `None` with the feature off (or no
/// ticked rule). An error refuses the launch — a claude never starts without
/// the rules the user asked for.
pub fn spawn_env() -> Result<Option<Vec<(String, String)>>, String> {
    let pairs = settings().pairs();
    if pairs.is_empty() {
        return Ok(None);
    }
    let r = crate::ptyd::system_replace(&pairs).map_err(|e| {
        if e.contains("unknown op") {
            OLD_DAEMON.to_string()
        } else {
            format!("System Text Replacements: {e}")
        }
    })?;
    let (Some(id), Some(port), Some(secret)) = (r["set"].as_str(), r["port"].as_u64(), r["secret"].as_str()) else {
        return Err(format!("System Text Replacements: unexpected daemon reply {r}"));
    };
    Ok(Some(env_for(port, secret, id, &crate::claude_bin::forwarded_env())))
}

fn env_for(port: u64, secret: &str, id: &str, forwarded: &[(String, String)]) -> Vec<(String, String)> {
    let mut env = vec![("ANTHROPIC_BASE_URL".to_string(), format!("http://127.0.0.1:{port}/{secret}/r/{id}"))];
    // A base URL that is not api.anthropic.com turns ToolSearch off; keep it as
    // it is against the real API unless the user chose (same as Live Token).
    if !forwarded.iter().any(|(k, _)| k == "ENABLE_TOOL_SEARCH") {
        env.push(("ENABLE_TOOL_SEARCH".to_string(), "true".to_string()));
    }
    env
}

/// One rule's use since the daemon started, for the dialog.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RuleStat {
    pub old: String,
    pub new: String,
    /// Requests this rule changed.
    pub changed: u64,
    /// When it last did (ms since the epoch).
    pub at: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Stats {
    /// Whether the running daemon does replacements at all (false = an older
    /// one: quit Mulpex once).
    pub supported: bool,
    pub rules: Vec<RuleStat>,
}

pub fn stats() -> Stats {
    match crate::ptyd::system_replace_stats() {
        Ok(v) => Stats {
            supported: true,
            rules: serde_json::from_value(v["rules"].clone()).unwrap_or_default(),
        },
        Err(_) => Stats { supported: false, rules: Vec::new() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(old: &str, new: &str, enabled: bool) -> Rule {
        Rule { old: old.into(), new: new.into(), enabled }
    }

    #[test]
    fn missing_file_fields_parse_as_off() {
        assert_eq!(serde_json::from_str::<Settings>("{}").unwrap(), Settings::default());
        let s: Settings = serde_json::from_str(r#"{"enabled":true,"rules":[{"old":"a"}]}"#).unwrap();
        assert_eq!(s.rules, vec![rule("a", "", true)]);
    }

    /// The coworker case: nothing configured, or configured and switched off,
    /// changes nothing about their `claude` (and asks the daemon nothing).
    #[test]
    fn off_adds_nothing() {
        assert!(Settings::default().pairs().is_empty());
        let s = Settings { enabled: false, rules: vec![rule("a", "b", true)] };
        assert!(s.pairs().is_empty());
    }

    #[test]
    fn enabled_rules_in_order_empty_new_kept() {
        let s = Settings {
            enabled: true,
            rules: vec![rule("a", "b", true), rule("skip", "x", false), rule("c\nd", "", true)],
        };
        let want: Vec<(String, String)> = vec![("a".into(), "b".into()), ("c\nd".into(), "".into())];
        assert_eq!(s.pairs(), want);
    }

    #[test]
    fn the_base_url_names_the_set_and_tool_search_stays_on() {
        let env = env_for(4242, "s3cr3t", "abc", &[]);
        assert_eq!(env[0], ("ANTHROPIC_BASE_URL".into(), "http://127.0.0.1:4242/s3cr3t/r/abc".into()));
        assert_eq!(env[1], ("ENABLE_TOOL_SEARCH".into(), "true".into()));
        let mine = env_for(1, "s", "i", &[("ENABLE_TOOL_SEARCH".into(), "false".into())]);
        assert_eq!(mine.len(), 1, "the user's own choice wins");
    }

    #[test]
    fn empty_old_is_refused() {
        let s = Settings { enabled: true, rules: vec![rule("a", "b", true), rule("", "x", false)] };
        assert_eq!(s.validate().unwrap_err(), "rule 2: OLD must not be empty");
    }
}
