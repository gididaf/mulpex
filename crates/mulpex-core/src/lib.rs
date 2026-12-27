//! Headless coordination core shared by the Mulpex desktop app and the
//! `mulpex-helper` binary.
//!
//! This crate carries everything that is UI-independent and was ported verbatim
//! from the original terminal-UI mulpex: the file-locking hook coordinator
//! (`hook`), the inner MCP coordination-hub server (`mcp`), per-project session
//! persistence (`persist`), the shell-terminal transcript format the app writes
//! and the helper reads (`termlog`), the workspace registry + address grammar
//! that let an instance message one in another open project (`registry`), and the
//! static `--settings` / `--mcp-config` templates (`config`). It links no
//! GUI/terminal dependencies so the helper binary the child `claude` processes
//! exec stays tiny and fast.

// `mcp.rs`'s tool list is one `json!` literal, deeper than the default 128.
#![recursion_limit = "256"]

pub mod agent;
pub mod codex;
pub mod codex_replace;
pub mod config;
pub mod doclink;
pub mod hook;
pub mod listen;
pub mod mcp;
pub mod persist;
pub mod questions;
pub mod registry;
pub mod remote;
pub mod roles;
pub mod rules;
pub mod secrets;
pub mod send;
pub mod state_dir;
pub mod statusline;
pub mod termlog;
pub mod wrapup;

/// Mulpex's persistent home: recents/open-project lists and the per-project
/// session stores. A **debug build uses `~/.mulpex-dev`** so `tauri dev` never
/// sees (or rewrites) the live app's projects and sessions — the two builds run
/// side by side without contaminating each other. `MULPEX_HOME` overrides both
/// ways (point a dev build at the real data, or a release build at a sandbox).
/// Release-script assets (`~/.mulpex/signing`, `updater.key`) are not read by
/// the app and deliberately stay on the literal path.
pub fn mulpex_home() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("MULPEX_HOME") {
        if !dir.is_empty() {
            return std::path::PathBuf::from(dir);
        }
    }
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    home.join(if cfg!(debug_assertions) { ".mulpex-dev" } else { ".mulpex" })
}

/// Prefix marker on any prompt Mulpex itself injects into a `claude` session's
/// stdin (currently the hub-listener bootstrap). The `UserPromptSubmit` hook keys
/// off it to avoid overwriting the sidebar task with our plumbing text. The
/// injected prompt in `src-tauri`'s `pty.rs` must begin with this exact string.
pub const MULPEX_SENTINEL: &str = "[mulpex:hub]";

/// Where an instance asks Mulpex to name its own sidebar row (`hub_set_name`):
/// one file per instance under `<state_dir>/namereq/`, holding the label. Written
/// by the helper, consumed by the app's poll loop (`Core::process_name_requests`).
pub fn name_request_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(NAMEREQ_DIR).join(id.to_string())
}

/// One "Ask All Claudes" round (⌘⇧D): `<state_dir>/broadcast/<bid>/`. The app
/// writes `open` there when it sends the question; `hub_reply_broadcast` writes
/// `<id>.json` beside it. `None` for an id that is not a plain token, so a reply
/// can never name a path outside the dir.
pub fn broadcast_dir(state_dir: &std::path::Path, bid: &str) -> Option<std::path::PathBuf> {
    let ok = !bid.is_empty()
        && bid.len() <= 64
        && bid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    ok.then(|| state_dir.join(BROADCAST_DIR).join(bid))
}

/// See `broadcast_dir`.
pub const BROADCAST_DIR: &str = "broadcast";

/// The flag that records "this row has a name, stop asking" — read by the
/// `UserPromptSubmit` hook (`hook::instance_named`), written by whichever side
/// settled it: the instance naming itself, or the app when the *user* renames the
/// row (⌘R) or a restored session comes back already named.
pub fn named_flag_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(NAMED_DIR).join(id.to_string())
}

