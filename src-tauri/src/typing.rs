//! Does an agent react to what is typed into it? (docs/rendering.md "Typing
//! that gets no reaction".)
//!
//! Text typed into a claude's or codex's prompt always makes it print — the echo
//! at least. When nothing is printed for `QUIET` after text went in, the program
//! is asked to redraw (one row smaller and back: every full-screen program
//! answers that). Then:
//!
//! - no output at all: the process is not running its loop → `Frozen`;
//! - it redraws, yet the text drew no reaction: it may be ignoring keys on
//!   purpose (a picker, a dialog), so the window is asked whether the row's
//!   prompt is on screen. If it is, typing is lost there → `Ignoring`;
//! - the daemon's queue for this row is full, i.e. the program stopped reading
//!   its terminal → `NotReading`.
//!
//! Any output after the verdict takes it back. Nothing here restarts anything.

use std::path::Path;
use std::time::{Duration, Instant};

use serde::Serialize;

const QUIET: Duration = Duration::from_secs(4);
const REDRAW: Duration = Duration::from_secs(3);
/// Wait for the redraw's whole frame before judging what is on screen.
const SETTLE: Duration = Duration::from_millis(700);
/// How long the window has to answer `Check` before the watch gives up.
const ANSWER: Duration = Duration::from_secs(10);
const KEPT: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stuck {
    Frozen,
    Ignoring,
    NotReading,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Make the program redraw.
    Nudge,
    /// Ask the window whether the row's prompt is on screen.
    Check,
    /// `stuck()` just became this.
    Verdict(Stuck),
}

#[derive(Default)]
pub struct Watch {
    state: State,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    /// Text went in at this output offset.
    Typed { at: Instant, total: u64 },
    Nudged { at: Instant, total: u64 },
    Asked { at: Instant },
    Stuck { why: Stuck, total: u64 },
}

/// Whether `bytes` hold text a prompt would echo — not only keys (Enter, arrows,
/// Esc), which an idle prompt may rightly answer with nothing.
fn has_text(bytes: &[u8]) -> bool {
    // A paste is text whatever is in it; any other escape sequence is a key or a
    // mouse/focus report.
    if bytes.first() == Some(&0x1b) {
        return bytes.starts_with(b"\x1b[200~") && bytes.len() > 12;
    }
    bytes.iter().any(|&b| b > 0x20 && b != 0x7f)
}

impl Watch {
    /// `bytes` were sent while the output stood at `total`.
    pub fn typed(&mut self, bytes: &[u8], total: u64) {
        if matches!(self.state, State::Idle) && has_text(bytes) {
            self.state = State::Typed { at: Instant::now(), total };
        }
    }

    /// One pass: `total` is the output offset now, `refused` whether the daemon
    /// dropped input for this row since the last pass.
    pub fn tick(&mut self, total: u64, refused: bool) -> Option<Step> {
        self.tick_at(Instant::now(), total, refused)
    }

    fn tick_at(&mut self, now: Instant, total: u64, refused: bool) -> Option<Step> {
        if refused && !matches!(self.state, State::Stuck { .. }) {
            return self.verdict(Stuck::NotReading, total);
        }
        match self.state {
            State::Idle => None,
            State::Typed { total: t, .. } if total > t => {
                self.state = State::Idle;
                None
            }
            State::Typed { at, .. } => (now.duration_since(at) >= QUIET).then(|| {
                self.state = State::Nudged { at: now, total };
                Step::Nudge
            }),
            State::Nudged { at, total: t } => {
                let waited = now.duration_since(at);
                if total > t && waited >= SETTLE {
                    self.state = State::Asked { at: now };
                    Some(Step::Check)
                } else if total == t && waited >= REDRAW {
                    self.verdict(Stuck::Frozen, total)
                } else {
                    None
                }
            }
            State::Asked { at } => {
                if now.duration_since(at) >= ANSWER {
                    self.state = State::Idle;
                }
                None
            }
            State::Stuck { total: t, .. } => {
                if total > t {
                    self.state = State::Idle;
                }
                None
            }
        }
    }

    fn verdict(&mut self, why: Stuck, total: u64) -> Option<Step> {
        self.state = State::Stuck { why, total };
        Some(Step::Verdict(why))
    }

