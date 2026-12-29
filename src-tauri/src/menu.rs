//! The native macOS menu bar. This is the clean replacement for the old TUI's
//! Ctrl/Kitty keybinding minefield: ⌘-accelerators are intercepted by the menu
//! before they ever reach xterm, and Claude never uses ⌘, so there's zero
//! collision. Plain keys (arrows, Ctrl+C, Esc, Shift+Enter) fall straight through
//! to the focused terminal.
//!
//! Custom items carry a stable id; `on_menu_event` (wired in `lib.rs`) forwards
//! the id to the frontend as a `menu` event, which performs the action.

use tauri::menu::{
    CheckMenuItemBuilder, Menu, MenuBuilder, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder,
};
use tauri::{AppHandle, Runtime};

/// Id of the "Mute Session" check item, shared with the command that ticks it.
pub const MUTE_ITEM_ID: &str = "mute";

/// Tick or untick "Mute Session" so the menu reflects the focused session.
///
/// `Menu::get` only looks at the menu's own children, and the item lives inside
/// the Session submenu, so this walks one level down. Best-effort: a missing menu
/// (no window yet) just does nothing.
pub fn set_mute_checked<R: Runtime>(app: &AppHandle<R>, checked: bool) {
    let Some(menu) = app.menu() else { return };
    let Ok(items) = menu.items() else { return };
    for item in items {
        let Some(submenu) = item.as_submenu() else {
            continue;
        };
        if let Some(found) = submenu.get(MUTE_ITEM_ID) {
            if let Some(check) = found.as_check_menuitem() {
                let _ = check.set_checked(checked);
            }
            return;
        }
    }
}