/// A spawned child's task-delivery verdict: `<state_dir>/spawning/<id>`, holding
/// `pending` (created, not started yet), `failed` (never began a turn) or
/// `partial` (began a turn, but on text that is not what Mulpex sent). Absent
/// means delivered and verified. Written by the app's watchdog and by the child's
/// own `UserPromptSubmit` hook; read by `mcp::delivery_of` to answer `hub_spawn`.
pub fn spawn_delivery_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(SPAWNING_DIR).join(id.to_string())
}

/// The exact prompt Mulpex put on a spawned child's command line, so the child's
/// own hook can check what it ACTUALLY received against it.
///
/// This exists because the previous delivery mechanism failed silently. The task
/// was typed into the child's TUI, `claude` capped the paste at one tty read
/// (measured: 1022 characters, whatever the input size), and every signal said
/// success — a turn had genuinely started, just on the first kilobyte of the
/// brief. The `UserPromptSubmit` hook is the ONLY place in the system that sees
/// what the child really got, so it is the only place that can tell delivery from
/// the appearance of delivery. Delivery is argv now and cannot truncate, but the
/// check stays: it is what turns a future silent corruption into a loud one.
pub fn spawn_expected_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(SPAWNING_DIR).join(format!("{id}.expected"))
}

/// The flag that says "this child was resumed in place (⌘⇧R), so the orphaned
/// background task it is about to be told about is *expected*". Written by the app
/// in `Core::restart_instance`, consumed-and-deleted by the `UserPromptSubmit`
/// hook (`hook::take_resumed_in_place`).
///
/// It exists because the two ways a `claude` gets `--resume`d need opposite
/// answers to the same notification. An app launch builds a **fresh** `state_dir`,
/// so the inbox is empty and the wake carries nothing to act on — it is pure
/// restart noise and is blocked. ⌘⇧R reuses the **same** `state_dir` and
/// deliberately keeps the inbox while clearing `armed/<id>`, so that same wake is
/// the only thing that re-arms the listener and drains any mail waiting for it.
/// Blocking it there would leave the restarted instance unarmed and its mail
/// undelivered, with nothing anywhere to say so.
pub fn resumed_in_place_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(RESUMED_DIR).join(id.to_string())
}

/// The mark that says "the USER just submitted a real prompt to this instance":
/// `<state_dir>/userprompt/<id>`, written by the `UserPromptSubmit` hook and
/// consumed-and-deleted by the host's poll loop, which unmutes the row.
///
/// The hook is the only place that can tell a user prompt from the runtime
/// injecting a turn — a `<task-notification>` (a hub wake, a finished background
/// job) fires `UserPromptSubmit` identically, and unmuting on one would undo the
/// user's ⌘M the moment a peer messaged the instance, which is the opposite of
/// what mute is for. So the mark is written only where `system_turn` is false;
/// no reader has to re-derive that distinction.
pub fn user_prompt_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(USERPROMPT_DIR).join(id.to_string())
}

/// Whether claude#id's `working` means only "its turn ended with background
/// work still running" (a dev server, a background agent) rather than a turn in
/// progress. `Stop` writes `bg/<id>` AFTER the status file, and anything that
/// starts a turn or runs a tool rewrites the status — so a flag no older than
/// the status is a turn that ended. Same-machine mtimes, so no clock skew; a
/// heuristic all the same, used only to allow ⌘S (which stops that background
/// work along with the claude).
pub fn only_background_work(state_dir: &std::path::Path, id: usize) -> bool {
    let mtime = |p: std::path::PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    match (
        mtime(state_dir.join("bg").join(id.to_string())),
        mtime(state_dir.join(id.to_string())),
    ) {
        (Some(flag), Some(status)) => flag >= status,
        _ => false,
    }
}

