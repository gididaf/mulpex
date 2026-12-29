//! Session ▸ Close Idle Terminals…: the terminals nothing runs in, across every
//! project, for the user to close in one go (docs/shell-terminals.md). A machine
//! left on for weeks collects hundreds; each costs a shell process and a ring.
//!
//! "Idle" is what the kernel says — no foreground command — never a guess: a
//! terminal whose state can't be read is not listed.

use std::collections::HashMap;

use mulpex_ptyd::procs;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::snapshot::ProjectHandle;
use crate::state::AppState;

#[derive(Debug, Serialize)]
pub struct IdleTerminal {
    pub handle: ProjectHandle,
    pub project: String,
    pub id: usize,
    pub name: Option<String>,
    pub cwd: Option<String>,
    /// How long since it was used (`pty::Session::used_ms`); `None`: not known.
    pub quiet_secs: Option<u64>,
    /// Other processes on its terminal: background jobs, which closing kills.
    pub jobs: usize,
}

#[derive(Debug, Deserialize)]
pub struct IdleTarget {
    pub handle: ProjectHandle,
    pub id: usize,
}

#[derive(Debug, Serialize)]
pub struct Skipped {
    pub handle: ProjectHandle,
    pub id: usize,
    pub why: String,
}

/// A shell plugin's helper that lives on every terminal, not a job of the
/// user's (powerlevel10k's prompt).
fn is_shell_helper(argv: &str) -> bool {
    argv.split_whitespace().next().is_some_and(|p| p.rsplit('/').next().unwrap_or(p).starts_with("gitstatusd"))
}

/// How many processes besides the shell each terminal device has.
fn jobs_by_tty(shells: &HashMap<u32, libc::pid_t>) -> HashMap<u32, usize> {
    let mut out = HashMap::new();
    for pid in procs::all_pids() {
        let Some(dev) = procs::tty_dev_of(pid) else { continue };
        if shells.get(&dev).is_some_and(|&shell| shell != pid) && !procs::argv_of(pid).is_some_and(|a| is_shell_helper(&a)) {
            *out.entry(dev).or_insert(0) += 1;
        }
    }
    out
}

pub fn list(app: &AppHandle) -> Vec<IdleTerminal> {
    let mut found: Vec<(IdleTerminal, Option<u32>)> = Vec::new();
    let mut shells: HashMap<u32, libc::pid_t> = HashMap::new();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    {
        let state = app.state::<AppState>();
        let ws = state.ws.lock().unwrap();
        for core in &ws.projects {
            for s in core.sessions.iter() {
                let Some(st) = s.shell_state().filter(|st| !st.command_running) else { continue };
                let dev = s.child_pid().and_then(procs::tty_dev_of);
                if let (Some(dev), Some(pid)) = (dev, s.child_pid()) {
                    shells.insert(dev, pid);
                }
                let used = s.used_ms();
                let row = IdleTerminal {
                    handle: core.handle,
                    project: core.project_name.clone(),
                    id: s.id,
                    name: core.display_name(s.id),
                    cwd: st.cwd,
                    quiet_secs: (used > 0).then(|| now.saturating_sub(used) / 1000),
                    jobs: 0,
                };
                found.push((row, dev));
            }
        }
    }
    let jobs = jobs_by_tty(&shells);
    found
        .into_iter()
        .map(|(mut t, dev)| {
            t.jobs = dev.and_then(|d| jobs.get(&d).copied()).unwrap_or(0);
            t
        })
        .collect()
}

/// Close each target that is still idle. One lock per terminal: a kill waits for
/// the daemon, and the rest of the app must not wait for hundreds of them.
pub fn close(app: &AppHandle, targets: &[IdleTarget]) -> Vec<Skipped> {
    let state = app.state::<AppState>();
    let mut out = Vec::new();
    for t in targets {
        let mut ws = state.ws.lock().unwrap();
        let Some(core) = ws.project_mut(t.handle) else { continue };
        let why = match core.sessions.iter().find(|s| s.id == t.id) {
            // Already closed: what was asked for.
            None => continue,
            Some(s) => match s.shell_state() {
                Some(st) if st.command_running => Some("a command is running in it now"),
                Some(_) => None,
                None => Some("its state can't be read"),
            },
        };
        match why {
            Some(why) => out.push(Skipped { handle: t.handle, id: t.id, why: why.into() }),
            None => core.close(t.id),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_prompt_helper_is_not_a_job() {
        assert!(is_shell_helper("/Users/x/.cache/gitstatus/gitstatusd-darwin-arm64 -G v1.5.4"));
        for job in ["sleep 100", "/usr/bin/vim gitstatusd", ""] {
            assert!(!is_shell_helper(job), "{job}");
        }
    }

    /// A job left in the background of a real shell on a real terminal is seen,
    /// and the shell itself is not one.
    #[test]
    fn a_background_job_is_counted_on_its_terminal() {
        use portable_pty::{CommandBuilder, NativePtySystem, PtySize, PtySystem};
        let pair = NativePtySystem::default()
            .openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 })
            .unwrap();
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.args(["-c", "sleep 30 & sleep 31 & cat"]);
        let mut child = pair.slave.spawn_command(cmd).unwrap();
        let pid = child.process_id().unwrap() as libc::pid_t;
        std::thread::sleep(std::time::Duration::from_millis(400));
        let dev = procs::tty_dev_of(pid).expect("a controlling terminal");
        let jobs = jobs_by_tty(&HashMap::from([(dev, pid)]));
        procs::kill_tty_session(dev);
        let _ = child.wait();
        assert_eq!(jobs.get(&dev), Some(&3), "two sleeps and cat");
    }
}
