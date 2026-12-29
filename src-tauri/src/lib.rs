//! Tauri app wiring: managed state, command surface, native menu + event
//! forwarding, the poll-loop startup, and deterministic teardown on exit.

mod agent_transcript;
mod broadcast;
mod checkpoint;
mod remote_update;
mod claude_bin;
mod commands;
mod hub;
mod idle;
mod instance;
mod live_token;
mod local_coder;
mod system_replace;
mod system_view;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod menu;
mod project;
mod pins;
mod board;
mod docs;
mod pty;
mod ptyd;
mod remote;
mod roles;
mod explain;
mod fda;
mod handoff_doc;
mod saves;
mod secrets;
mod snapshot;
mod state;
mod typing;
mod wake;
mod webcrash;
#[cfg(target_os = "macos")]
mod webdialogs;
mod headless;
mod handoff;
pub(crate) use mulpex_ptyd::vtgrid;
// Read by `build.rs`; the app itself only needs `env!("MULPEX_WIRE")`.
#[cfg(test)]
mod wire;

use std::path::PathBuf;
use std::sync::Mutex;

use tauri::Emitter;
use tauri::{Manager, RunEvent, WindowEvent};

use state::{AppState, Workspace};

/// Resolve the absolute path of the `mulpex-helper` binary, which sits beside the
/// app executable in both `tauri dev` (`target/<profile>/`) and the bundled
/// `.app` (`Contents/MacOS/`, placed there as a signed sidecar via externalBin).
fn resolve_helper_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("mulpex-helper")))
        .unwrap_or_else(|| PathBuf::from("mulpex-helper"))
}

/// Forward a custom menu item id to the frontend (predefined items handle
/// themselves and aren't matched here).
#[cfg(target_os = "macos")]
fn is_forwarded(id: &str) -> bool {
    matches!(
        id,
        "open_project"
            | "close_project"
            | "next_project"
            | "prev_project"
            | "move_project_left"
            | "move_project_right"
            | "new_session"
            | "new_codex_session"
            | "new_local_coder"
            | "local_coder_connect"
            | "local_coder_invite"
            | "local_coder_keys"
            | "continue_other_agent"
            | "new_terminal"
            | "close_session"
            | "rename"
            | "restart"
            | "save_session"
            | "load_session"
            | "mute"
            | "messages"
            | "explain"
            | "secrets"
            | "live_token"
            | "system_replace"
            | "pin_selection"
            | "show_board"
            | "show_docs"
            | "show_questions"
            | "show_roles"
            | "request_compact"
            | "wrap_up"
            | "close_idle_terminals"
            | "ask_all"
            | "minimize"
            | "next"
            | "prev"
            | "move_instance_up"
            | "move_instance_down"
            | "check_updates"
            | "remote_control"
            | "full_disk_access"
            | "connect_host"
            | "next_host"
            | "prev_host"
    ) || id.starts_with("project_")
}

/// Kill every project's session process groups and remove the scratch root —
/// or, on a restart that keeps them (`ptyd::restart_detached`), save what the
/// next app needs to adopt them and let go. Idempotent, so running it on both
/// window-close and exit is safe.
fn teardown(app: &tauri::AppHandle) {
    {
        let state = app.state::<AppState>();
        let mut ws = state.ws.lock().unwrap();
        if ptyd::detaching() {
            ws.detach_all();
        } else {
            ws.teardown_all();
            // Whatever the daemon still holds ends with this quit, and so
            // does the daemon.
            ptyd::shutdown();
        }
    }
    explain::discard_all();
    broadcast::cancel_summary();
}

