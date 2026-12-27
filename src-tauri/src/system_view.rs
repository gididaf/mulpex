//! System Text Replacements ▸ **View system prompt**: the whole system prompt a
//! new `claude` or `codex` in a project would send, with or without rules
//! (docs/system-replace.md).
//!
//! A real interactive agent is started, hidden, with a row's own arguments and
//! the prompt `hi`, its API pointed at a proxy in **this** process
//! (`mulpex_ptyd::daemon::view`). The proxy keeps the first whole prompt and
//! refuses every model request, so no tokens are used, and it works however old
//! the running daemon is. Then the agent is killed and its chat deleted.
//!
//! Interactive, on a PTY, because the text differs otherwise: `claude -p` sends
//! another identity line and a shorter prompt (measured 2026-12-27, 2.1.358).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mulpex_core::agent::Agent;
use mulpex_ptyd::daemon::{replace::Dialect, view::Catcher};
use mulpex_ptyd::{procs, vtgrid::Screen};
use portable_pty::{CommandBuilder, NativePtySystem, PtySize, PtySystem};

use crate::system_replace::LastSent;

/// Well over a cold start (~1–3 s), well under a remote host's RPC limit.
const TIMEOUT: Duration = Duration::from_secs(45);
const ROWS: u16 = 40;
const COLS: u16 = 120;

/// One look at a time: two would only slow each other down.
static ONE: Mutex<()> = Mutex::new(());

/// A scratch dir (hub files of its own, so the hidden agent touches no
/// project's hub), removed on drop.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The system prompt a new `agent` in `dir` sends: as it writes it (`before`)
/// and with the saved rules applied (`system`). Blocking, a few seconds.
pub fn view(agent: Agent, dir: &Path, helper: &Path) -> Result<LastSent, String> {
    let d = match agent {
        Agent::Claude => Dialect::Claude,
        Agent::Codex => Dialect::Codex,
        Agent::Local => return Err("Local coders have no replacements".into()),
    };
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let uuid = mulpex_core::persist::new_uuid();
    let scratch = Scratch(std::env::temp_dir().join(format!("mulpex-view-{uuid}")));
    mulpex_core::state_dir::write_state_dir(&scratch.0, helper).map_err(|e| format!("scratch dir: {e}"))?;
    let rules = crate::system_replace::settings().pairs(agent);
    let catcher = Catcher::start(d, rules, mulpex_core::persist::new_uuid())?;
    let (argv, env) = crate::pty::view_command(agent, dir, &scratch.0, helper, &uuid, &catcher.url).map_err(|e| e.to_string())?;
    let mut run = Run::start(&argv, &env, dir)?;

    let t = Instant::now();
    let caught = loop {
        if let Some(v) = catcher.wait(Duration::from_millis(200)) {
            break Some(v);
        }
        if run.ended.load(Ordering::Relaxed)
            || t.elapsed() > TIMEOUT
            || asks_for_trust(&run.screen.lock().unwrap().screen_text())
        {
            break None;
        }
    };
    let exited = run.ended.load(Ordering::Relaxed);
    let screen = run.screen.lock().unwrap().screen_text();
    run.kill();
    match agent {
        Agent::Codex => {
            if let Some(id) = caught.as_ref().and_then(|v| v["session"].as_str()).filter(|s| !s.is_empty()) {
                crate::explain::delete_fork(Agent::Codex, dir, id);
            }
        }
        _ => crate::explain::delete_fork(agent, dir, &uuid),
    }
    match caught {
        Some(v) => serde_json::from_value(v).map_err(|e| e.to_string()),
        None => Err(failure(agent, exited, &screen)),
    }
}

/// The agent stopped at its "trust this folder?" question: nobody is there to
/// answer it, so waiting the whole timeout would only delay the message.
fn asks_for_trust(screen: &str) -> bool {
    let s = screen.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    ["trust this folder", "do you trust the"].iter().any(|q| s.contains(q))
}

/// Why nothing was caught: what the agent had on its screen says it best (not
/// logged in, a folder to trust, an error).
fn failure(agent: Agent, exited: bool, screen: &str) -> String {
    let lines: Vec<&str> = screen
        .lines()
        .map(str::trim)
        .filter(|l| l.chars().any(char::is_alphanumeric))
        .collect();
    let tail = lines[lines.len().saturating_sub(12)..].join("\n");
    let what = if exited { "stopped before sending its prompt" } else { "did not send its prompt" };
    let word = agent.word();
    if tail.is_empty() {
        format!("The hidden {word} {what}.")
    } else {
        format!("The hidden {word} {what}. Its screen said:\n{tail}")
    }
}