/// Why closing `claude#id` right now would interrupt work in progress, or `None`
/// if it is safely idle. The refusal `hub_close` reports when it was called
/// without `force`.
///
/// It lives here rather than in either frontend because both of them answer this
/// question — the desktop app's poll loop and the `mpx` daemon each apply the
/// same request — and a policy about when it is safe to kill someone's work is
/// exactly the kind of thing that must not drift between two copies.
///
/// **The delivery mark is checked before the status, and that order is the whole
/// point.** A just-spawned instance whose task has not been typed in yet has
/// written no status file at all, and a *missing* status file reads as `waiting`
/// — the same word an idle instance gets. Going by status alone, the one moment a
/// worker is least safe to close (its brief still in flight) is indistinguishable
/// from the moment it is most safe. `spawning/<id>` is what separates them.
pub fn close_busy_reason(state_dir: &std::path::Path, id: usize) -> Option<String> {
    let delivery = std::fs::read_to_string(spawn_delivery_path(state_dir, id))
        .ok()
        .map(|s| s.trim().to_string());
    if delivery.as_deref() == Some("pending") {
        return Some(format!(
            "{} was spawned with a task that has not reached it yet — it is still \
             starting up, not idle, and closing it now would lose the brief. Wait for it to \
             begin, or pass force: true.",
            addr(state_dir, id)
        ));
    }
    let status = std::fs::read_to_string(state_dir.join(id.to_string()))
        .ok()
        .map(|w| w.trim().to_string());
    if status.as_deref() == Some("working") {
        return Some(format!(
            "{} is mid-turn — closing it now would kill the task it is running. Wait \
             for it to finish (hub_instances shows when it goes idle), or pass force: true if \
             you mean to interrupt it.",
            addr(state_dir, id)
        ));
    }
    None
}

/// These live here, next to `MULPEX_SENTINEL`, for the same reason: they are
/// a contract between two *processes*, so a copy in each would be a contract that
/// can silently drift out of agreement.
pub const NAMEREQ_DIR: &str = "namereq";
pub const RESUMED_DIR: &str = "resumed";
pub const SPAWNING_DIR: &str = "spawning";
pub const NAMED_DIR: &str = "named";
/// `userprompt/<id>` = the user (not the runtime) just submitted a prompt to that
/// instance. See `user_prompt_path`.
pub const USERPROMPT_DIR: &str = "userprompt";
/// `relisten/<id>` = the task ids of hub listeners the `Stop` hook found in a
/// state only it can see: running, but not refreshing `armed/<id>` (a listener
/// armed from a stale copy of the command), or simply more than one of them.
/// `UserPromptSubmit` turns it into a repair instruction and consumes it.
pub const RELISTEN_DIR: &str = "relisten";
/// `pids/<id>` = the pid of the `claude` serving that instance, written by the
/// spawner. The hub listener reads it to notice its owner died — it runs in its
/// own process group with no controlling terminal, so no signal the app sends can
/// reach it (`listen.rs`).
pub const PIDS_DIR: &str = "pids";
/// `listeners/<id>` = the pid of the hub listener currently serving that
/// instance, so a second one stands down instead of doubling every wake-up.
pub const LISTENERS_DIR: &str = "listeners";
/// `watching/<id>` = that instance ended its turn holding a **watcher** — its
/// hub listener, an agentalk poll loop, anything in `watchers.txt`.
///
/// Separate from `bg/<id>` because the two facts have opposite consequences and
/// only the app can hold both: a watcher is not work in flight, so the status
/// word is `waiting` (a green, honestly-idle row), but a restart would still
/// kill the `claude` and drop whatever the watcher is attached to — a live
/// agentalk channel — so the updater's busy guard must keep counting it.
/// Written by `hook::stop`, read by `state::hub_snapshot`.
pub const WATCHING_DIR: &str = "watching";

/// `bgseen/<id>` = JSON: the non-watcher background tasks that instance ended
/// its last turn holding, each with the time it was first seen, plus the
/// commands it has already been told about. Feeds the one-time "this task has
/// kept your row WORKING for 10 minutes — is it a watcher?" hint
/// (`hook::long_runner_hint`). Written by `hook::stop`, read by
/// `hook::userpromptsubmit`.
pub const BGSEEN_DIR: &str = "bgseen";

