//! Mulpex ▸ System Text Replacements…: OLD → NEW rules applied to the system
//! text of every interactive `claude` and `codex` this Mulpex starts — each
//! rule ticked per agent. See docs/system-replace.md.
//!
//! The daemon's proxy does the rewriting (`crates/mulpex-ptyd/src/daemon/replace.rs`):
//! a claude with rules gets `ANTHROPIC_BASE_URL=http://127.0.0.1:<port>/<secret>/r/<set>`.
//! It was a Bun preload hook before; Claude Code 2.1.346 is built without
//! `BUN_OPTIONS` support, so that can never load again. With the feature off,
//! not one argument or variable changes.
//!
//! Only interactive claudes get the rules (⌘T, restore, hub_spawn, ⌘⇧R, ⌘L) —
//! the hidden `-p` runs (explain, ⌘⇧D summary, handoff) do not. Likewise for a
//! codex: its interactive launches (`codex_args`), never a headless one. A codex
//! reaches the proxy through `-c openai_base_url=…/r/<set>/codex`.
//! A change applies on the next launch; running claudes keep what they started with.

use std::path::PathBuf;
use std::sync::RwLock;

use mulpex_core::agent::Agent;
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
    /// Applies to claudes. A rule saved before the ticks existed: yes.
    #[serde(default = "yes")]
    pub claude: bool,
    /// Applies to codexes. A rule saved before the ticks existed: no.
    #[serde(default)]
    pub codex: bool,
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
    /// The pairs an agent launched now gets, in order. Empty unless switched on.
    pub fn pairs(&self, agent: Agent) -> Vec<(String, String)> {
        if !self.enabled {
            return Vec::new();
        }
        self.rules
            .iter()
            .filter(|r| r.enabled && !r.old.is_empty())
            .filter(|r| match agent {
                Agent::Codex => r.codex,
                Agent::Claude => r.claude,
                // A local coder never gets them (docs/local-coder.md).
                Agent::Local => false,
            })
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
    let pairs = settings().pairs(Agent::Claude);
    if pairs.is_empty() {
        return Ok(None);
    }
    let (port, secret, id) = register(&pairs, Agent::Claude)?;
    Ok(Some(env_for(port, secret.as_str(), id.as_str(), &crate::claude_bin::forwarded_env())))
}

/// Register a rule set with the daemon: (port, secret, set id).
fn register(pairs: &[(String, String)], agent: Agent) -> Result<(u64, String, String), String> {
    let r = crate::ptyd::system_replace(pairs).map_err(|e| {
        if e.contains("unknown op") {
            OLD_DAEMON.to_string()
        } else {
            format!("System Text Replacements: {e}")
        }
    })?;
    // A daemon from before codex support would forward a codex's `/codex/…`
    // request (with its OpenAI login) to Anthropic: never start one there.
    if agent == Agent::Codex && r["codex"].as_bool() != Some(true) {
        return Err(OLD_DAEMON.to_string());
    }
    let (Some(id), Some(port), Some(secret)) = (r["set"].as_str(), r["port"].as_u64(), r["secret"].as_str()) else {
        return Err(format!("System Text Replacements: unexpected daemon reply {r}"));
    };
    Ok((port, secret.to_string(), id.to_string()))
}

/// The arguments an interactive codex spawn adds: `None` with the feature off
/// (or no rule ticked for Codex). An error refuses the launch: a codex never
/// starts without the rules the user asked for — including when it talks to
/// an API the proxy cannot forward to (`user_config` is its `config.toml`,
/// `env` the environment it will get).
pub fn codex_args(user_config: Option<&str>, env: &[(String, String)]) -> Result<Option<Vec<String>>, String> {
    let pairs = settings().pairs(Agent::Codex);
    if pairs.is_empty() {
        return Ok(None);
    }
    let env_base = env.iter().find(|(k, _)| k == "OPENAI_BASE_URL").map(|(_, v)| v.as_str());
    if let Some(why) = mulpex_core::codex_replace::custom_api(user_config, env_base, &[]) {
        return Err(why);
    }
    let (port, secret, id) = register(&pairs, Agent::Codex)?;
    Ok(Some(mulpex_core::codex_replace::replace_args(&codex_base_url(port, &secret, &id))))
}