/// The hidden agent on its own PTY.
struct Run {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    pid: Option<libc::pid_t>,
    screen: Arc<Mutex<Screen>>,
    ended: Arc<AtomicBool>,
    /// Open until the kill is over: it is what keeps the tty device ours.
    _master: Box<dyn portable_pty::MasterPty + Send>,
    dead: bool,
}

impl Run {
    fn start(argv: &[String], env: &[(String, String)], dir: &Path) -> Result<Self, String> {
        let e = |e: anyhow::Error| format!("start: {e}");
        let pair = NativePtySystem::default()
            .openpty(PtySize { rows: ROWS, cols: COLS, pixel_width: 0, pixel_height: 0 })
            .map_err(e)?;
        let mut cmd = CommandBuilder::new(&argv[0]);
        cmd.args(&argv[1..]);
        cmd.env_clear();
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.cwd(dir);
        let child = pair.slave.spawn_command(cmd).map_err(e)?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(e)?;
        let mut writer = pair.master.take_writer().map_err(e)?;
        let screen = Arc::new(Mutex::new(Screen::new(ROWS, COLS)));
        let ended = Arc::new(AtomicBool::new(false));
        let (s2, e2) = (Arc::clone(&screen), Arc::clone(&ended));
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                let b = &buf[..n];
                s2.lock().unwrap().feed(b);
                // A TUI asks its terminal where the cursor is and what it is, and
                // codex gives up without an answer.
                for (ask, answer) in [(&b"\x1b[6n"[..], &b"\x1b[1;1R"[..]), (b"\x1b[c", b"\x1b[?1;2c")] {
                    if b.windows(ask.len()).any(|w| w == ask) {
                        let _ = writer.write_all(answer).and_then(|_| writer.flush());
                    }
                }
            }
            e2.store(true, Ordering::Relaxed);
        });
        let pid = child.process_id().map(|p| p as libc::pid_t);
        Ok(Self { child, pid, screen, ended, _master: pair.master, dead: false })
    }

    /// The daemon's kill sequence (`DSession::kill`): its tty, what it
    /// backgrounded, its group, itself — reaped.
    fn kill(&mut self) {
        if std::mem::replace(&mut self.dead, true) {
            return;
        }
        if let Some(pid) = self.pid {
            if let Some(dev) = procs::tty_dev_of(pid) {
                procs::kill_tty_session(dev);
            }
            procs::kill_child_groups(pid);
            unsafe {
                libc::killpg(pid, libc::SIGHUP);
                libc::killpg(pid, libc::SIGKILL);
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_shows_the_agents_own_words() {
        let s = failure(Agent::Claude, false, "╭───╮\n  Not logged in · Please run /login  \n\n");
        assert_eq!(s, "The hidden claude did not send its prompt. Its screen said:\nNot logged in · Please run /login");
        assert_eq!(failure(Agent::Codex, true, ""), "The hidden codex stopped before sending its prompt.");
    }

    #[test]
    fn a_trust_question_is_seen_and_a_normal_screen_is_not() {
        assert!(asks_for_trust("  Trust this\n  folder?\n"));
        assert!(asks_for_trust("Do you trust the contents of this directory?"));
        assert!(!asks_for_trust("> hi\n\n  Thinking…"));
    }

    /// The installed agents, for real (`--ignored`): the whole prompt with
    /// Mulpex's own rules in it, and no chat left behind.
    fn real(agent: Agent) -> LastSent {
        let dir = std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("..")).unwrap();
        let helper = std::env::var("MULPEX_TEST_HELPER").map(PathBuf::from).unwrap_or_else(|_| "/usr/bin/true".into());
        let t = Instant::now();
        let v = view(agent, &dir, &helper).unwrap();
        eprintln!("{}: {:?}, blocks {:?}", agent.word(), t.elapsed(), v.before.iter().map(|b| b.chars().count()).collect::<Vec<_>>());
        if let Ok(out) = std::env::var("MULPEX_TEST_OUT") {
            std::fs::write(format!("{out}/{}.json", agent.word()), serde_json::to_string(&v).unwrap()).unwrap();
        }
        assert!(v.before.concat().contains("mcp__mulpex__hub_send"), "Mulpex's own rules are part of it");
        v
    }

    #[test]
    #[ignore]
    fn real_claude_view() {
        assert!(real(Agent::Claude).before.iter().any(|b| b.starts_with("You are Claude Code") && !b.contains("SDK")));
    }

    #[test]
    #[ignore]
    fn real_codex_view() {
        assert!(real(Agent::Codex).before[0].starts_with("You are Codex"));
    }
}
