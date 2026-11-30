//! Which coding agent an instance runs: Claude Code, OpenAI Codex CLI, or a
//! **local coder** — Claude Code pointed at a self-hosted model.
//!
//! Everything agent-specific lives behind a function that takes an [`Agent`] —
//! never an inline `if codex` — so the Claude path stays byte-identical and the
//! Codex differences are listed in one place each. See `docs/codex.md`.
//!
//! A local coder runs the very same `claude` binary, hooks, MCP server and
//! rules as a claude; only its API endpoint and credentials differ
//! (docs/local-coder.md). So everything that is about *the CLI* asks
//! [`Agent::cli`], which folds `Local` into `Claude`, and only the spawn env,
//! the address word and the labels see `Local` itself.
//!
//! The helper (hooks, MCP server, listener) learns its agent from
//! `MULPEX_AGENT`; a missing variable means Claude, so every claude that was
//! spawned before this existed keeps behaving exactly as it did. A local coder
//! is not given the variable at all: to the helper it IS a claude.

/// The env var the app sets on every spawned agent (and on Codex's MCP server).
pub const AGENT_ENV: &str = "MULPEX_AGENT";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Agent {
    #[default]
    Claude,
    Codex,
    /// Claude Code on the self-hosted model (`local#3`).
    Local,
}

impl Agent {
    /// The word used in addresses (`codex#3`, `local#3`), labels and on the wire.
    pub fn word(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Local => "local",
        }
    }

    /// The name people read ("Claude", "Codex", "Local Coder").
    pub fn title(self) -> &'static str {
        match self {
            Agent::Claude => "Claude",
            Agent::Codex => "Codex",
            Agent::Local => "Local Coder",
        }
    }

    pub fn parse(s: &str) -> Option<Agent> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" => Some(Agent::Claude),
            "codex" => Some(Agent::Codex),
            "local" => Some(Agent::Local),
            _ => None,
        }
    }

    /// ⌘⌥S's target: a claude continues in Codex, a codex or a local coder
    /// continues in Claude.
    pub fn other(self) -> Agent {
        match self {
            Agent::Claude => Agent::Codex,
            Agent::Codex | Agent::Local => Agent::Claude,
        }
    }

    /// The CLI this agent runs: a local coder is Claude Code.
    pub fn cli(self) -> Agent {
        match self {
            Agent::Claude | Agent::Local => Agent::Claude,
            Agent::Codex => Agent::Codex,
        }
    }

    /// The agent this helper process serves. Missing or unknown → Claude.
    /// Always the CLI dialect: a local coder's helper is a claude's helper.
    pub fn from_env() -> Agent {
        std::env::var(AGENT_ENV)
            .ok()
            .and_then(|v| Agent::parse(&v))
            .unwrap_or_default()
            .cli()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_round_trip_and_default_is_claude() {
        for a in [Agent::Claude, Agent::Codex, Agent::Local] {
            assert_eq!(Agent::parse(a.word()), Some(a));
        }
        assert_eq!(Agent::Claude.other(), Agent::Codex);
        assert_eq!(Agent::Codex.other(), Agent::Claude);
        assert_eq!(Agent::Local.other(), Agent::Claude);
        assert_eq!(Agent::Local.cli(), Agent::Claude);
        assert_eq!(Agent::parse("CODEX"), Some(Agent::Codex));
        assert_eq!(Agent::parse("gpt"), None);
        assert_eq!(Agent::default(), Agent::Claude);
    }
}