    /// The window's answer to `Check`. True when it makes the row stuck.
    pub fn checked(&mut self, prompt_open: bool, total: u64) -> bool {
        if !matches!(self.state, State::Asked { .. }) {
            return false;
        }
        self.state = if prompt_open { State::Stuck { why: Stuck::Ignoring, total } } else { State::Idle };
        prompt_open
    }

    pub fn stuck(&self) -> Option<Stuck> {
        match self.state {
            State::Stuck { why, .. } => Some(why),
            _ => None,
        }
    }
}

/// What the kernel says about `pid`: state, what it waits in, memory, swap.
fn process_report(pid: libc::pid_t) -> String {
    let mut out = std::process::Command::new("ps")
        .args(["-o", "pid,ppid,stat,wchan,rss,etime,time", "-p", &pid.to_string()])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    if let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
        for l in status.lines().filter(|l| ["State:", "VmRSS:", "VmSwap:", "Threads:"].iter().any(|k| l.starts_with(k))) {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

/// Save why typing went nowhere to `<mulpex home>/diag/input/` (the newest
/// `KEPT` stay). Never what was typed.
pub fn report(head: &str, pid: Option<libc::pid_t>) {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let proc = pid.map(process_report).unwrap_or_default();
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    report_in(&mulpex_core::mulpex_home().join("diag/input"), ms, &format!("{head}\n{proc}{load}"));
}

fn report_in(dir: &Path, ms: u128, text: &str) {
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(dir.join(format!("{ms}.txt")), text);
    let mut all: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    all.sort();
    for p in all.iter().rev().skip(KEPT) {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(total: u64) -> (Watch, Instant) {
        let mut w = Watch::default();
        w.typed(b"hello", total);
        (w, Instant::now())
    }

    #[test]
    fn an_echo_ends_the_watch() {
        let (mut w, t) = typed(10);
        assert_eq!(w.tick_at(t, 11, false), None);
        assert_eq!(w.tick_at(t + QUIET * 5, 11, false), None);
        assert_eq!(w.stuck(), None);
    }

    #[test]
    fn no_output_even_for_a_redraw_is_frozen_until_it_prints() {
        let (mut w, t) = typed(10);
        assert_eq!(w.tick_at(t + QUIET, 10, false), Some(Step::Nudge));
        assert_eq!(w.tick_at(t + QUIET + SETTLE, 10, false), None);
        let late = t + QUIET + REDRAW;
        assert_eq!(w.tick_at(late, 10, false), Some(Step::Verdict(Stuck::Frozen)));
        assert_eq!(w.tick_at(late, 10, false), None, "said once");
        assert_eq!(w.stuck(), Some(Stuck::Frozen));
        w.tick_at(late, 12, false);
        assert_eq!(w.stuck(), None, "it printed: taken back");
    }

    #[test]
    fn a_redraw_without_an_echo_asks_whether_the_prompt_is_open() {
        for (open, want) in [(true, Some(Stuck::Ignoring)), (false, None)] {
            let (mut w, t) = typed(10);
            w.tick_at(t + QUIET, 10, false);
            assert_eq!(w.tick_at(t + QUIET + SETTLE, 90, false), Some(Step::Check));
            assert_eq!(w.checked(open, 95), open);
            assert_eq!(w.stuck(), want, "prompt open: {open}");
        }
        // An answer nobody asked for changes nothing.
        assert!(!Watch::default().checked(true, 0));
    }

    #[test]
    fn a_full_queue_is_said_at_once() {
        let mut w = Watch::default();
        assert_eq!(w.tick(5, true), Some(Step::Verdict(Stuck::NotReading)));
        assert_eq!(w.tick(5, true), None);
    }

    #[test]
    fn only_text_is_watched() {
        for keys in [&b"\r"[..], b"\x1b[A", b"\x1b", b"\x03", b"\x7f", b"\x1b\r", b"\x1b[<0;3;4M", b"\x1b[200~\x1b[201~"] {
            assert!(!has_text(keys), "{keys:?}");
        }
        for text in [&b"a"[..], "ש".as_bytes(), b"\x1b[200~pasted\x1b[201~\r"] {
            assert!(has_text(text), "{text:?}");
        }
    }

    #[test]
    fn reports_keep_the_newest() {
        let dir = std::env::temp_dir().join(format!("mulpex-input-diag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for i in 0..KEPT + 3 {
            report_in(&dir, 1000 + i as u128, "x");
        }
        let n = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(n, KEPT);
        assert!(!dir.join("1000.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
