//! `mulpex-ptyd codex --replace OLD NEW … [--capture FILE] [--] [codex args…]`:
//! System Text Replacements for a `codex` run in any terminal, no Mulpex
//! needed (docs/system-replace.md). The Codex counterpart of the `claude
//! --replace` launcher the feature started from.
//!
//! It starts the same proxy the daemon runs (`daemon::live_token` +
//! `daemon::codex_proxy`) inside this process, registers the rules, runs
//! `codex` with its base URL pointed there, and exits with codex's status. The
//! proxy dies with it.

use std::path::PathBuf;

use crate::daemon::{live_token, replace};

pub const USAGE: &str = "usage: mulpex-ptyd codex --replace OLD NEW [--replace OLD NEW]… [--capture FILE] [--codex PATH] [--] [codex arguments…]

Runs codex with OLD replaced by NEW (literally, in order) in the system text of
every model request it sends: the instructions and the developer messages.
--capture FILE   write the system text of the last model request, as sent, to FILE
--codex PATH     the codex binary (default: `codex` on PATH)";

#[derive(Debug, Default, PartialEq)]
pub struct Opts {
    pub rules: replace::Rules,
    pub capture: Option<PathBuf>,
    pub codex: Option<PathBuf>,
    pub rest: Vec<String>,
}

/// Our options come first; the first argument we don't know (or `--`) starts
/// codex's own.
pub fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--replace" => {
                let (Some(old), Some(new)) = (args.get(i + 1), args.get(i + 2)) else {
                    return Err("--replace needs OLD and NEW".into());
                };
                if old.is_empty() {
                    return Err("--replace: OLD must not be empty".into());
                }
                o.rules.push((old.clone(), new.clone()));
                i += 3;
            }
            "--capture" => {
                o.capture = Some(PathBuf::from(args.get(i + 1).ok_or("--capture needs a file")?));
                i += 2;
            }
            "--codex" => {
                o.codex = Some(PathBuf::from(args.get(i + 1).ok_or("--codex needs a path")?));
                i += 2;
            }
            "-h" | "--help" => return Err(String::new()),
            "--" => {
                o.rest = args[i + 1..].to_vec();
                break;
            }
            _ => {
                o.rest = args[i..].to_vec();
                break;
            }
        }
    }
    if o.rules.is_empty() {
        return Err("no --replace given".into());
    }
    Ok(o)
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p).map(|d| d.join(name)).find(|f| {
            use std::os::unix::fs::PermissionsExt;
            f.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    })
}

fn codex_home() -> PathBuf {
    match std::env::var_os("CODEX_HOME") {
        Some(h) if !h.is_empty() => PathBuf::from(h),
        _ => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".codex"),
    }
}

/// Run it; the process exit code.
pub fn run(args: &[String]) -> i32 {
    let o = match parse(args) {
        Ok(o) => o,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("mulpex-ptyd codex: {e}");
            }
            eprintln!("{USAGE}");
            return 2;
        }
    };
    let Some(bin) = o.codex.clone().or_else(|| find_on_path("codex")) else {
        eprintln!("mulpex-ptyd codex: no `codex` on PATH (use --codex PATH)");
        return 2;
    };
    let config = std::fs::read_to_string(codex_home().join("config.toml")).ok();
    let env_base = std::env::var("OPENAI_BASE_URL").ok();
    if let Some(why) = mulpex_core::codex_replace::custom_api(config.as_deref(), env_base.as_deref(), &o.rest) {
        eprintln!("mulpex-ptyd codex: {why}");
        return 2;
    }
    let rules = serde_json::to_value(&o.rules).unwrap_or_default();
    let set = match replace::register(&rules) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mulpex-ptyd codex: {e}");
            return 2;
        }
    };
    if let Some(f) = o.capture.clone() {
        let f = if f.is_absolute() { f } else { std::env::current_dir().unwrap_or_default().join(f) };
        replace::set_capture(replace::CaptureTo::File(f));
    }
    let (port, secret) = match live_token::location() {
        Ok(x) => x,
        Err(e) => {
            eprintln!("mulpex-ptyd codex: {e}");
            return 1;
        }
    };
    let url = format!("http://127.0.0.1:{port}/{secret}/r/{set}/codex");
    let mut cmd = std::process::Command::new(&bin);
    cmd.args(mulpex_core::codex_replace::replace_args(&url)).args(&o.rest);
    // Ctrl-C reaches codex (the foreground group); this process just waits for
    // it, so it must not die first and take the proxy with it.
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_IGN);
        libc::signal(libc::SIGQUIT, libc::SIG_IGN);
    }
    let status = match cmd.status() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mulpex-ptyd codex: {}: {e}", bin.display());
            return 1;
        }
    };
    use std::os::unix::process::ExitStatusExt;
    status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn our_options_then_codexs() {
        let o = parse(&a(&["--replace", "A", "B", "--replace", "C\nD", "", "--capture", "f.json", "exec", "--replace", "x"]))
            .unwrap();
        assert_eq!(o.rules, vec![("A".into(), "B".into()), ("C\nD".into(), "".into())]);
        assert_eq!(o.capture, Some(PathBuf::from("f.json")));
        assert_eq!(o.rest, a(&["exec", "--replace", "x"]), "after codex's first argument everything is codex's");
        let o = parse(&a(&["--replace", "A", "B", "--", "--capture"])).unwrap();
        assert_eq!(o.rest, a(&["--capture"]));
        assert_eq!(o.capture, None);
    }

    #[test]
    fn bad_input_is_refused() {
        assert!(parse(&a(&["exec"])).is_err(), "no rules");
        assert!(parse(&a(&["--replace", "A"])).is_err());
        assert!(parse(&a(&["--replace", "", "B"])).is_err());
        assert!(parse(&a(&["--capture"])).is_err());
    }
}