/// `ctx/<id>` = how full that instance's context window is, in percent, as
/// Claude Code itself reports it to a statusline command
/// (`context_window.used_percentage`). Written by `statusline::run`.
pub const CTX_DIR: &str = "ctx";

/// `board_on` exists while the project's Board is in use (has columns), holding its columns (one
/// per line, with the user's descriptions) — written by the app
/// (`Core::sync_board_flag`), read by `hook::userpromptsubmit`, which then
/// carries `rules::BOARD_RULE` and the columns on every turn of every claude.
pub const BOARD_ON_FILE: &str = "board_on";

/// `compactreq/<id>` = where that instance's ⌘⇧K compact request stands, one
/// word: `requested` (the hook tells claude to stop at a checkpoint on every tool
/// call), `compacting` (the app typed `/compact`), `resume` (the compaction's
/// `SessionStart` arrived; the app types the resume prompt next). Absent = none.
/// Written by the app and by `hook::sessionstart`, read by both.
pub const COMPACTREQ_DIR: &str = "compactreq";

/// `compactreq/<id>` for one instance.
pub fn compactreq_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(COMPACTREQ_DIR).join(id.to_string())
}

/// `closeself/<id>` = that instance asked to close ITSELF (`hub_close` naming its
/// own row). One word: `pending` (written by the helper's `hub_close`; the turn
/// that called it is still running), `ready` (written by `hook::stop` once that
/// turn really ended idle). The app closes a `ready` row on its next poll tick
/// (`Core::process_self_closes`) — the same `Core::close` ⌘W takes. Deferred
/// to the turn's end because killing the caller inside the call would lose its
/// reply and whatever it was about to say.
pub const CLOSESELF_DIR: &str = "closeself";

/// `closeself/<id>` for one instance.
pub fn closeself_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(CLOSESELF_DIR).join(id.to_string())
}

/// A `closeself/<id>` mark, read. The file is one word — `pending` or `ready` —
/// optionally followed by the number of the instance that asked for the close
/// when it was ANOTHER instance (`pending 2`): `hub_close` on a busy claude
/// schedules its close for the end of its turn through this same mark, and the
/// app names the closer on the countdown and cancels the close if the user
/// types to the row. No number = the claude closed itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloseMark {
    pub ready: bool,
    pub by: Option<usize>,
}

impl CloseMark {
    pub fn parse(text: &str) -> Option<CloseMark> {
        let mut words = text.split_whitespace();
        let ready = match words.next()? {
            "pending" => false,
            "ready" => true,
            _ => return None,
        };
        let by = words.next().and_then(|w| w.parse::<usize>().ok());
        Some(CloseMark { ready, by })
    }

    pub fn render(&self) -> String {
        let word = if self.ready { "ready" } else { "pending" };
        match self.by {
            Some(by) => format!("{word} {by}"),
            None => word.to_string(),
        }
    }
}

/// `closeself/<id>`, read and parsed. `None` = no close is scheduled.
pub fn read_close_mark(state_dir: &std::path::Path, id: usize) -> Option<CloseMark> {
    CloseMark::parse(&std::fs::read_to_string(closeself_path(state_dir, id)).ok()?)
}

/// Write `closeself/<id>`.
pub fn write_close_mark(state_dir: &std::path::Path, id: usize, mark: CloseMark) -> std::io::Result<()> {
    let path = closeself_path(state_dir, id);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, mark.render())
}

/// `compacting/<id>` for one instance — the hook's own PreCompact→SessionStart
/// flag (`hook::precompact`). The app reads it to tell a compaction that ran from
/// one Claude Code refused.
pub fn compacting_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join("compacting").join(id.to_string())
}

/// `ctx/<id>` for one instance.
pub fn ctx_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(CTX_DIR).join(id.to_string())
}