/// Build the full menu. Item ids match the strings the frontend switches on.
pub fn build<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    // App menu (Mulpex): About + Quit (⌘Q → triggers our RunEvent teardown).
    // No accelerator: the periodic check is the normal path, this is the manual
    // "is there one right now?" escape hatch, and every free ⌘-key is worth more
    // to a terminal app than to a menu item you use twice a month.
    let check_updates = MenuItemBuilder::with_id("check_updates", "Check for Updates…").build(app)?;
    // Opens System Settings at Full Disk Access (`fda.rs`). Always present, even
    // once granted, since the grant can be revoked behind our back.
    let full_disk_access =
        MenuItemBuilder::with_id("full_disk_access", "Grant Full Disk Access…").build(app)?;
    // Settings for `live_token.rs` (off unless a token file is set). No
    // accelerator, for the same reason as Check for Updates.
    let live_token = MenuItemBuilder::with_id("live_token", "Live Token…").build(app)?;
    // Settings for `system_replace.rs` (off by default), same reasoning.
    let system_replace =
        MenuItemBuilder::with_id("system_replace", "System Text Replacements…").build(app)?;
    // ⌘⇧O: the Remote Control dialog — turn it on/off and pair a phone
    // (`remote.rs`). O for "outside". App-wide (every project), so it lives
    // here with the other app settings, not in File.
    let remote_control = MenuItemBuilder::with_id("remote_control", "Remote Control…")
        .accelerator("Cmd+Shift+O")
        .build(app)?;
    // Remote Hosts (`remote/client.rs`): pair with another Mulpex from its
    // ⌘⇧O link. App-wide too.
    let connect_host = MenuItemBuilder::with_id("connect_host", "Connect to Remote Mulpex…").build(app)?;
    let app_menu = SubmenuBuilder::new(app, "Mulpex")
        .about(None)
        .item(&check_updates)
        .item(&full_disk_access)
        .item(&live_token)
        .item(&system_replace)
        .separator()
        .item(&remote_control)
        .item(&connect_host)
        .separator()
        .services()
        .separator()
        .hide()
        .hide_others()
        .show_all()
        .separator()
        .quit()
        .build()?;

    // File: open/close a project, project navigation, new/close session.
    let open_project = MenuItemBuilder::with_id("open_project", "Open Project…")
        .accelerator("Cmd+O")
        .build(app)?;
    let close_project = MenuItemBuilder::with_id("close_project", "Close Project")
        .accelerator("Cmd+Shift+W")
        .build(app)?;
    let next_project = MenuItemBuilder::with_id("next_project", "Next Project")
        .accelerator("Cmd+Shift+]")
        .build(app)?;
    let prev_project = MenuItemBuilder::with_id("prev_project", "Previous Project")
        .accelerator("Cmd+Shift+[")
        .build(app)?;
    // Arrow keys, not another bracket pair: an arrow key equivalent is a function
    // key (\u{F702}/\u{F703}) with no shifted variant, so there is no shifted
    // character for AppKit to match against instead — the thing ⌘⇧[ / ⌘⇧] are
    // suspected of tripping over (see `App.svelte::onGlobalKey`, which catches
    // those in the webview because the menu path did not reach the frontend).
    let move_project_left = MenuItemBuilder::with_id("move_project_left", "Move Project Left")
        .accelerator("Cmd+Shift+Left")
        .build(app)?;
    let move_project_right = MenuItemBuilder::with_id("move_project_right", "Move Project Right")
        .accelerator("Cmd+Shift+Right")
        .build(app)?;
    let new_session = MenuItemBuilder::with_id("new_session", "New Session")
        .accelerator("Cmd+T")
        .build(app)?;
    // ⌘⌥T: the same as ⌘T, running Codex instead of Claude (docs/codex.md).
    let new_codex_session = MenuItemBuilder::with_id("new_codex_session", "New Codex Session")
        .accelerator("Cmd+Alt+T")
        .build(app)?;
    // ⌘⌥L: a local coder — claude on the self-hosted model (docs/local-coder.md).
    let new_local_coder = MenuItemBuilder::with_id("new_local_coder", "New Local Coder")
        .accelerator("Cmd+Alt+L")
        .build(app)?;
    let new_terminal = MenuItemBuilder::with_id("new_terminal", "New Terminal")
        .accelerator("Cmd+Shift+T")
        .build(app)?;
    let close_session = MenuItemBuilder::with_id("close_session", "Close Session")
        .accelerator("Cmd+W")
        .build(app)?;
    // Walk the Remote Hosts switcher (`remote/client.rs`). ⌥ because ⌘⇧[ ⌘⇧]
    // are projects and ⌘[ ⌘] instances; claimed in the webview too
    // (App.svelte::onGlobalKey).
    let next_host = MenuItemBuilder::with_id("next_host", "Next Host")
        .accelerator("Cmd+Alt+]")
        .build(app)?;
    let prev_host = MenuItemBuilder::with_id("prev_host", "Previous Host")
        .accelerator("Cmd+Alt+[")
        .build(app)?;
    let mut file_builder = SubmenuBuilder::new(app, "File")
        .item(&open_project)
        .item(&close_project)
        .separator()
        .item(&next_project)
        .item(&prev_project)
        .item(&move_project_left)
        .item(&move_project_right)
        .separator();
    // ⌘1–⌘9 switch to the Nth open project (tab-bar order), matching the
    // browser/terminal convention where ⌘N selects a tab.
    for n in 1..=9u8 {
        let item = MenuItemBuilder::with_id(format!("project_{n}"), format!("Project {n}"))
            .accelerator(format!("Cmd+{n}"))
            .build(app)?;
        file_builder = file_builder.item(&item);
    }
    let file_menu = file_builder
        .separator()
        .item(&new_session)
        .item(&new_codex_session)
        .item(&new_local_coder)
        .item(&new_terminal)
        .item(&close_session)
        .separator()
        .item(&next_host)
        .item(&prev_host)
        .build()?;

    // Edit: the predefined items macOS routes to the focused xterm textarea.
    let edit_menu = SubmenuBuilder::new(app, "Edit")
        .item(&PredefinedMenuItem::undo(app, None)?)
        .item(&PredefinedMenuItem::redo(app, None)?)
        .separator()
        .item(&PredefinedMenuItem::cut(app, None)?)
        .item(&PredefinedMenuItem::copy(app, None)?)
        .item(&PredefinedMenuItem::paste(app, None)?)
        .item(&PredefinedMenuItem::select_all(app, None)?)
        .build()?;

    // Session: rename, mute, message reader, focus navigation.
    let rename = MenuItemBuilder::with_id("rename", "Rename Session…")
        .accelerator("Cmd+R")
        .build(app)?;
    // Quit and relaunch the focused claude on the same row, resuming its
    // conversation — the one way to make a running instance re-read its
    // environment (a rotated token, a newly installed skill). ⌘⇧R sits beside
    // ⌘R the way ⌘⇧T sits beside ⌘T; the frontend confirms before killing.
    let restart = MenuItemBuilder::with_id("restart", "Restart Session…")
        .accelerator("Cmd+Shift+R")
        .build(app)?;
    // ⌘S: copy the focused claude's conversation into the repo's
    // mulpex/sessions/ (`saves.rs`). Instant; the claude keeps running.
    let save = MenuItemBuilder::with_id("save_session", "Save Session")
        .accelerator("Cmd+S")
        .build(app)?;
    // ⌘⌥S: hand the focused row's work to the other agent — "Continue in Codex"
    // from a claude, "Continue in Claude" from a codex (`handoff.rs`). Beside
    // ⌘S because it is a save that ends in the other agent picking it up.
    let continue_other = MenuItemBuilder::with_id("continue_other_agent", "Continue in Other Agent…")
        .accelerator("Cmd+Alt+S")
        .build(app)?;
    // ⌘L: the repo's saved sessions; Enter continues one.
    let load = MenuItemBuilder::with_id("load_session", "Load Session…")
        .accelerator("Cmd+L")
        .build(app)?;
    // A check item so the menu reports the *active* session's state; the
    // frontend keeps the tick in sync via `set_mute_menu_checked` whenever the
    // focus or the flag changes.
    let mute = CheckMenuItemBuilder::with_id(MUTE_ITEM_ID, "Mute Session")
        .accelerator("Cmd+M")
        .checked(false)
        .build(app)?;
    // Messages moved off ⌘M to make room for mute (⌘⇧M).
    let messages = MenuItemBuilder::with_id("messages", "Messages")
        .accelerator("Cmd+Shift+M")
        .build(app)?;
    // The side panel is always shown; one key per tab picks it (`rightPanel.ts`):
    // ⌘⇧B Board, ⌘⇧F Docs, ⌘⇧A Questions, ⌘⇧P Pins (Pin Selection), ⌘⇧E Explain. All
    // are claimed in the webview too (`App.svelte::onGlobalKey`), so a focused
    // terminal can't swallow them. Not ⌘⇧Q: on macOS that is the Apple menu's
    // Log Out, which AppKit matches before our menus and before the webview
    // sees the key (measured 2026-11-30: ⌘⇧Q opened the log-out dialog).
    let show_board = MenuItemBuilder::with_id("show_board", "Show Board")
        .accelerator("Cmd+Shift+B")
        .build(app)?;
    // The project's Docs & Sheets (`docs.rs`, `DocsTab.svelte`).
    let show_docs = MenuItemBuilder::with_id("show_docs", "Show Docs")
        .accelerator("Cmd+Shift+F")
        .build(app)?;
    let show_questions = MenuItemBuilder::with_id("show_questions", "Show First Question")
        .accelerator("Cmd+Shift+A")
        .build(app)?;
    // The project's roles (`roles.rs`, `RolesTab.svelte`). Also claimed in the
    // webview, like the other tabs' keys.
    let show_roles = MenuItemBuilder::with_id("show_roles", "Show Roles")
        .accelerator("Cmd+Shift+L")
        .build(app)?;
    // A chat about the focused claude's conversation, in Hebrew (`explain.rs`,
    // `ExplainTab.svelte`).
    let explain = MenuItemBuilder::with_id("explain", "Explain…")
        .accelerator("Cmd+Shift+E")
        .build(app)?;
    // Hands the focused claude a 0600 .env and types its path (`secrets.rs`).
    let secrets = MenuItemBuilder::with_id("secrets", "Secrets…")
        .accelerator("Cmd+K")
        .build(app)?;
    // ⌘⇧P: add the selection to the focused claude's pins (the side panel's
    // Pins tab), or with nothing selected show that tab (`pins.ts`). Also claimed in the webview (`App.svelte::onGlobalKey`),
    // whose ⌘P palette arm would otherwise take it.
    let pin = MenuItemBuilder::with_id("pin_selection", "Pin Selection")
        .accelerator("Cmd+Shift+P")
        .build(app)?;
    // ⌘⇧K: ask the focused claude to stop at a checkpoint, then /compact it and
    // tell it to continue (`lib/compact.ts`). Pressed again, it cancels. Also
    // claimed in the webview, like ⌘⇧P.
    let compact = MenuItemBuilder::with_id("request_compact", "Request Compact")
        .accelerator("Cmd+Shift+K")
        .build(app)?;
    // ⌘⌥W: ask the focused instance to check that nothing would be lost, then
    // close itself or say why not (`Core::wrap_up`). ⌘W's careful sibling. Also
    // claimed in the webview by `e.code`, like the other Option chords.
    let wrap_up = MenuItemBuilder::with_id("wrap_up", "Wrap Up")
        .accelerator("Cmd+Alt+W")
        .build(app)?;
    // The terminals nothing runs in, across every project (`idle.rs`).
    let close_idle = MenuItemBuilder::with_id("close_idle_terminals", "Close Idle Terminals…").build(app)?;
    // ⌘⇧D: ask every claude in every project one question (`broadcast.rs`).
    // Was ⌘⇧B until 2026-11-30; it is rarely used, so the Board took ⌘⇧B.
    // Also claimed in the webview, like ⌘⇧P.
    let ask_all = MenuItemBuilder::with_id("ask_all", "Ask All Claudes…")
        .accelerator("Cmd+Shift+D")
        .build(app)?;
    let next = MenuItemBuilder::with_id("next", "Next Session")
        .accelerator("Cmd+]")
        .build(app)?;
    let prev = MenuItemBuilder::with_id("prev", "Previous Session")
        .accelerator("Cmd+[")
        .build(app)?;
    // ⌘⇧↑ / ⌘⇧↓ slide the focused row in the sidebar, the Y-axis twin of
    // ⌘⇧← / ⌘⇧→ on the tab bar. Arrows for the same reason those are arrows —
    // a function key has no shifted character for AppKit to match instead.
    // Also claimed in the webview (`App.svelte::onGlobalKey`), because with the
    // terminal focused these are AppKit text-selection commands.
    let move_up = MenuItemBuilder::with_id("move_instance_up", "Move Instance Up")
        .accelerator("Cmd+Shift+Up")
        .build(app)?;
    let move_down = MenuItemBuilder::with_id("move_instance_down", "Move Instance Down")
        .accelerator("Cmd+Shift+Down")
        .build(app)?;
    // Sessions are navigated with ⌘[ / ⌘] only — ⌘1–9 belong to projects.
    let session_menu = SubmenuBuilder::new(app, "Session")
        .item(&rename)
        .item(&restart)
        .item(&save)
        .item(&continue_other)
        .item(&load)
        .item(&mute)
        .item(&messages)
        .item(&secrets)
        .item(&compact)
        .item(&wrap_up)
        .item(&close_idle)
        .item(&ask_all)
        .separator()
        .item(&show_board)
        .item(&show_docs)
        .item(&show_roles)
        .item(&show_questions)
        .item(&pin)
        .item(&explain)
        .separator()
        .item(&next)
        .item(&prev)
        .item(&move_up)
        .item(&move_down)
        .build()?;

    // Window: standard minimize/zoom. Minimize is a *custom* item rather than the
    // predefined one because muda hard-binds that to ⌘M with no way to override
    // the accelerator — and ⌘M is Mute Session here. Two items on one key means
    // the earlier menu (Session) silently wins while the Window menu goes on
    // advertising ⌘M, so this trades the shortcut for a menu that doesn't lie.
    // The item still minimizes; the frontend handles the id.
    let minimize = MenuItemBuilder::with_id("minimize", "Minimize").build(app)?;
    let window_menu = SubmenuBuilder::new(app, "Window")
        .item(&minimize)
        .item(&PredefinedMenuItem::maximize(app, None)?)
        .separator()
        .item(&PredefinedMenuItem::close_window(app, None)?)
        .build()?;

    // Local Coder (docs/local-coder.md). Invite… and Manage Keys… need the
    // admin key, which only the admin Mac has — elsewhere they are not shown.
    let lc_connect = MenuItemBuilder::with_id("local_coder_connect", "Connect…").build(app)?;
    let mut lc_builder = SubmenuBuilder::new(app, "Local Coder").item(&lc_connect);
    if crate::local_coder::is_admin() {
        let lc_invite = MenuItemBuilder::with_id("local_coder_invite", "Invite…").build(app)?;
        let lc_keys = MenuItemBuilder::with_id("local_coder_keys", "Manage Keys…").build(app)?;
        lc_builder = lc_builder.separator().item(&lc_invite).item(&lc_keys);
    }
    let local_coder_menu = lc_builder.build()?;

    MenuBuilder::new(app)
        .item(&app_menu)
        .item(&file_menu)
        .item(&edit_menu)
        .item(&session_menu)
        .item(&local_coder_menu)
        .item(&window_menu)
        .build()
}