/// The arguments that point a hidden codex at the "View system prompt" proxy
/// (`url`): the same ones, and the same refusal of a custom API.
pub fn codex_view_args(user_config: Option<&str>, env: &[(String, String)], url: &str) -> Result<Vec<String>, String> {
    let env_base = env.iter().find(|(k, _)| k == "OPENAI_BASE_URL").map(|(_, v)| v.as_str());
    match mulpex_core::codex_replace::custom_api(user_config, env_base, &[]) {
        Some(why) => Err(why),
        None => Ok(mulpex_core::codex_replace::replace_args(url)),
    }
}

fn codex_base_url(port: u64, secret: &str, id: &str) -> String {
    format!("http://127.0.0.1:{port}/{secret}/r/{id}/codex")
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
    /// `claude` or `codex` (a daemon from before codex support sends none:
    /// those are claude's).
    #[serde(default = "claude_word")]
    pub agent: String,
    pub old: String,
    pub new: String,
    /// Requests this rule changed.
    pub changed: u64,
    /// When it last did (ms since the epoch).
    pub at: u64,
}

/// One rule as the daemon names it in a capture: just OLD and NEW. (Typed as
/// `RuleStat` at first, whose counts it lacks, so every capture failed to parse
/// and the dialog's "Last sent" silently stayed empty.)
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Pair {
    pub old: String,
    pub new: String,
}

fn claude_word() -> String {
    "claude".into()
}

/// The system text of the last model request an agent sent through its rules,
/// as it went out (the proof; also in `<home>/system-replace/sent-<agent>.json`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LastSent {
    #[serde(default)]
    pub at: u64,
    /// `http` or `websocket`.
    #[serde(default)]
    pub via: String,
    /// The rules that changed it.
    #[serde(default)]
    pub changed_by: Vec<Pair>,
    /// Every system text block, in order, as it went out.
    #[serde(default)]
    pub system: Vec<String>,
    /// The same blocks as the agent sent them, before the rules (the dialog's
    /// diff). Empty from a daemon older than the diff view.
    #[serde(default)]
    pub before: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Stats {
    /// Whether the running daemon does replacements at all (false = an older
    /// one: quit Mulpex once).
    pub supported: bool,
    /// Whether it does them for codexes too (false = quit Mulpex once).
    pub codex: bool,
    pub rules: Vec<RuleStat>,
    /// Per agent (`claude`, `codex`): only from a daemon that doesn't keep one
    /// per conversation yet (`per_row` false).
    pub last: std::collections::BTreeMap<String, LastSent>,
    /// Whether the daemon keeps one capture per conversation (false = quit
    /// Mulpex once).
    pub per_row: bool,
    /// The open rows it has a capture of, in sidebar order.
    pub rows: Vec<RowSent>,
    /// The daemon's list, before `name_rows` turns it into `rows`.
    #[serde(skip)]
    sessions: Vec<Captured>,
}

/// A capture as the daemon lists it: everything but the text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Captured {
    pub agent: String,
    pub session: String,
    #[serde(default)]
    pub at: u64,
    #[serde(default)]
    pub via: String,
    #[serde(default)]
    pub changed_by: Vec<Pair>,
}

/// An open sidebar row and its conversation.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Row {
    pub agent: String,
    pub session: String,
    pub project: String,
    pub id: usize,
    pub name: Option<String>,
}

/// An open row with a captured prompt, for the dialog's list.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RowSent {
    #[serde(flatten)]
    pub row: Row,
    pub at: u64,
    pub via: String,
    pub changed_by: Vec<Pair>,
}