/// `deaf/<id>` exists while that claude's hub listener has been down for at
/// least `DEAF_AFTER` — a peer's mail will sit in its inbox until its next turn.
/// Written (and removed) by the app's poll loop (`Core::refresh_deaf`), the one
/// place that knows how long a listener has been down; read by `mcp.rs` so a
/// sender learns it from `hub_send` and `hub_instances`. The file holds the unix
/// second the listener was first seen down.
///
/// Why this exists: a plugin monitor that exits is never restarted by Claude
/// Code, and the fallback (a model-armed Monitor) dies after 30 minutes. On
/// 2026-11-04 monorepo#1/#3/#4 sat deaf for hours with mail waiting and nothing
/// anywhere said so. → docs/hub.md
pub const DEAF_DIR: &str = "deaf";

/// How long a claude's listener must be down before it counts as deaf. Wide
/// enough that a fresh spawn (listener up in ~1 s) or a Monitor's 30-minute
/// expiry followed by the re-arm turn never flashes the mark.
pub const DEAF_AFTER_SECS: u64 = 60;

/// `deaf/<id>` for one instance.
pub fn deaf_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(DEAF_DIR).join(id.to_string())
}

/// Whether the app has marked `claude#id` deaf (`DEAF_DIR`).
pub fn is_deaf(state_dir: &std::path::Path, id: usize) -> bool {
    deaf_path(state_dir, id).exists()
}

/// `watching/<id>` for one instance.
pub fn watching_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(WATCHING_DIR).join(id.to_string())
}

/// `sessionid/<id>` = the uuid of the transcript that instance's `claude` is
/// **actually writing to**, taken from the `transcript_path` every hook payload
/// carries.
///
/// Mulpex mints a uuid, spawns with `--session-id`, and restores with
/// `--resume <that uuid>` — so the store has only ever held the id Mulpex *asked
/// for*, never the one the conversation ended up under. The two can diverge:
/// warweb#75 spent Sep 14–19 2026 in
/// `c30f48b2-ac30-4fad-8d29-4cf92cd5a7b9.jsonl` while every record after
/// 2026-09-17T17:22 was stamped `session_id: 7c1591ba-…`, the id Mulpex had
/// spawned it with and dutifully saved. The next launch resumed `7c1591ba` — a
/// file Claude Code never created — and the row came back "failed to start"
/// with a 64 MB conversation sitting intact on disk under the other name.
///
/// The filename is the declared contract; our minted id is an assumption. So
/// the hook reports the filename and the app believes it.
pub const SESSIONID_DIR: &str = "sessionid";

/// `sessionid/<id>` for one instance.
pub fn session_id_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(SESSIONID_DIR).join(id.to_string())
}

/// `dialog/<id>.json` = the dialog instance `id` last held up for the user:
/// `{"tool": "AskUserQuestion" | "ExitPlanMode", "input": <tool input>}`,
/// written by the `askq` / `plan` hooks. Remote Control draws it as buttons on
/// the phone. Only meaningful while the instance's status is `needs` — those
/// two hooks are the only writers of `needs` besides the plan dialog's own
/// permission notification — so a stale file from an escaped dialog is
/// harmless and is simply overwritten by the next one.
pub const DIALOG_DIR: &str = "dialog";

/// `dialog/<id>.json` for one instance.
pub fn dialog_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(DIALOG_DIR).join(format!("{id}.json"))
}

/// `quietturn/<id>` = this turn is, so far, nothing but the instance re-arming
/// its own hub listener — so it must leave no trace in the UI.
///
/// The listener is a `Monitor`, and Claude Code caps every Monitor at 30 minutes
/// (v2.1.271, 2026-09-14; the schema still advertises `maximum: 3600000` and
/// silently clamps to `1800000`, measured 2026-09-19). So every instance is woken
/// twice an hour by an expiry it can do nothing about, re-arms, and stops. That
/// wake is a real turn: it flips the sidebar dot to `working` for a few seconds.
/// Five instances is ~480 of those a day, and not one of them means anything.
/// (It also used to hand each one to the Explainer, a Sonnet call apiece; the
/// Explainer is gone — `/explain` replaced it — and the dot is what is left.)
///
/// The expiry is Anthropic's; the *noise* was ours. This marker is what makes a
/// re-arm-only turn silent: written when a `<task-notification>` turn starts,
/// **cleared by the first tool call that is not the re-arm**, and cleared at
/// `Stop`. While it stands, `posttooluse` leaves the dot alone for the re-arm —
/// a wake that reads its inbox and acts on mail clears the marker on that very
/// first call and shows as normal.
pub const QUIETTURN_DIR: &str = "quietturn";

