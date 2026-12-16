//! System Text Replacements for a codex (docs/system-replace.md): what both
//! the app and `mulpex-ptyd codex` need to agree on — which codexes the proxy
//! can serve, and the arguments that point one at it.
//!
//! Kept out of `codex.rs` on purpose: that file is in `spawnprint::FILES`, and
//! an edit there marks every running claude ↻ outdated.

use crate::codex::{config_sets, toml_str};

/// System Text Replacements (docs/system-replace.md): why a codex can NOT have
/// its model requests sent through Mulpex's proxy, or `None` when it can. The
/// proxy forwards only to Codex's own two endpoints (ChatGPT login / API key),
/// so a codex pointed anywhere else is refused rather than silently sent there
/// without its rules — or sent to OpenAI when the user meant somewhere else.
///
/// `config` is `config.toml`'s text, `env_base` the `OPENAI_BASE_URL` the codex
/// would inherit, `args` the extra arguments it is started with.
pub fn custom_api(config: Option<&str>, env_base: Option<&str>, args: &[String]) -> Option<String> {
    const WHY: &str = "System Text Replacements work only with Codex's own OpenAI endpoint";
    if env_base.is_some_and(|v| !v.trim().is_empty()) {
        return Some(format!("{WHY}, and OPENAI_BASE_URL is set."));
    }
    if config_sets(config, "openai_base_url") {
        return Some(format!("{WHY}, and your Codex config.toml sets openai_base_url."));
    }
    if let Some(p) = config.and_then(other_provider) {
        return Some(format!("{WHY}, and your Codex config.toml sets model_provider = {p}."));
    }
    let mut it = args.iter().peekable();
    while let Some(a) = it.next() {
        if a == "--oss" || a.starts_with("--local-provider") {
            return Some(format!("{WHY}, and {a} picks a local model."));
        }
        let value = if a == "-c" || a == "--config" {
            it.peek().map(|s| s.as_str())
        } else {
            a.strip_prefix("--config=")
        };
        if let Some(v) = value {
            let key = v.split('=').next().unwrap_or("").trim();
            if key == "openai_base_url" {
                return Some(format!("{WHY}, and the launch sets openai_base_url."));
            }
            if key == "model_provider" && other_provider(v).is_some() {
                return Some(format!("{WHY}, and the launch sets {v}."));
            }
        }
    }
    None
}

/// A `model_provider = "<x>"` line (anywhere, profiles too) naming anything
/// but `openai`: the value as written.
fn other_provider(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let rest = l.trim_start().strip_prefix("model_provider")?.trim_start().strip_prefix('=')?;
        let v = rest.split('#').next().unwrap_or("").trim();
        let bare = v.trim_matches(|c| c == '"' || c == '\'');
        (bare != "openai").then(|| v.to_string())
    })
}

/// The arguments that send a codex's requests through the proxy at `base_url`
/// (`http://127.0.0.1:<port>/<secret>/r/<set>/codex`). Request compression is
/// turned off: Codex zstd-compresses bodies by default, and the proxy must
/// read them (measured 0.177.4: `enable_request_compression` is on).
pub fn replace_args(base_url: &str) -> Vec<String> {
    vec![
        "-c".into(),
        format!("openai_base_url={}", toml_str(base_url)),
        "-c".into(),
        "features.enable_request_compression=false".into(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_custom_api_is_named_and_openai_is_not() {
        let none: &[String] = &[];
        assert_eq!(custom_api(None, None, none), None);
        assert_eq!(custom_api(Some("model = \"gpt\"\nmodel_provider = \"openai\"\n"), Some(""), none), None);
        assert!(custom_api(None, Some("http://x"), none).unwrap().contains("OPENAI_BASE_URL"));
        assert!(custom_api(Some("openai_base_url = \"http://x\""), None, none).is_some());
        assert!(custom_api(Some("[profiles.p]\nmodel_provider = \"ollama\" # local"), None, none)
            .unwrap()
            .contains("\"ollama\""));
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(custom_api(None, None, &args(&["-c", "openai_base_url=\"x\""])).is_some());
        assert!(custom_api(None, None, &args(&["--config=model_provider=\"azure\""])).is_some());
        assert!(custom_api(None, None, &args(&["--oss", "exec", "hi"])).is_some());
        assert_eq!(custom_api(None, None, &args(&["-c", "model_provider=\"openai\"", "exec", "hi"])), None);
        assert_eq!(custom_api(None, None, &args(&["exec", "openai_base_url"])), None);
    }

    #[test]
    fn replace_args_point_codex_at_the_proxy_uncompressed() {
        assert_eq!(
            replace_args("http://127.0.0.1:1/s/r/i/codex"),
            vec![
                "-c",
                "openai_base_url=\"http://127.0.0.1:1/s/r/i/codex\"",
                "-c",
                "features.enable_request_compression=false"
            ]
        );
    }
}