impl Stats {
    pub fn read() -> Stats {
        stats()
    }

    /// Match the captures to the open rows by conversation. One that belongs to
    /// no open row (a closed one) is left out.
    pub fn name_rows(&mut self, rows: impl Iterator<Item = Row>) {
        let sessions = std::mem::take(&mut self.sessions);
        self.rows = rows
            .filter_map(|row| {
                let c = sessions.iter().find(|c| c.agent == row.agent && c.session == row.session)?;
                Some(RowSent { row, at: c.at, via: c.via.clone(), changed_by: c.changed_by.clone() })
            })
            .collect();
    }
}

/// One conversation's captured text, in full.
pub fn sent(agent: &str, session: &str) -> Result<LastSent, String> {
    serde_json::from_value(crate::ptyd::system_replace_sent(agent, session)?).map_err(|e| e.to_string())
}

fn stats() -> Stats {
    match crate::ptyd::system_replace_stats() {
        Ok(v) => stats_from(&v),
        Err(_) => Stats::default(),
    }
}

fn stats_from(v: &serde_json::Value) -> Stats {
    let per_row = v["sessions"].is_array();
    Stats {
        per_row,
        rows: Vec::new(),
        sessions: serde_json::from_value(v["sessions"].clone()).unwrap_or_default(),
        supported: true,
        codex: v["codex"].as_bool() == Some(true),
        rules: serde_json::from_value(v["rules"].clone()).unwrap_or_else(|e| {
            eprintln!("[system_replace] stats rules: {e}");
            Vec::new()
        }),
        last: if per_row {
            Default::default()
        } else {
            serde_json::from_value(v["last"].clone()).unwrap_or_else(|e| {
                eprintln!("[system_replace] stats last: {e}");
                Default::default()
            })
        },
    }
}