/// `quietturn/<id>` for one instance.
pub fn quiet_turn_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(QUIETTURN_DIR).join(id.to_string())
}

/// `agents/<id>` = which agent that row runs, written by the app at spawn:
/// `codex`, or absent for a claude (every row from before Codex support).
/// The helper reads it to label rows `codex#N` (docs/codex.md).
pub const AGENTS_DIR: &str = "agents";
/// `transcript/<id>` = the absolute path of a codex's rollout file, from the
/// `transcript_path` of its hook payloads. A rollout is not named by its id
/// alone, so the app cannot derive it the way it does a claude's transcript.
pub const TRANSCRIPT_DIR: &str = "transcript";
/// `agentready/<id>` = the codex has a thread id and its hooks work (touched by
/// its `SessionStart`, which Codex fires only at the first prompt).
pub const AGENTREADY_DIR: &str = "agentready";
/// `wake/<id>.ack` (mtime = the codex's own `UserPromptSubmit` saw a wake
/// line) and `wake/<id>.log` (the app's ring ledger).
pub const WAKE_DIR: &str = "wake";

/// `agents/<id>` for one instance.
pub fn agents_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(AGENTS_DIR).join(id.to_string())
}

/// The agent a row runs, per `agents/<id>`. Missing or unreadable → Claude.
pub fn agent_of(state_dir: &std::path::Path, id: usize) -> agent::Agent {
    std::fs::read_to_string(agents_path(state_dir, id))
        .ok()
        .and_then(|s| agent::Agent::parse(&s))
        .unwrap_or_default()
}

/// The written address of a row: `claude#3`, `codex#3` or `local#3`.
pub fn addr(state_dir: &std::path::Path, id: usize) -> String {
    format!("{}#{id}", agent_of(state_dir, id).word())
}

/// `transcript/<id>` for one instance.
pub fn transcript_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(TRANSCRIPT_DIR).join(id.to_string())
}

/// `agentready/<id>` for one instance.
pub fn agentready_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(AGENTREADY_DIR).join(id.to_string())
}

/// `wake/<id>.ack` for one instance.
pub fn wake_ack_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(WAKE_DIR).join(format!("{id}.ack"))
}

/// `wake/<id>.log` for one instance.
pub fn wake_log_path(state_dir: &std::path::Path, id: usize) -> std::path::PathBuf {
    state_dir.join(WAKE_DIR).join(format!("{id}.log"))
}

/// The conversation uuid a `transcript_path` names — its file stem.
///
/// Returns `None` for anything that is not a plain `<uuid>.jsonl`, because the
/// value's only use is as a `--resume` argument: a stem we cannot recognise is
/// worse than none, since recording it would overwrite the id that at least
/// might still work.
pub fn uuid_from_transcript_path(path: &str) -> Option<String> {
    let stem = std::path::Path::new(path).file_stem()?.to_str()?;
    let shape = [8usize, 4, 4, 4, 12];
    let mut parts = stem.split('-');
    for want in shape {
        let part = parts.next()?;
        if part.len() != want || !part.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
    }
    if parts.next().is_some() {
        return None;
    }
    Some(stem.to_string())
}