/// The main window, from `tauri.conf.json` (or a test's `TAURI_CONFIG`), built
/// here rather than by Tauri because only the builder takes `on_new_window`: a
/// link inside a Docs page opens a new window, and without a handler the
/// webview drops it. It goes to the browser instead.
fn build_window(app: &tauri::App) -> tauri::Result<()> {
    let Some(config) = app.config().app.windows.first().cloned() else { return Ok(()) };
    let handle = app.handle().clone();
    let dev = app.config().build.dev_url.clone().filter(|_| tauri::is_dev());
    let window = tauri::WebviewWindowBuilder::from_config(app, &config)?
        // Asked for every frame: an open Docs/Sheets page must not wander off.
        .on_navigation(move |url| match docs::navigation(url, dev.as_ref()) {
            docs::Nav::Allow => true,
            docs::Nav::Back => {
                let _ = handle.emit("docs-back", ());
                false
            }
            docs::Nav::Browser => {
                open_in_browser(url);
                false
            }
        })
        .on_new_window(|url, _| {
            if matches!(url.scheme(), "http" | "https" | "mailto") {
                open_in_browser(&url);
            }
            tauri::webview::NewWindowResponse::Deny
        })
        .build()?;
    #[cfg(target_os = "macos")]
    webdialogs::install(&window);
    #[cfg(not(target_os = "macos"))]
    let _ = window;
    Ok(())
}