#[cfg(test)]
fn set_for_test(s: Settings) {
    *SETTINGS.write().unwrap() = Some(s);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(old: &str, new: &str, enabled: bool) -> Rule {
        Rule { old: old.into(), new: new.into(), enabled, claude: true, codex: false }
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
        assert!(Settings::default().pairs(Agent::Claude).is_empty());
        let s = Settings { enabled: false, rules: vec![rule("a", "b", true)] };
        assert!(s.pairs(Agent::Claude).is_empty());
        assert!(s.pairs(Agent::Codex).is_empty());
        assert!(Settings::default().pairs(Agent::Codex).is_empty());
    }

    #[test]
    fn enabled_rules_in_order_empty_new_kept() {
        let s = Settings {
            enabled: true,
            rules: vec![rule("a", "b", true), rule("skip", "x", false), rule("c\nd", "", true)],
        };
        let want: Vec<(String, String)> = vec![("a".into(), "b".into()), ("c\nd".into(), "".into())];
        assert_eq!(s.pairs(Agent::Claude), want);
    }

    #[test]
    fn the_base_url_names_the_set_and_tool_search_stays_on() {
        let env = env_for(4242, "s3cr3t", "abc", &[]);
        assert_eq!(env[0], ("ANTHROPIC_BASE_URL".into(), "http://127.0.0.1:4242/s3cr3t/r/abc".into()));
        assert_eq!(env[1], ("ENABLE_TOOL_SEARCH".into(), "true".into()));
        let mine = env_for(1, "s", "i", &[("ENABLE_TOOL_SEARCH".into(), "false".into())]);
        assert_eq!(mine.len(), 1, "the user's own choice wins");
    }

    /// Rules saved before the ticks existed keep doing what they did: Claude
    /// on, Codex off.
    #[test]
    fn old_rules_are_claude_only() {
        let s: Settings = serde_json::from_str(r#"{"enabled":true,"rules":[{"old":"a","new":"b"}]}"#).unwrap();
        assert_eq!(s.pairs(Agent::Claude), vec![("a".to_string(), "b".to_string())]);
        assert!(s.pairs(Agent::Codex).is_empty());
    }

    #[test]
    fn each_agent_gets_only_its_ticked_rules() {
        let mut both = rule("both", "1", true);
        both.codex = true;
        let mut codex_only = rule("cx", "2", true);
        codex_only.claude = false;
        codex_only.codex = true;
        let s = Settings { enabled: true, rules: vec![rule("cl", "0", true), both, codex_only] };
        let olds = |a| s.pairs(a).into_iter().map(|(o, _)| o).collect::<Vec<_>>();
        assert_eq!(olds(Agent::Claude), vec!["cl", "both"]);
        assert_eq!(olds(Agent::Codex), vec!["both", "cx"]);
        assert!(olds(Agent::Local).is_empty());
    }

    #[test]
    fn a_codex_with_a_custom_api_is_refused_before_the_daemon_is_asked() {
        let mut r = rule("a", "b", true);
        r.codex = true;
        set_for_test(Settings { enabled: true, rules: vec![r] });
        let e = codex_args(None, &[("OPENAI_BASE_URL".into(), "http://x".into())]).unwrap_err();
        assert!(e.contains("OPENAI_BASE_URL"), "{e}");
        assert_eq!(codex_base_url(7, "s", "i"), "http://127.0.0.1:7/s/r/i/codex");
    }

    /// The daemon's real `system_replace_stats` reply (`replace::stats`), as
    /// the dialog needs it — `last` included.
    #[test]
    fn the_daemons_stats_reply_parses_whole() {
        let v = serde_json::json!({
            "codex": true,
            "rules": [{"agent": "codex", "old": " ", "new": "x", "changed": 1, "at": 5}],
            "last": {"codex": {"agent": "codex", "at": 5, "via": "websocket",
                "changed_by": [{"old": " ", "new": "x"}], "before": ["a b"], "system": ["axb"]}},
        });
        let s = stats_from(&v);
        assert!(s.codex);
        assert_eq!(s.rules.len(), 1);
        let last = &s.last["codex"];
        assert_eq!(last.via, "websocket");
        assert_eq!(last.changed_by, vec![Pair { old: " ".into(), new: "x".into() }]);
        assert_eq!(last.system, vec!["axb".to_string()]);
        assert_eq!(last.before, vec!["a b".to_string()]);
        // An older daemon: no agent, no last.
        let old = stats_from(&serde_json::json!({"rules": [{"old": "a", "new": "b", "changed": 2, "at": 1}]}));
        assert_eq!(old.rules[0].agent, "claude");
        assert!(old.last.is_empty() && !old.codex);
    }

    #[test]
    fn captures_become_the_open_rows_that_sent_them() {
        let mut s = stats_from(&serde_json::json!({"rules": [], "codex": true, "last": {"codex": {"at": 1}},
            "sessions": [
                {"agent": "codex", "session": "t1", "at": 5, "via": "websocket", "changed_by": [{"old": "a", "new": "b"}]},
                {"agent": "claude", "session": "gone", "at": 6, "via": "http", "changed_by": []},
            ]}));
        assert!(s.per_row && s.last.is_empty(), "the per-agent capture is not sent twice");
        let row = |agent: &str, session: &str, id| Row { agent: agent.into(), session: session.into(), project: "p".into(), id, name: None };
        s.name_rows(vec![row("claude", "t1", 1), row("codex", "t1", 2), row("codex", "t9", 3)].into_iter());
        assert_eq!(s.rows.len(), 1);
        assert_eq!((s.rows[0].row.id, s.rows[0].at), (2, 5));
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["rows"][0]["project"], "p");
        assert_eq!(v["rows"][0]["changed_by"][0]["old"], "a");
    }

    #[test]
    fn empty_old_is_refused() {
        let s = Settings { enabled: true, rules: vec![rule("a", "b", true), rule("", "x", false)] };
        assert_eq!(s.validate().unwrap_err(), "rule 2: OLD must not be empty");
    }
}