#[cfg(test)]
mod tests {
    /// `closeself/<id>`: the words the helper wrote before scheduled closes
    /// existed still read the same, and a closer number round-trips.
    #[test]
    fn close_mark_round_trips_and_reads_the_old_words() {
        assert_eq!(CloseMark::parse("pending"), Some(CloseMark { ready: false, by: None }));
        assert_eq!(CloseMark::parse("ready\n"), Some(CloseMark { ready: true, by: None }));
        assert_eq!(CloseMark::parse("pending 7"), Some(CloseMark { ready: false, by: Some(7) }));
        assert_eq!(CloseMark::parse("bogus"), None);
        assert_eq!(CloseMark::parse(""), None);
        for m in [CloseMark { ready: true, by: Some(3) }, CloseMark { ready: false, by: None }] {
            assert_eq!(CloseMark::parse(&m.render()), Some(m));
        }
        assert_eq!(CloseMark { ready: false, by: None }.render(), "pending");
    }

    use super::*;

    /// `Stop` writes `bg/<id>` after the status, so that reads as "turn over,
    /// background work left"; any later status write (a new turn) undoes it.
    #[test]
    fn only_background_work_follows_write_order() {
        let dir = std::env::temp_dir().join(format!("mulpex-onlybg-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("bg")).unwrap();
        let status = dir.join("4");
        let flag = dir.join("bg").join("4");
        let pause = || std::thread::sleep(std::time::Duration::from_millis(5));

        std::fs::write(&status, "working").unwrap();
        assert!(!only_background_work(&dir, 4), "no flag at all");
        pause();
        std::fs::write(&flag, "").unwrap();
        assert!(only_background_work(&dir, 4), "Stop's order: status, then flag");
        pause();
        std::fs::write(&status, "working").unwrap();
        assert!(!only_background_work(&dir, 4), "a new turn rewrote the status");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The one case worth pinning: a spawned instance whose task is still in
    /// flight reads `waiting` exactly like an idle one — a missing status file
    /// IS `waiting` — so the delivery mark has to be what separates them. Drop
    /// that check and `hub_close` cheerfully kills the worker it just created,
    /// a moment before its brief arrives, and reports success.
    #[test]
    fn a_spawn_still_in_flight_is_busy_even_though_it_looks_idle() {
        let dir = std::env::temp_dir().join(format!(
            "mulpex-busy-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join(SPAWNING_DIR)).unwrap();

        // Nothing on disk at all: never spawned with a task, never took a turn.
        assert_eq!(close_busy_reason(&dir, 1), None);

        // Spawned, task not delivered yet — and still no status file.
        std::fs::write(spawn_delivery_path(&dir, 1), "pending").unwrap();
        assert!(close_busy_reason(&dir, 1).unwrap().contains("has not reached it yet"));

        // Delivered (the mark is removed) and idle.
        std::fs::remove_file(spawn_delivery_path(&dir, 1)).unwrap();
        std::fs::write(dir.join("1"), "waiting").unwrap();
        assert_eq!(close_busy_reason(&dir, 1), None);

        // Blocked on the user is NOT busy: it is going nowhere until someone
        // answers it, which is precisely when closing it is the right call.
        std::fs::write(dir.join("1"), "needs").unwrap();
        assert_eq!(close_busy_reason(&dir, 1), None);

        std::fs::write(dir.join("1"), "working").unwrap();
        assert!(close_busy_reason(&dir, 1).unwrap().contains("mid-turn"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod agent_file_tests {
    /// A local coder's row is addressed `local#N` from `agents/<id>`, while
    /// its helper (no `MULPEX_AGENT`) speaks the Claude dialect.
    #[test]
    fn a_local_row_reads_back_as_local() {
        let dir = std::env::temp_dir().join(format!("mulpex-agentfile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(super::AGENTS_DIR)).unwrap();
        std::fs::write(super::agents_path(&dir, 4), "local").unwrap();
        assert_eq!(super::agent_of(&dir, 4), crate::agent::Agent::Local);
        assert_eq!(super::addr(&dir, 4), "local#4");
        assert_eq!(super::addr(&dir, 5), "claude#5");
        assert_eq!(crate::agent::Agent::Local.cli(), crate::agent::Agent::Claude);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
