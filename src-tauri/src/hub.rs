//! The backend heartbeat: a ~200ms poll that, for EVERY open project, reaps dead
//! sessions, fulfils hub_spawn requests, tracks the worked-on set, and emits that
//! project's live hub snapshot to the frontend. Ports the cadence of the old
//! `App::run` loop (minus all the redraw bookkeeping), now fanned out per project.
//!
//! It also publishes the **workspace registry** (`mulpex_core::registry`), which
//! is what makes cross-project messaging possible: this loop is the only context
//! that holds every `Core` at once, so it is the only thing that can say what the
//! other projects are and where their hubs live on disk.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use mulpex_core::registry::Registry;
use tauri::{AppHandle, Emitter, Manager};

use crate::snapshot::{
    CodexWake, HubSnapshot, HubUpdate, ProjectHandle, SessionExited, SessionInfo, SessionsChanged,
};
use crate::state::AppState;
use crate::typing::Step;

/// Same cadence as the old `STATUS_POLL`. Most changes coincide with PTY output,
/// but the idle notification produces none, so we poll as a backstop.
const POLL: Duration = Duration::from_millis(200);

/// Spawn the poll loop. Runs for the life of the app on its own thread.
pub fn start(app: AppHandle) {
    std::thread::spawn(move || {
        // Last-emitted snapshot per project, so we only push on change.
        let mut last: HashMap<ProjectHandle, HubSnapshot> = HashMap::new();
        // Last-emitted session list per project, likewise. Diffing this — rather
        // than emitting only on add/remove — is what publishes a *change of state*
        // in an existing row, which is how a terminal's shell exiting reaches the
        // sidebar. It also closes a standing gap: a rename or a mute changed the
        // backend and emitted nothing.
        let mut last_sessions: HashMap<ProjectHandle, Vec<SessionInfo>> = HashMap::new();
        // Async questions (`questions/`): `(instance, qid, rev)` per project.
        let mut last_questions: HashMap<ProjectHandle, Vec<(usize, String, u32)>> = HashMap::new();
        // When a lost daemon could not be replaced, so the retry waits a little
        // instead of trying (and logging) five times a second.
        let mut recover_after: Option<std::time::Instant> = None;
        loop {
            std::thread::sleep(POLL);
            let state = app.state::<AppState>();
            let mut ws = state.ws.lock().unwrap();

            // The PTY daemon died under us (or a spawn already reconnected to a
            // new one): move the workspace onto the new daemon and resume, before
            // `reap_dead` below sees the dead rows. Never while quitting or
            // restarting — those close the connection on purpose.
            if !crate::state::TORN_DOWN.load(std::sync::atomic::Ordering::SeqCst)
                && !crate::ptyd::detaching()
                && recover_after.map_or(true, |t| std::time::Instant::now() >= t)
                && crate::ptyd::replaced(&ws.state_root)
            {
                let helper = state.helper_path.clone();
                match ws.recover_lost_daemon(&helper) {
                    Some(r) => {
                        recover_after = None;
                        let info = ws.workspace_info();
                        drop(ws);
                        for (handle, id) in &r.exited {
                            let _ = app.emit("session-exited", SessionExited { handle: *handle, id: *id });
                        }
                        for (handle, id) in &r.restarted {
                            let _ = app.emit("session-restarted", SessionExited { handle: *handle, id: *id });
                        }
                        let _ = app.emit("projects-changed", info);
                        if r.lost > 0 {
                            let at = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_millis() as u64)
                                .unwrap_or(0);
                            let _ = app.emit(
                                "daemon-lost",
                                serde_json::json!({ "pid": r.old_pid, "lost": r.lost, "resumed": r.resumed, "at": at }),
                            );
                        }
                        // The session diff below runs next tick, against the new rows.
                        continue;
                    }
                    None => recover_after = Some(std::time::Instant::now() + Duration::from_secs(5)),
                }
            }

            // Collect everything under the lock, then drop it before emitting.
            let mut batch: Vec<(ProjectHandle, Vec<usize>, HubSnapshot, Vec<SessionInfo>)> =
                Vec::new();
            // Boards that changed this tick, by whoever: a claude's `hub_board`,
            // a desktop/phone edit, a delivered message.
            let mut boards_changed: Vec<ProjectHandle> = Vec::new();
            let mut docs_changed: Vec<ProjectHandle> = Vec::new();
            let mut roles_changed: Vec<ProjectHandle> = Vec::new();
            // Roles handed to a fresh claude on the same row.
            let mut swapped: Vec<(ProjectHandle, usize)> = Vec::new();
            let mut questions_changed: Vec<ProjectHandle> = Vec::new();
            // Codex rows with no thread yet, whose wake line the window types.
            let mut wakes: Vec<CodexWake> = Vec::new();
            // Agents that did not react to typing (`typing.rs`), and dormant
            // panes whose kept screen the ring is about to roll past.
            let mut checks: Vec<(ProjectHandle, usize)> = Vec::new();
            let mut stuck: Vec<(String, Option<libc::pid_t>)> = Vec::new();
            let mut refresh: Vec<(ProjectHandle, usize)> = Vec::new();
            // What every project publishes about itself to the others. This loop
            // is the only context that holds every `Core` at once, so it is the
            // only thing that can describe the workspace honestly.
            let mut reg = Registry::default();
            let state_root = ws.state_root.clone();
            let mut live: HashSet<ProjectHandle> = HashSet::new();
            // Remote Control's picture of the workspace — only built while it's on.
            let remote_on = crate::remote::is_enabled();
            let mut remote_projects = Vec::new();
            let active = ws.active;
            // ⌘⇧Q's wake after a relaunch, one claude at a time as its listener
            // comes up. A no-op unless the user just clicked "Wake all".
            ws.drain_wake_queue();
            for core in &mut ws.projects {
                live.insert(core.handle);
                let removed = core.reap_dead();
                // Right after a row left: a role it held keeps its place, and its
                // mail is put away before anything below could bounce it.
                core.tick_roles(false);
                // Fulfil the requests this project's instances left on disk:
                // hub_spawn (task-seeded siblings) and the terminal ops
                // (open/send/close). Both can change the session list, which the
                // diff below publishes.
                core.process_spawn_requests();
                core.process_terminal_requests();
                // Docs/Sheets links the hook saw an instance or the user use.
                core.process_doc_links();
                // Board changes whose quiet period is over, for claudes that can hear them.
                core.drain_board_outbox();
                // hub_set_name: an instance labelling its own sidebar row. Cheap
                // (an empty dir read) and it changes `session_infos`, so the diff
                // below is what actually repaints the row.
                core.process_name_requests();
                // hub_close on yourself: rows whose calling turn has ended.
                // Closes like ⌘W; the next tick's reap removes the row.
                core.process_self_closes();
                // ⌘M is undone by the user simply talking to the row again. Same
                // shape as the name requests above: an empty dir read per tick,
                // and the session diff below is what redraws the sidebar.
                core.process_user_prompts();
                // Remote claudes calling their driver back. Cheap when there are
                // none (one empty dir read) and it must run every tick: this is
                // the only path by which a machine on the other end of an ssh
                // link can reach a local instance at all.
                core.process_remote_signals();
                core.refresh_worked();
                // Which transcript each instance is really writing to. Same
                // shape as `refresh_worked` — one small read per instance, and
                // it only writes the store when an answer actually changed —
                // and it must run every tick because the answer can change
                // mid-run: an in-TUI `/resume` moves the file under a `claude`
                // that never restarts, which is how warweb#75 lost its restore.
                core.reconcile_session_ids();
                // Before the snapshot reads statuses: an escaped question or
                // plan fires no hook, so its `needs` is cleared from here.
                core.clear_escaped_dialogs();
                // A shell can exit at any moment with nothing else happening;
                // this is what stops the manifest instances read from going on
                // advertising it as running. Writes only on change.
                core.sync_terminal_index();
                core.sync_adopt_manifest();
                // A codex turn that failed or was interrupted fires no Stop;
                // un-stick its `working` before the wake decides who is idle.
                core.settle_codex_turns();
                // Ring idle codexes that have mail (`wake.rs`). Before the
                // snapshot, which carries each ring's mark.
                for (id, line) in core.tick_wakes() {
                    wakes.push(CodexWake { handle: core.handle, id, line });
                }
                // Which claudes cannot hear peer mail. Before the snapshot,
                // which carries each row's `deaf`.
                core.refresh_deaf();
                for s in &core.sessions {
                    match s.tick_typing() {
                        Some(Step::Check) => checks.push((core.handle, s.id)),
                        Some(Step::Verdict(why)) => stuck.push((
                            format!("{why:?}: {} #{} in {}, {}", s.kind.word(), s.id, core.project_name, s.typing_facts()),
                            s.child_pid(),
                        )),
                        Some(Step::Nudge) | None => {}
                    }
                    if s.wants_refresh() {
                        refresh.push((core.handle, s.id));
                    }
                }
                let snap = core.hub_snapshot();
                // An instance that ended a turn still unnamed gets a provisional
                // label from its own task, so the row stops showing the user's
                // raw prompt. In-memory only, and superseded by the instance's
                // own `hub_set_name` — it must run *before* the two readers
                // below, which are what publish the label.
                core.apply_fallback_names(&snap);
                reg.projects.push(core.registry_entry(&snap));
                let sessions = core.session_infos();
                if remote_on {
                    remote_projects.push(crate::remote::project_view(
                        core.handle,
                        &core.project_name,
                        &core.state_dir,
                        &sessions,
                        &snap,
                        core.board.rev(),
                        core.docs.rev(),
                    ));
                }
                if core.board.take_dirty() {
                    boards_changed.push(core.handle);
                }
                if core.docs.take_dirty() {
                    docs_changed.push(core.handle);
                }
                if core.roles.take_dirty() {
                    roles_changed.push(core.handle);
                }
                swapped.extend(core.take_role_swaps().into_iter().map(|id| (core.handle, id)));
                let qsig = core.questions_signature();
                if last_questions.get(&core.handle) != Some(&qsig) {
                    questions_changed.push(core.handle);
                    last_questions.insert(core.handle, qsig);
                }
                batch.push((core.handle, removed, snap, sessions));
            }
            drop(ws);
            if remote_on {
                crate::remote::publish(crate::remote::workspace_view(active, remote_projects));
            }

            // Cross-project addressing rests on this file. Written outside the
            // lock and only when the bytes change, so a quiet tick costs one
            // string compare — and a closed project simply stops appearing.
            if !crate::state::TORN_DOWN.load(std::sync::atomic::Ordering::SeqCst) {
                Registry::write_if_changed(&state_root, &reg);
            }

            for (handle, id) in checks {
                let _ = app.emit("typing-check", SessionExited { handle, id });
            }
            for (handle, id) in refresh {
                let _ = app.emit("pane-refresh", SessionExited { handle, id });
            }
            // `ps` can take a moment on a machine that is swapping.
            if !stuck.is_empty() {
                std::thread::spawn(move || stuck.iter().for_each(|(head, pid)| crate::typing::report(head, *pid)));
            }
            for w in wakes {
                let _ = app.emit("codex-wake", w);
            }
            for handle in boards_changed {
                let _ = app.emit("board-changed", serde_json::json!({ "handle": handle }));
            }
            for handle in docs_changed {
                let _ = app.emit("docs-changed", serde_json::json!({ "handle": handle }));
            }
            for handle in roles_changed {
                let _ = app.emit("roles-changed", serde_json::json!({ "handle": handle }));
            }
            for (handle, id) in swapped {
                let _ = app.emit("session-restarted", SessionExited { handle, id });
            }
            for handle in questions_changed {
                let _ = app.emit("questions-changed", serde_json::json!({ "handle": handle }));
            }
            for (handle, removed, snap, sessions) in batch {
                for id in &removed {
                    let _ = app.emit("session-exited", SessionExited { handle, id: *id });
                }
                if last_sessions.get(&handle) != Some(&sessions) {
                    let _ = app.emit(
                        "sessions-changed",
                        SessionsChanged {
                            handle,
                            sessions: sessions.clone(),
                        },
                    );
                    last_sessions.insert(handle, sessions);
                }
                if last.get(&handle) != Some(&snap) {
                    let _ = app.emit(
                        "hub-update",
                        HubUpdate {
                            handle,
                            snapshot: snap.clone(),
                        },
                    );
                    last.insert(handle, snap);
                }
            }
            // Forget closed projects so their handles don't linger in the map.
            last.retain(|h, _| live.contains(h));
            last_questions.retain(|h, _| live.contains(h));
        }
    });
}