fn open_in_browser(url: &tauri::Url) {
    eprintln!("[webview] a page opened {} — sent to the browser", url.host_str().unwrap_or("a link"));
    if let Err(e) = tauri_plugin_opener::open_url(url.as_str(), None::<&str>) {
        eprintln!("[webview] {e}");
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // The window is built in `setup` (`build_window`), from this same config.
    let mut context = tauri::generate_context!();
    for w in &mut context.config_mut().app.windows {
        w.create = false;
    }
    // Before anything reads the environment or the home: see `instance.rs`.
    instance::scrub_inherited_env();
    instance::claim_or_exit();
    #[cfg(target_os = "linux")]
    webcrash::disable_memory_killer();
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_notification::init())
        .manage(AppState {
            ws: Mutex::new(Workspace::new()),
            // A stable copy, not the bundle's: claudes now outlive the app
            // (and its bundle, replaced by an update) — see `ptyd::stable_helper`.
            helper_path: ptyd::stable_helper(&resolve_helper_path()),
        });
    // The native menu is macOS-only. Linux has no global menu bar, and a GTK
    // strip in the window was declined (the webview draws its own, `MenuBar.svelte`): there the webview claims every
    // shortcut itself (`lib/linuxKeys.ts`) and feeds the same ids into the same
    // `handleMenu`, so no command has a second implementation.
    #[cfg(target_os = "macos")]
    let builder = builder.menu(menu::build).on_menu_event(|app, event| {
        let id = event.id().0.as_str();
        if is_forwarded(id) {
            let _ = app.emit("menu", id.to_string());
        }
    });
    // Linux copy/paste goes through the webview too (Super+C / Super+V), and
    // WebKitGTK's own clipboard API is not reliably readable from script.
    #[cfg(target_os = "linux")]
    let builder = builder.plugin(tauri_plugin_clipboard_manager::init());
    // The page's process died (`webcrash.rs`). Tauri's own default here only
    // reloads, forever; ours stops a crash loop.
    #[cfg(target_os = "macos")]
    let builder = builder.on_web_content_process_terminate(|webview| webcrash::on_page_crash(webview, "terminated"));
    let app = builder
        .invoke_handler(tauri::generate_handler![
            commands::bootstrap,
            commands::list_recent_projects,
            commands::claude_status,
            commands::agent_status,
            commands::wake_typed,
            handoff::continue_in_other_agent,
            commands::open_project,
            commands::close_project,
            commands::switch_project,
            commands::reorder_projects,
            commands::attach_session,
            commands::detach_session,
            commands::panes_reset,
            commands::typing_checked,
            commands::input_report,
            commands::idle_terminals,
            commands::close_idle_terminals,
            commands::create_session,
            commands::create_terminal,
            commands::close_session,
            commands::restart_session,
            commands::wrap_up,
            commands::reorder_sessions,
            commands::reparent_session,
            commands::rename_session,
            commands::cancel_self_close,
            commands::set_compact_phase,
            commands::compact_give_up,
            commands::set_session_muted,
            commands::get_pins,
            commands::set_pin,
            commands::docs_get,
            commands::docs_create,
            commands::docs_add,
            commands::docs_remove,
            commands::docs_delete,
            commands::docs_refresh,
            commands::roles_get,
            commands::role_read,
            commands::role_from_row,
            commands::role_new,
            commands::role_create,
            commands::role_ask_changes,
            commands::role_discard,
            commands::role_start,
            commands::role_handover,
            commands::role_settings,
            commands::role_seen,
            commands::role_undo,
            commands::role_delete,
            commands::board_get,
            commands::board_archived,
            commands::board_edit,
            commands::questions_get,
            commands::question_answer,
            commands::question_dismiss,
            commands::board_image_put,
            commands::board_image_import,
            commands::board_image_get,
            commands::set_session_collapsed,
            commands::set_auto_compact,
            commands::set_mute_menu_checked,
            commands::send_bytes,
            commands::resize_terminals,
            commands::geometry_take_back,
            commands::browse_dir,
            commands::make_dir,
            commands::remote_snapshot_reply,
            commands::debug_dump_enabled,
            commands::debug_dump,
            commands::ui_error,
            commands::promptbox_diag,
            commands::debug_drive_take,
            commands::focus_session,
            commands::get_hub_snapshot,
            commands::save_check,
            commands::save_session,
            commands::describe_session,
            commands::cancel_describe,
            commands::explain_start,
            commands::explain_followup,
            commands::explain_close,
            commands::explain_prompt_line,
            commands::list_saves,
            commands::delete_save,
            commands::set_save_in_progress,
            commands::load_save,
            commands::secrets_create_ephemeral,
            commands::secrets_list,
            commands::secrets_save,
            commands::secrets_attach,
            commands::secrets_get,
            commands::secrets_update,
            commands::secrets_delete,
            commands::system_replace_get,
            commands::system_replace_set,
            commands::system_replace_stats,
            commands::system_replace_sent,
            commands::system_replace_view,
            commands::local_coder_get,
            commands::local_coder_connect,
            commands::local_coder_disconnect,
            commands::local_coder_verify,
            commands::local_coder_ready,
            commands::local_coder_invite,
            commands::local_coder_keys,
            commands::local_coder_revoke,
            commands::live_token_get,
            commands::live_token_switch,
            commands::restart_app,
            commands::quit_app,
            commands::save_snapshots,
            commands::update_survives,
            commands::broadcast_targets,
            commands::broadcast_send,
            commands::broadcast_progress,
            commands::broadcast_summarize,
            commands::broadcast_cancel,
            commands::checkpoint_stop,
            commands::checkpoint_progress,
            commands::checkpoint_cancel,
            commands::checkpoint_commit,
            commands::checkpoint_pending,
            commands::checkpoint_wake,
            commands::checkpoint_dismiss,
            remote::remote_status,
            remote::remote_set_enabled,
            remote::remote_set_relay_url,
            remote::remote_revoke_device,
            remote::remote_reply,
            remote::client::host_list,
            remote::client::host_pair,
            remote::client::host_remove,
            remote::client::host_rename,
            remote::client::host_connect,
            remote::client::host_cache_layout,
            remote::client::host_invoke,
            remote::client::host_attach,
            remote::client::host_detach,
            remote::client::host_input,
            remote::client::host_reconnect,
            remote::client::host_geo,
            remote::client::host_frontend_action,
            remote::client::host_upload,
            remote::client::host_clipboard_image,
            remote::client::host_update,
            remote::client::host_update_cancel,
            remote::client::host_update_clear,
            fda::has_full_disk_access,
            fda::open_full_disk_access_settings,
        ])
        .setup(|app| {
            build_window(app)?;

            // Warm the `claude` lookup off-thread: it shells out to the user's
            // login shell (up to a 5s timeout) to reconstruct the environment a
            // Finder-launched bundle doesn't inherit — the PATH `claude` is found
            // on, and the rc-file exports (auth tokens above all) every session
            // needs. Caching it here means the first project open — and the
            // `claude_status` probe — hit a populated cache instead of paying the
            // shell spawn inline. The same thread then re-probes periodically, so
            // a rotating token stays live in a long-running Mulpex.
            claude_bin::warm_and_refresh();

            // Live Token (off unless configured): its proxy runs in the PTY
            // daemon (started here if it isn't running). Configured before any
            // project restores, so restored claudes are spawned pointing at it.
            live_token::init();

            // Put a commented `watchers.txt` in the home dir if there isn't one.
            // The watcher exemption works out of the box (the built-ins cover the
            // hub listener and agentalk), so this file exists purely so the
            // mechanism can be found and extended without reading the source.
            // Never overwrites — see `hook::seed_watchers_template`.
            mulpex_core::hook::seed_watchers_template();

            // Restore every project that was open when Mulpex last quit, each
            // spawning its sessions (--resume). Output buffers pre-attach, so the
            // frontend's `bootstrap` sees them ready and they paint on first frame.
            {
                let state = app.state::<AppState>();
                let helper = state.helper_path.clone();
                let mut ws = state.ws.lock().unwrap();
                // The daemon's scratch root, not one of our own: it outlives
                // this app, and every claude that survived the last restart
                // has a dir under it as its `MULPEX_STATE_DIR`.
                match ptyd::state_root() {
                    Some(root) => ws.state_root = root,
                    None => eprintln!("[ptyd] no PTY daemon — sessions cannot start"),
                }
                // Every PTY shares one size; take the one the surviving
                // sessions run at, before the frontend builds an xterm.
                ws.adopt_geometry();
                // Before creating ours, collect the scratch roots of Mulpex
                // processes that died without running teardown...
                ws.sweep_stale_state_roots();
                // ...and the hub listeners those processes left running. They are
                // not in any process group or terminal session this app can
                // signal, so nothing has ever killed them: six were found alive on
                // one machine at once, the oldest from the previous morning, each
                // still forking a `sleep` once a second. Safe before we open
                // anything, because an orphan is one whose parent is already gone.
                let reaped = crate::pty::reap_orphaned_listeners();
                if reaped > 0 {
                    eprintln!("mulpex: reaped {reaped} orphaned hub listener(s)");
                }
                for dir in project::list_open() {
                    // open_or_focus dedups + skips non-dirs; a failed open is skipped.
                    let _ = ws.open_or_focus(&dir, &helper);
                }
                ws.active = ws.projects.first().map(|c| c.handle);
                // Sessions of a project that is no longer open end now.
                ws.kill_unadopted();
                ptyd::sweep_snapshots();
                // Drop any dirs that no longer exist / failed to open from the set.
                ws.persist_open();
                // An update ordered from another Mulpex checkpointed these
                // claudes; wake them as their listeners come up, unasked.
                ws.checkpoint_auto_wake();
            }
            #[cfg(target_os = "linux")]
            webcrash::watch_linux(app.handle());
            remote::init(app.handle().clone());
            remote::client::init(app.handle().clone());
            hub::start(app.handle().clone());
            saves::watch_marks(app.handle().clone());
            instance::watch_focus(app.handle().clone());
            Ok(())
        })
        .build(context)
        .expect("error building Mulpex");

    app.run(|app, event| match event {
        // A single-window utility: closing the window quits the app (which fires
        // ExitRequested → teardown).
        RunEvent::WindowEvent {
            event: WindowEvent::CloseRequested { .. },
            ..
        } => {
            app.exit(0);
        }
        // BOTH arms are required, and neither subsumes the other. `ExitRequested`
        // is only reachable through `app.exit()` (the window-close arm above, and
        // `AppHandle::restart()`); ⌘Q and an Apple-Event `quit` go straight to
        // Cocoa's `NSApplication terminate:`, which tao turns into
        // `applicationWillTerminate:` → `Event::LoopDestroyed` → `RunEvent::Exit`.
        // Matching only `ExitRequested` meant teardown never ran on either of
        // those, leaking the whole scratch root (measured: ⌘Q and AppleScript quit
        // both left `temp/mulpex-<pid>` intact; window-close cleaned up). The
        // `claude`s still died there — but from the PTY hangup, not from our
        // `killpg`, so anything they'd backgrounded outside the foreground process
        // group was orphaned. `teardown` is idempotent; the window-close path fires
        // both events and runs it twice.
        RunEvent::ExitRequested { code, .. } => {
            // Every restart (`request_restart`: commands, an update, a host
            // update) passes here with this code; the app it starts inherits
            // the mark and waits for our lock instead of exiting.
            if code == Some(tauri::RESTART_EXIT_CODE) {
                instance::mark_restart();
            }
            teardown(app);
        }
        RunEvent::Exit => {
            teardown(app);
        }
        _ => {}
    });
}
