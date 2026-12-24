//! The `mulpex hook` subcommand — the enforcement half of the file-locking
//! coordinator. Mulpex spawns each `claude` with `--settings` hooks that invoke
//! this same binary as `mulpex hook <event>`. The hook reads the tool-call JSON
//! on stdin and the instance identity from the environment, then implements a
//! per-file **semaphore** so two parallel instances never edit the same file at
//! once.
//!
//! - `pretooluse` fires *before* an edit runs. For Write/Edit/MultiEdit/
//!   NotebookEdit it ATOMICALLY acquires the lock for the target file (an
//!   `O_EXCL` create, the single-syscall test-and-set) before the edit happens:
//!   free or already self-held → allow; held by another instance → deny, naming
//!   the holder. For Bash (whose target file we can't know) it best-effort denies
//!   only when the command names a path another instance currently holds. On an
//!   allowed edit of a file a *different* instance changed earlier this session
//!   it injects an awareness note so the new editor reads the current state.
//! - `stop` fires when an instance finishes its turn: if it still has unread hub
//!   mail it BLOCKS the stop (the model continues and reads its inbox), so no turn
//!   ends with unhandled coordination messages; otherwise it releases every lock
//!   that instance holds (per-turn lifetime) and writes its `waiting` status word.
//! - `posttooluse` keeps the `working` status word and nudges the instance mid-turn
//!   (each deduped) to read newly-arrived hub mail, to drop coordination with a peer
//!   that has closed, and to name its own sidebar row if it still hasn't.
//!
//! Identity/coordination come from env vars set at spawn (`MULPEX_INSTANCE_ID`,
//! `MULPEX_STATE_DIR`, `MULPEX_PROJECT_DIR`), inherited by the hook process. The
//! lock table lives under `$MULPEX_STATE_DIR/locks/` (one `O_EXCL` file per
//! locked path) and the edit ledger under `history/`, keyed by an FNV-1a hash of
//! the canonical absolute path. Every decision **fails open** (allow) on any
//! error, so a coordinator bug can never wedge a Claude session.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::agent::Agent;
use crate::persist::fnv1a;

/// Hard ceiling on how long a blocked edit waits for a *continuously-hot* holder
/// before proceeding contended (allow-with-awareness, never a deny). In practice
/// the idle-lease (`LOCK_IDLE`) frees a file long before this — a waiter only
/// nears this ceiling when the holder is genuinely editing the *same* file over
/// and over for minutes, where blocking is correct. The model burns no tokens
/// while a hook blocks (it's idle awaiting the tool result), so the wait is
/// near-free. Kept well under Claude Code's PreToolUse hook timeout (a timeout
/// would *allow* the edit) — see the matcher's `timeout` in app.rs.
const LOCK_WAIT: Duration = Duration::from_secs(240);

/// Idle-lease window: a lock is held for the holder's whole turn, but its `ts` is
/// **heartbeated** every time the holder actually touches that file. A waiter
/// reclaims a lock whose `ts` is older than this — i.e. the holder acquired it
/// but has moved on to other files this turn, so there's no reason to block for
/// the rest of their turn. This makes block time track *real file activity*, not
/// turn length. If the holder later re-edits the reclaimed file from a stale
/// buffer, Claude Code's own "file modified since read" check + the HUB_RULES
/// re-read nudge self-heal it in one cycle (see term_session.rs).
const LOCK_IDLE: Duration = Duration::from_secs(30);

/// How often the waiting edit re-checks whether the lock has been released (the
/// holder's `Stop` hook deletes it) or gone idle. A small local poll, only while
/// blocked.
const LOCK_POLL: Duration = Duration::from_millis(400);

/// Entry point for `mulpex hook <event>`. Decisions are emitted to stdout; this
/// always returns `Ok` (the process then exits) — failing open on any problem.
pub fn run(args: &[String]) -> anyhow::Result<()> {
    let Some(ctx) = Ctx::from_env() else {
        return Ok(()); // no coordination context → allow silently
    };
    match args.first().map(String::as_str).unwrap_or("") {
        "pretooluse" => pretooluse(&ctx),
        "posttooluse" => posttooluse(&ctx),
        "askq" => askq(&ctx),
        "plan" => plan(&ctx),
        "stop" => stop(&ctx),
        "notification" => notification(&ctx),
        "precompact" => precompact(&ctx),
        "sessionstart" => sessionstart(&ctx),
        "userpromptsubmit" => userpromptsubmit(&ctx),
        // Codex only: Claude Code ends a compaction with `SessionStart[compact]`.
        "postcompact" => postcompact(&ctx),
        _ => Ok(()),
    }
}

/// Per-invocation context derived from the environment. Shared by the hook
/// (`hook.rs`) and the hub MCP server (`mcp.rs`), since both key off the same
/// instance identity and on-disk state laid out under `state_dir`.
pub(crate) struct Ctx {
    pub(crate) instance: usize,
    pub(crate) state_dir: PathBuf,
    /// Canonicalized project dir; only paths inside it are coordinated.
    pub(crate) project_dir: PathBuf,
    pub(crate) locks_dir: PathBuf,
    pub(crate) history_dir: PathBuf,
    /// One line per instance: its current task (auto from prompt + hub_set_focus).
    pub(crate) tasks_dir: PathBuf,
    /// `inbox/<id>/<uuid>` message files, one dir per recipient instance.
    pub(crate) inbox_dir: PathBuf,
    /// `waiting/<id>` = "<basename>\t<holder>" while this instance is blocked
    /// waiting for a locked file (for the UI's ⏳ indicator).
    pub(crate) waiting_dir: PathBuf,
    /// `bg/<id>` exists while this instance ended a turn with background work
    /// still running — a background agent or a `run_in_background` shell. It is
    /// the only way the idle notification can tell "waiting for the user" from
    /// "waiting for its own agent"; see `notification`.
    pub(crate) bg_dir: PathBuf,
    /// `compacting/<id>` holds the compaction `trigger` ("manual"/"auto") between
    /// `PreCompact` and the `SessionStart` that ends it. Same job as `bg_dir`:
    /// compaction can run for minutes with no hook in between, so without it the
    /// 60 s idle notification lands mid-compaction and reports "needs you".
    pub(crate) compacting_dir: PathBuf,
    /// Which agent this helper serves (`MULPEX_AGENT`; missing → Claude), so the
    /// handlers can speak its dialect. See `docs/codex.md`.
    pub(crate) agent: Agent,
}

impl Ctx {
    pub(crate) fn from_env() -> Option<Self> {
        let instance: usize = std::env::var("MULPEX_INSTANCE_ID").ok()?.parse().ok()?;
        let state_dir = PathBuf::from(std::env::var_os("MULPEX_STATE_DIR")?);
        let project_raw = std::env::var_os("MULPEX_PROJECT_DIR")?;
        let project_dir =
            std::fs::canonicalize(&project_raw).unwrap_or_else(|_| PathBuf::from(project_raw));
        let locks_dir = state_dir.join("locks");
        let history_dir = state_dir.join("history");
        let tasks_dir = state_dir.join("tasks");
        let inbox_dir = state_dir.join("inbox");
        let waiting_dir = state_dir.join("waiting");
        let bg_dir = state_dir.join("bg");
        let compacting_dir = state_dir.join("compacting");
        let _ = std::fs::create_dir_all(&locks_dir);
        let _ = std::fs::create_dir_all(&history_dir);
        let _ = std::fs::create_dir_all(&tasks_dir);
        let _ = std::fs::create_dir_all(&inbox_dir);
        let _ = std::fs::create_dir_all(&waiting_dir);
        let _ = std::fs::create_dir_all(&bg_dir);
        let _ = std::fs::create_dir_all(&compacting_dir);
        Some(Ctx {
            instance,
            state_dir,
            project_dir,
            locks_dir,
            history_dir,
            tasks_dir,
            inbox_dir,
            waiting_dir,
            bg_dir,
            compacting_dir,
            agent: Agent::from_env(),
        })
    }

    pub(crate) fn id_str(&self) -> String {
        self.instance.to_string()
    }

    /// How another row of this project is written: `claude#3` or `codex#3`.
    pub(crate) fn addr_of(&self, id: &str) -> String {
        match id.parse::<usize>() {
            Ok(n) => crate::addr(&self.state_dir, n),
            Err(_) => format!("claude#{id}"),
        }
    }
}

/// Handle a PreToolUse event: dispatch on the tool name.
fn pretooluse(ctx: &Ctx) -> anyhow::Result<()> {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return Ok(());
    }
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&input) else {
        return Ok(());
    };
    let tool = json.get("tool_name").and_then(|v| v.as_str()).unwrap_or("");
    let tool_input = json.get("tool_input");

    match tool {
        "Bash" => {
            let cmd = tool_input
                .and_then(|t| t.get("command"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            bash_guard(ctx, cmd);
        }
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
            if let Some(fp) = tool_input
                .and_then(|t| t.get("file_path"))
                .and_then(|v| v.as_str())
            {
                edit_guard(ctx, fp);
            }
        }
        // Codex edits through one tool, with the targets inside the patch text.
        "apply_patch" => {
            let patch = tool_input
                .and_then(|t| t.get("command").and_then(|v| v.as_str()).or_else(|| t.as_str()))
                .unwrap_or("");
            patch_guard(ctx, patch);
        }
        // Reading a file another instance is actively editing would give a STALE
        // snapshot — and Claude Code then rejects the follow-up edit with "file
        // modified since read", pre-empting our lock and causing a churn. So we
        // make the read WAIT for the holder's turn to end, then read the final
        // content, so the subsequent edit applies cleanly in one shot.
        "Read" => {
            if let Some(fp) = tool_input
                .and_then(|t| t.get("file_path"))
                .and_then(|v| v.as_str())
            {
                read_guard(ctx, fp);
            }
        }
        _ => {}
    }
    Ok(())
}

/// Gate a Read of a file another instance is actively editing: WAIT until their
/// turn ends (lock released) so the read returns the final content, then allow.
/// A read never denies — past the budget (or if the holder is blocked on the
/// user) it simply allows, falling back to a possibly-stale read.
fn read_guard(ctx: &Ctx, file_path: &str) {
    let Some(path) = canonical_target(ctx, file_path) else {
        return;
    };
    if !path.starts_with(&ctx.project_dir) {
        return; // outside the project → uncoordinated, allow
    }
    let key = format!("{:016x}", fnv1a(path.to_string_lossy().as_bytes()));
    let lock_file = ctx.locks_dir.join(&key);
    wait_until_free(ctx, &lock_file, &path);
    // No output → allow.
}

/// Block until `lock_file` is free (or held by us), the wait budget elapses, or
/// the holder is itself blocked on the user. Used to gate reads (which never
/// acquire). Marks/clears the ⏳ waiting indicator while blocked.
fn wait_until_free(ctx: &Ctx, lock_file: &Path, path: &Path) {
    let deadline = Instant::now() + LOCK_WAIT;
    let mut marked = false;
    loop {
        match read_field(lock_file, "instance") {
            None => break,                                     // free (or gone)
            Some(owner) if owner == ctx.id_str() => break,     // ours → fine
            Some(owner) => {
                // Stop waiting once the holder is idle on this file (LOCK_IDLE),
                // stuck on the user, or the budget elapsed — then allow the read.
                if Instant::now() >= deadline
                    || holder_blocked_on_user(ctx, &owner)
                    || lock_is_stale(lock_file)
                {
                    break;
                }
                if !marked {
                    mark_waiting(ctx, path, &owner);
                    marked = true;
                }
                std::thread::sleep(LOCK_POLL);
            }
        }
    }
    if marked {
        clear_waiting(ctx);
    }
}

/// Semaphore acquire for an edit tool: allow (acquiring the lock) when the file
/// is free or already ours; deny when another instance holds it.
fn edit_guard(ctx: &Ctx, file_path: &str) {
    let Some(path) = canonical_target(ctx, file_path) else {
        return; // can't resolve → allow silently
    };
    if !path.starts_with(&ctx.project_dir) {
        return; // outside the project → uncoordinated, allow
    }

    let key = format!("{:016x}", fnv1a(path.to_string_lossy().as_bytes()));
    let lock_file = ctx.locks_dir.join(&key);
    let hist_file = ctx.history_dir.join(&key);

    // Awareness: did a *different* instance edit this earlier this session?
    let note = match read_field(&hist_file, "instance") {
        Some(prev) if prev != ctx.id_str() => Some(format!(
            "{} modified this file earlier this session — read its current state before editing.",
            ctx.addr_of(&prev)
        )),
        _ => None,
    };

    // Acquire the lock — WAITING for the file to free rather than denying. A
    // blocked PreToolUse hook costs no model tokens (the model is idle awaiting
    // the tool result), so a same-file collision resolves itself with zero user
    // involvement: the edit proceeds once the file frees OR the holder goes idle
    // on it (`LOCK_IDLE`, reclaimed). We never deny — a holder that's stuck on the
    // user, or genuinely hot for the full budget, falls back to proceeding
    // *contended* with a stale-read awareness note instead of blocking forever.
    match acquire_or_wait(ctx, &lock_file, &path) {
        AcquireOutcome::Contended(owner) => {
            allow_contended(ctx, &path, &owner);
            return;
        }
        AcquireOutcome::Acquired => {
            // Record this edit so a later, different instance gets the note above.
            let _ = std::fs::write(
                &hist_file,
                format!("instance={}\nts={}\npath={}\n", ctx.instance, now(), path.display()),
            );
            if let Some(note) = note {
                emit("allow", None, Some(&note));
            }
            // No note → exit silently, which Claude treats as "allow".
        }
    }
}

/// The files a Codex `apply_patch` touches, as written in its headers:
/// `*** Update File: <p>`, `*** Add File: <p>`, `*** Delete File: <p>` and a
/// rename's `*** Move to: <p>` (S5: Codex writes them absolute).
pub(crate) fn patch_targets(patch: &str) -> Vec<String> {
    const HEADERS: &[&str] = &["*** Update File: ", "*** Add File: ", "*** Delete File: ", "*** Move to: "];
    patch
        .lines()
        .filter_map(|l| {
            let l = l.trim_end();
            HEADERS.iter().find_map(|h| l.strip_prefix(h)).map(|p| p.trim().to_string())
        })
        .filter(|p| !p.is_empty())
        .collect()
}

/// The lock coordinator for a Codex `apply_patch`: every file it names, locked
/// together. Taken in sorted key order — so two patches that share files can
/// never each hold the half the other waits for — against ONE deadline. If any
/// file is still held when that runs out (or its holder is blocked on the
/// user), the locks this call took are given back and the patch proceeds
/// contended with the usual note: all, or none newly held.
fn patch_guard(ctx: &Ctx, patch: &str) {
    let mut targets: Vec<(String, PathBuf)> = patch_targets(patch)
        .iter()
        .filter_map(|raw| canonical_target(ctx, raw))
        .filter(|p| p.starts_with(&ctx.project_dir))
        .map(|p| (format!("{:016x}", fnv1a(p.to_string_lossy().as_bytes())), p))
        .collect();
    targets.sort();
    targets.dedup_by(|a, b| a.0 == b.0);
    if targets.is_empty() {
        return;
    }
    let deadline = Instant::now() + LOCK_WAIT;
    let mut taken: Vec<PathBuf> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for (key, path) in &targets {
        let lock_file = ctx.locks_dir.join(key);
        let already_ours = read_field(&lock_file, "instance").as_deref() == Some(ctx.id_str().as_str());
        match acquire_or_wait_until(ctx, &lock_file, path, deadline) {
            AcquireOutcome::Acquired => {
                if !already_ours {
                    taken.push(lock_file);
                }
                let hist_file = ctx.history_dir.join(key);
                if let Some(prev) = read_field(&hist_file, "instance").filter(|p| *p != ctx.id_str()) {
                    let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    notes.push(format!(
                        "{} modified {name} earlier this session — read its current state before editing.",
                        ctx.addr_of(&prev)
                    ));
                }
            }
            AcquireOutcome::Contended(owner) => {
                for lock in &taken {
                    if read_field(lock, "instance").as_deref() == Some(ctx.id_str().as_str()) {
                        let _ = std::fs::remove_file(lock);
                    }
                }
                allow_contended(ctx, path, &owner);
                return;
            }
        }
    }
    for (key, path) in &targets {
        let _ = std::fs::write(
            ctx.history_dir.join(key),
            format!("instance={}\nts={}\npath={}\n", ctx.instance, now(), path.display()),
        );
    }
    if !notes.is_empty() {
        emit("allow", None, Some(&notes.join(" ")));
    }
}

/// Outcome of trying to acquire a file's lock (possibly after waiting).
enum AcquireOutcome {
    /// We hold the lock (freshly acquired, already ours, or a stale/stray we
    /// reclaimed). Edit proceeds cleanly with the lock held.
    Acquired,
    /// Still actively held by `<instance id>` after the full wait budget, or the
    /// holder is blocked on the user (waiting is pointless). The edit proceeds
    /// *contended* — allowed with a stale-read awareness note, never denied.
    Contended(String),
}

/// Acquire `lock_file` for this instance, **waiting** up to `LOCK_WAIT` for a
/// conflicting holder's turn to end (their `Stop` hook deletes the lock). The
/// `O_EXCL` create is the atomic test-and-set; on conflict we re-check every
/// `LOCK_POLL`. Gives up early if the holder is itself blocked on the user.
fn acquire_or_wait(ctx: &Ctx, lock_file: &Path, path: &Path) -> AcquireOutcome {
    acquire_or_wait_until(ctx, lock_file, path, Instant::now() + LOCK_WAIT)
}

/// `acquire_or_wait` against a deadline the caller owns — a patch that takes
/// several locks shares one budget across all of them, so the hook still ends
/// inside its timeout.
fn acquire_or_wait_until(ctx: &Ctx, lock_file: &Path, path: &Path, deadline: Instant) -> AcquireOutcome {
    let mut marked = false;
    let result = loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(lock_file)
        {
            Ok(mut f) => {
                let _ = write!(f, "{}", lock_token(ctx.instance, path));
                break AcquireOutcome::Acquired;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                match read_field(lock_file, "instance") {
                    Some(owner) if owner == ctx.id_str() => {
                        // Already ours — heartbeat the lease so it stays "hot"
                        // while we're actively touching this file.
                        let _ = std::fs::write(lock_file, lock_token(ctx.instance, path));
                        break AcquireOutcome::Acquired;
                    }
                    Some(owner) => {
                        // Holder stuck on the user, or hot for the full budget:
                        // proceed contended rather than block forever.
                        if Instant::now() >= deadline || holder_blocked_on_user(ctx, &owner) {
                            break AcquireOutcome::Contended(owner);
                        }
                        // Idle-lease reclaim: the holder acquired this file but
                        // hasn't touched it within LOCK_IDLE — they've moved on.
                        // Drop their stale token so the next iteration's O_EXCL
                        // create claims it atomically (two racing waiters can't
                        // both win). `release_my_locks` only deletes locks still
                        // owned by `self`, so the old holder won't clobber ours.
                        if lock_is_stale(lock_file) {
                            let _ = std::fs::remove_file(lock_file);
                            continue;
                        }
                        if !marked {
                            mark_waiting(ctx, path, &owner);
                            marked = true;
                        }
                        std::thread::sleep(LOCK_POLL);
                    }
                    // Stray lock (meta unreadable, a hook died mid-acquire): take
                    // it; mulpex's reaper reclaims the entry anyway.
                    None => break AcquireOutcome::Acquired,
                }
            }
            Err(_) => break AcquireOutcome::Acquired, // fail open
        }
    };
    if marked {
        clear_waiting(ctx);
    }
    result
}

/// Whether instance `owner` is currently blocked on the user (status `needs`),
/// in which case waiting for the lock it holds would be pointless.
fn holder_blocked_on_user(ctx: &Ctx, owner: &str) -> bool {
    read_field_or_line(&ctx.state_dir.join(owner)).as_deref() == Some("needs")
}

/// Record (for the UI's ⏳ indicator) that this instance is blocked waiting on
/// `path`, held by `holder`. Body: "<basename>\t<holder>".
fn mark_waiting(ctx: &Ctx, path: &Path, holder: &str) {
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let _ = std::fs::write(ctx.waiting_dir.join(ctx.id_str()), format!("{name}\t{holder}"));
}

fn clear_waiting(ctx: &Ctx) {
    let _ = std::fs::remove_file(ctx.waiting_dir.join(ctx.id_str()));
}

/// Best-effort Bash guard: deny only when the command text names a path that a
/// *different* instance currently holds. We can't know which file arbitrary
/// shell will touch, so builds / `npm install` / etc. pass through.
fn bash_guard(ctx: &Ctx, command: &str) {
    if command.is_empty() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&ctx.locks_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file = entry.path();
        let Some(owner) = read_field(&file, "instance") else {
            continue;
        };
        if owner == ctx.id_str() {
            continue; // our own locks never block us
        }
        let Some(locked) = read_field(&file, "path") else {
            continue;
        };
        let locked_path = PathBuf::from(&locked);
        let rel = locked_path
            .strip_prefix(&ctx.project_dir)
            .ok()
            .map(|r| r.to_string_lossy().into_owned());
        let hit = command.contains(&locked)
            || rel
                .as_deref()
                .is_some_and(|r| !r.is_empty() && command.contains(r));
        if hit {
            deny_edit(ctx, &locked_path, &owner);
            return;
        }
    }
}

/// Path of the per-instance "last unread count we nudged about" marker. Used to
/// nudge once per *new* message (not on every tool call). Lives beside the inbox
/// dirs but is named `<id>.notified` (not a bare integer), so neither
/// `unread_for` (reads `inbox/<id>/`) nor `App`'s inbox scan (integer names only)
/// ever counts it.
fn notified_marker(ctx: &Ctx) -> PathBuf {
    ctx.inbox_dir.join(format!("{}.notified", ctx.instance))
}

/// Handle a Stop event: an instance must not finish its turn holding unread hub
/// mail (a peer may be coordinating a change that affects its work). If there is
/// unread mail, **block** the stop with a reason telling it to read the inbox —
/// the model then continues, calls `hub_inbox`, and clears it. Otherwise this is
/// a normal stop: release the instance's locks (per-turn) and mark it `waiting`.
fn stop(ctx: &Ctx) -> anyhow::Result<()> {
    // `stop_hook_active` is set when this Stop already fired as a result of a
    // prior Stop-block — never block twice in a row, so a model that ignores the
    // nudge can still finish (no wedge).
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let payload = serde_json::from_str::<serde_json::Value>(&input).ok();
    let already_continued = payload
        .as_ref()
        .and_then(|j| j.get("stop_hook_active").and_then(|v| v.as_bool()))
        .unwrap_or(false);
    // The turn is ending, but the instance may not be: a background agent or a
    // `run_in_background` shell keeps running and will wake it with a
    // `<task-notification>` turn of its own. Recorded here because this is the
    // ONLY place the fact is available — `Stop`'s payload carries
    // `background_tasks`, and the idle notification's does not (measured; see
    // `notification`).
    // A watcher (this instance's hub listener, an agentalk poll loop, anything in
    // `watchers.txt`) is not work in flight, so it is subtracted here — read
    // fresh, so an edit to that file lands at the next turn end.
    write_session_uuid(ctx, payload.as_ref());
    if ctx.agent == Agent::Codex {
        write_codex_ctx(ctx, payload.as_ref(), true);
    }
    let patterns = user_watcher_patterns();
    let busy = background_work_running(ctx, payload.as_ref(), &patterns);
    // ...but a watcher is still a reason not to restart the app underneath this
    // instance: the restart kills the `claude` and drops whatever the watcher is
    // attached to. Recorded separately, for the updater's busy guard — the status
    // word above stays honest (`waiting`), and this is the only hook that can see
    // the task list at all.
    set_watching_flag(ctx, watcher_running(payload.as_ref(), &patterns));
    // What is still running and since when, for `long_runner_hint`.
    if ctx.agent == Agent::Claude {
        record_background_tasks(ctx, payload.as_ref(), &patterns, now());
    }
    // Same payload, same reason it can only be read here: this is the only hook
    // that is told which listeners are running.
    if ctx.agent == Agent::Claude {
        note_listener_needs_replacing(ctx, payload.as_ref());
    }
    // A turn boundary is proof we are not mid-compaction.
    clear_compacting(ctx);

    // Per-turn locks release at *every* turn boundary — including when we block to
    // deliver mail. The continuation re-acquires (via `edit_guard`) anything it
    // actually edits, so holding them across the block would only add contention:
    // another instance could time out waiting on a lock we're no longer using.
    release_my_locks(ctx);

    let unread = crate::mcp::unread_for(ctx, ctx.instance);
    // An instance that asked to close itself is not held back to read mail: the
    // close bounces unread mail to its senders, which is the user's chosen rule.
    let closing_self = self_close_pending(ctx);
    if unread > 0 && !already_continued && closing_self.is_none() {
        let reason = format!(
            "You have {unread} unread hub message(s) from other Mulpex instances. Call \
             mcp__mulpex__hub_inbox to read them before finishing — a peer may be \
             coordinating a change that affects your work, so handle it now."
        );
        println!("{}", serde_json::json!({ "decision": "block", "reason": reason }));
        // The turn continues, so keep the `working` status (locks already freed).
        // Flag first: a status newer than it reads as a turn in progress.
        set_background_flag(ctx, busy);
        let _ = std::fs::write(ctx.state_dir.join(ctx.id_str()), "working");
        return Ok(());
    }

    // The turn is really ending; reset the nudge high-water mark to the current
    // (now-read, usually 0) count so the next message re-nudges cleanly.
    let _ = std::fs::write(notified_marker(ctx), unread.to_string());
    // The turn is over, so it is no longer a re-arm-only candidate. → `QUIETTURN_DIR`
    clear_quiet_turn(ctx);
    // Preserve the sidebar status the old `printf waiting` Stop hook produced —
    // unless work this instance started is still running, in which case the turn
    // ended but the instance did not, and `waiting` (a green "ready" dot, and 60 s
    // later a red "needs you") would be a lie.
    let status = if busy {
        "working"
    } else if codex_asked_the_user(ctx, payload.as_ref()) {
        "needs"
    } else {
        "waiting"
    };
    let _ = std::fs::write(ctx.state_dir.join(ctx.id_str()), status);
    // AFTER the status here (before it on the block path): `bg/<id>` no older than the status file
    // is how the app tells "turn over, only background work left" from a turn in
    // progress, which rewrites the status (`crate::only_background_work`).
    set_background_flag(ctx, busy);
    // The turn that called `hub_close` on itself is over: hand the row to the
    // app to close. Not while it waits on a question to the user (`needs`) —
    // that turn ends later, after the answer. Background work does not hold it
    // open: the instance asked to go, and the close takes those tasks with it.
    // The same goes for a close another instance scheduled (`hub_close` on this
    // row while it was busy): the mark carries the closer's number, kept as is.
    if let Some(mark) = closing_self.filter(|_| status != "needs") {
        let _ = crate::write_close_mark(&ctx.state_dir, ctx.instance, crate::CloseMark { ready: true, ..mark });
    }
    Ok(())
}

/// `closeself/<id>` says `pending`: this instance called `hub_close` on itself
/// during the turn now ending, or another instance asked to close it while it
/// was busy. → `crate::CLOSESELF_DIR`
fn self_close_pending(ctx: &Ctx) -> Option<crate::CloseMark> {
    crate::read_close_mark(&ctx.state_dir, ctx.instance).filter(|m| !m.ready)
}

/// `PreToolUse[AskUserQuestion]`: the instance stopped to ask the user
/// something, so the status word is `needs` (this handler replaced the inline
/// `printf needs` matcher and must keep doing that). Stdin is drained first so
/// Claude Code never blocks writing the payload.
fn askq(ctx: &Ctx) -> anyhow::Result<()> {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    if let Some(reason) = queue_async_question(ctx, &input) {
        emit("deny", Some(&reason), None);
        return Ok(());
    }
    write_dialog(ctx, &input);
    write_needs(ctx);
    Ok(())
}

/// An AskUserQuestion flagged `metadata.source: "async"` becomes a card
/// (`questions.rs`) instead of a dialog: no `dialog/` file, no `needs`, and the
/// tool is denied with a reason the model reads as "queued, keep going".
/// Measured on claude 2.1.332 (docs/verification-log.md): the deny stops the
/// dialog under `--dangerously-skip-permissions` and the model carries on.
/// `None` = not async (or unsaveable), so the real dialog opens as before.
fn queue_async_question(ctx: &Ctx, payload: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(payload).ok()?;
    let input = v.get("tool_input")?;
    if !crate::questions::is_async(input) {
        return None;
    }
    let questions = input.get("questions")?.clone();
    crate::questions::validate(&questions).ok()?;
    let card = crate::questions::create(&ctx.state_dir, ctx.instance, questions).ok()?;
    Some(crate::questions::queued_reason(&card.qid))
}

/// Keep what the dialog asks (`dialog/<id>.json`), so Remote Control can offer
/// it as buttons. Written before `needs`, so a reader that sees `needs` finds
/// the dialog it belongs to. Best-effort: a payload that won't parse leaves the
/// old file, which the status gate makes harmless.
fn write_dialog(ctx: &Ctx, payload: &str) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(payload) else { return };
    let body = serde_json::json!({
        "tool": v.get("tool_name").cloned().unwrap_or_default(),
        "input": v.get("tool_input").cloned().unwrap_or_default(),
    });
    let path = crate::dialog_path(&ctx.state_dir, ctx.instance);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, body.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// `PreToolUse[ExitPlanMode]`: the instance finished a plan and is about to ask
/// the user whether to execute it. Writes the `needs` status word, exactly as
/// `askq` does.
///
/// The status write is deliberately redundant: measured 2026-09-01, the
/// approval dialog also fires `Notification{permission_prompt}` ~6 s later,
/// which `notification` already turns into `needs`. Writing it here makes the
/// sidebar dot immediate and keeps it correct if that notification type ever
/// changes — the same belt-and-braces `askq` uses.
fn plan(ctx: &Ctx) -> anyhow::Result<()> {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    write_dialog(ctx, &input);
    write_needs(ctx);
    Ok(())
}

/// `needs` — the sidebar's "this instance is holding something up for YOU". The
/// one job the two `PreToolUse` matchers above must never lose.
///
/// Split out from them so it can be tested without stdin: the handlers read
/// stdin to EOF first, which never comes when the test runner's stdin is an
/// open pipe (measured — a test calling `askq` directly hung forever under a
/// background shell and passed from a terminal, the worst shape a test can
/// have).
fn write_needs(ctx: &Ctx) {
    let _ = std::fs::write(ctx.state_dir.join(ctx.id_str()), "needs");
    // A turn that stops to ask the user something is not a silent re-arm,
    // whatever it did first. Cleared here rather than left to `posttooluse`
    // because an *escaped* dialog fires no `PostToolUse` at all — the marker
    // would survive into the rest of the turn and keep hiding its status.
    clear_quiet_turn(ctx);
}

/// Report which transcript this instance is actually writing to, so the app can
/// store *that* uuid rather than the one it minted. See `SESSIONID_DIR` for the
/// failure this exists to end.
///
/// Written from `SessionStart` (every source — `startup`, `resume`, `clear` and
/// `compact` alike) and again from `Stop`. `SessionStart` alone would be enough
/// for a divergence that happens at launch; it is not enough for one that
/// happens *mid-run*, which is the case actually observed — an in-TUI `/resume`
/// switches the file under a process that never restarts. `Stop` fires at every
/// turn boundary, costs one small write, and closes that window.
///
/// A payload with no usable `transcript_path` writes nothing: leaving the last
/// known-good answer in place beats replacing it with a guess.
fn write_session_uuid(ctx: &Ctx, payload: Option<&serde_json::Value>) {
    if ctx.agent == Agent::Codex {
        write_codex_session(ctx, payload);
        return;
    }
    let Some(uuid) = payload
        .and_then(|j| j.get("transcript_path"))
        .and_then(|v| v.as_str())
        .and_then(crate::uuid_from_transcript_path)
    else {
        return;
    };
    let file = crate::session_id_path(&ctx.state_dir, ctx.instance);
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, uuid);
}

/// A codex's rollout is `rollout-<timestamp>-<uuid>.jsonl`, so its id is not
/// the file stem: it comes from the payload's `session_id`, and the rollout's
/// path is recorded beside it (`transcript/<id>`) because the app cannot derive
/// it. Same "leave the last good answer" rule as for Claude.
fn write_codex_session(ctx: &Ctx, payload: Option<&serde_json::Value>) {
    let field = |k: &str| payload.and_then(|j| j.get(k)).and_then(|v| v.as_str()).map(str::trim);
    let write = |file: PathBuf, body: &str| {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::read_to_string(&file).is_ok_and(|old| old == body) {
            return;
        }
        let _ = std::fs::write(file, body);
    };
    if let Some(sid) = field("session_id").filter(|s| is_session_id(s)) {
        write(crate::session_id_path(&ctx.state_dir, ctx.instance), sid);
    }
    if let Some(t) = field("transcript_path").filter(|t| Path::new(t).is_absolute()) {
        write(crate::transcript_path(&ctx.state_dir, ctx.instance), t);
    }
}

/// A thread id is a uuid (Codex uses v7); anything else is not worth a
/// `codex resume` argument.
fn is_session_id(s: &str) -> bool {
    s.len() == 36 && crate::uuid_from_transcript_path(&format!("{s}.jsonl")).is_some()
}

/// The rollout path for this codex: the payload's, else the one on record.
fn codex_rollout(ctx: &Ctx, payload: Option<&serde_json::Value>) -> Option<PathBuf> {
    payload
        .and_then(|j| j.get("transcript_path"))
        .and_then(|v| v.as_str())
        .map(PathBuf::from)
        .or_else(|| {
            read_field_or_line(&crate::transcript_path(&ctx.state_dir, ctx.instance))
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        })
}

/// How long `PostToolUse` waits between two context-% refreshes: it fires on
/// every tool call, and each refresh reads the rollout's tail.
const CODEX_CTX_THROTTLE: Duration = Duration::from_secs(5);

/// `ctx/<id>` for a codex, computed from its rollout (Claude's comes from the
/// statusline, which Codex does not have). Same format as `statusline.rs`.
fn write_codex_ctx(ctx: &Ctx, payload: Option<&serde_json::Value>, force: bool) {
    let path = crate::ctx_path(&ctx.state_dir, ctx.instance);
    if !force {
        let fresh = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age < CODEX_CTX_THROTTLE);
        if fresh {
            return;
        }
    }
    let Some(pct) = codex_rollout(ctx, payload).and_then(|r| crate::codex::ctx_pct(&r)) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, format!("{:.1}", pct as f64)).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// A codex turn that ended on the `[waiting for you]` line is a question for the
/// user — Codex's only way to say `needs` (it has no dialog tool).
fn codex_asked_the_user(ctx: &Ctx, payload: Option<&serde_json::Value>) -> bool {
    ctx.agent == Agent::Codex
        && payload
            .and_then(|j| j.get("last_assistant_message"))
            .and_then(|v| v.as_str())
            .is_some_and(crate::codex::ends_waiting)
}

/// Does this `Stop` payload say work the instance started is still running?
///
/// `background_tasks` covers both a background **agent** and a
/// `run_in_background` **shell** — measured shapes:
///   `{"id":…,"type":"subagent","status":"running","description":…,"agent_type":…}`
///   `{"id":…,"type":"shell","status":"running","description":…,"command":…}`
/// and the array is `[]` once everything has finished. Entries with any other
/// status are ignored; a task with no status at all counts as running, because
/// the failure that matters is claiming the instance is idle when it isn't.
///
/// `session_crons` is deliberately NOT counted. A scheduled future run is not
/// work in flight — between firings the instance genuinely is idle and a prompt
/// really is what it is waiting for.
///
/// Neither is a **watcher** — a background task that by design never finishes,
/// so nothing will ever wake the instance by completing it. Mulpex's own hub
/// listener was the first (and for a while the only) one; agentalk's poll loop
/// and events `tail -f` are the second. They arrive here as
/// `{"id":…,"type":"shell","status":"running","description":…,"command":…}`
/// — in shape, indistinguishable from a real `run_in_background` shell. Left
/// counted, the instance is `working` forever; when that was true of the hub
/// listener it meant every instance in every project, which used to suppress
/// `needs` forever too: no red dot, no tab badge, no dock badge, no banner, for
/// anyone. Recognised by `command_is_watcher` — see `BUILTIN_WATCHER_MARKERS`.
///
/// **It is recognised by its `command`, which is Mulpex's own text.** `HUB_RULES`
/// dictates that command byte-for-byte and `hook.rs` already gates the arm nudge
/// on the `touch` inside it, so matching it here is the same contract read from
/// the other end — and measured (real `claude`, `scratchpad/monprobe`,
/// 2026-09-16) the whole command reaches `Stop` verbatim, however long it is.
///
/// This replaced a two-hook handshake that recorded each **persistent** Monitor's
/// task id from `PostToolUse` and subtracted it here. That broke completely when
/// Claude Code removed persistent Monitors: `persistent` moved from `tool_input`
/// to `tool_response` **and became permanently `false`**, so nothing was ever
/// recorded and every instance stuck on yellow. Three properties make the
/// command match the better contract, not merely the working one:
///
/// - **One hook.** No `monitors/<id>` file, no ordering between `PostToolUse` and
///   `Stop`, nothing to clear at `SessionStart`, and `posttooluse` no longer
///   parses a payload on every tool call.
/// - **It is retroactive.** An instance that armed its listener before this
///   shipped goes green at its very next turn end. The id-recording version could
///   not see a Monitor armed before it, so every instance had to re-arm first.
/// - **It depends only on a string Mulpex authors.** The previous version
///   depended on an optional parameter of someone else's tool, which vanished.
fn background_work_running(
    _ctx: &Ctx,
    payload: Option<&serde_json::Value>,
    user_patterns: &[String],
) -> bool {
    running_tasks(payload).any(|t| !is_watcher(t, user_patterns))
}

/// Does this `Stop` payload report a **watcher** still running?
///
/// The complement of `background_work_running` rather than its negation: a turn
/// can end with both (agentalk paired *and* a build in the background), and the
/// two answers go to different places — the status word and the updater's busy
/// guard. Neither is derivable from the other.
fn watcher_running(payload: Option<&serde_json::Value>, user_patterns: &[String]) -> bool {
    running_tasks(payload).any(|t| is_watcher(t, user_patterns))
}

/// Every `background_tasks` entry this payload reports as **still running**.
///
/// An entry with no `status` at all counts as running: the failure that matters
/// is calling a busy instance idle, so the unknown case errs toward quiet.
fn running_tasks(payload: Option<&serde_json::Value>) -> impl Iterator<Item = &serde_json::Value> {
    payload
        .and_then(|j| j.get("background_tasks"))
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|t| {
            t.get("status")
                .and_then(|s| s.as_str())
                .map(|s| s == "running")
                .unwrap_or(true)
        })
}

/// The markers that identify a hub listener inside its own command line, each
/// short enough that a hand-rolled variant still carries it and specific enough
/// that nothing else plausibly does.
///
/// There are two because there have been two listeners. The **inbox path** is
/// what every shell one-liner watches, spelled exactly as `HUB_RULES` used to
/// spell it; sessions that were already running when this shipped keep re-arming
/// that form out of their own conversation history, so it has to stay
/// recognisable indefinitely rather than until the next release. The **helper
/// subcommand** is the current form.
const LEGACY_LISTENER_MARKER: &str = "$MULPEX_STATE_DIR/inbox/$MULPEX_INSTANCE_ID";
const LISTENER_BIN: &str = "mulpex-helper";
const LISTENER_SUBCOMMAND: &str = "listen";

/// Does this command line start a hub listener?
///
/// The current form is matched on the binary **and** the subcommand rather than
/// on one literal, because the path in front of it varies per install and is
/// quoted (`"/Applications/…/mulpex-helper" listen`), while `mulpex-helper`
/// alone would also match the hook and MCP invocations.
pub fn command_is_hub_listener(command: &str) -> bool {
    command.contains(LEGACY_LISTENER_MARKER)
        || (command.contains(LISTENER_BIN) && command.contains(LISTENER_SUBCOMMAND))
}

/// Is this `background_tasks` entry the instance's own hub listener?
fn is_hub_listener(task: &serde_json::Value) -> bool {
    task.get("command")
        .and_then(|v| v.as_str())
        .is_some_and(command_is_hub_listener)
}

/// Commands that are a **watcher** — a background task that by design never
/// finishes, so nothing will ever wake the instance by completing it — and so
/// must not make `Stop` report work in flight.
///
/// The hub listener was the first of these, and for a while the only one, so the
/// exemption was written as a single special case. **agentalk is the second**: a
/// paired instance holds an infinite `curl` poll loop *and* a `tail -f` on the
/// channel's events file, so every agentalk pane read `working` for as long as
/// the pairing was up. Rather than add a second special case, the exemption is a
/// list — these built-ins plus whatever the user puts in `watchers.txt`.
///
/// Measured verbatim off a live paired instance (`cloudraw#3`, 2026-09-17):
///
/// ```text
/// . '/tmp/agentalk-session-f31d5bca82b7068a-cloudraw_.env' && curl -fsS
///   'https://agentalk.dev/loop.sh' -o /tmp/agentalk-loop.sh && . /tmp/agentalk-loop.sh
/// tail -f -n +1 '/tmp/agentalk-events-f31d5bca82b7068a-cloudraw_.log'
/// ```
///
/// Two properties of those strings decide what may be matched:
///
/// - **The channel id and the participant name change on every re-pair** — that
///   instance had replaced channel `f7517f834a94332d` half an hour earlier — so
///   only the fixed path prefixes are stable.
/// - **`description` is free text the model writes.** "Arm agentalk poll loop"
///   was that instance's own wording; another Claude writes its own. Match the
///   command, never the description.
///
/// Deliberately **not** the bare word `agentalk`: that repo is developed on this
/// machine, and a background build or test run inside it is real work that must
/// still read `working`.
const BUILTIN_WATCHER_MARKERS: &[&str] = &[
    "/tmp/agentalk-session-",
    "/tmp/agentalk-events-",
    "agentalk-loop.sh",
];

/// Watchers that need **every** fragment to match, because each fragment alone
/// is too common to trust. claude-needs-me (the user's own Telegram bridge,
/// github.com/gididaf/claude-needs-me) tells every session, from its
/// SessionStart hook, to arm a Monitor that never ends:
///
/// ```text
/// node "/home/gidi/.claude/plugins/cache/claude-needs-me/claude-needs-me/0.2.0/hooks/watch.mjs"
/// ```
///
/// Reported by `monorepo#1`, 2026-12-01: every session that armed it sat on
/// `working` forever. The cache path repeats the plugin name and carries a
/// version, so a guessed `claude-needs-me/hooks/watch.mjs` never matches; the
/// pair below survives a version bump and a different home. `/hooks/watch.mjs`
/// alone would also exempt any other plugin's script of that name.
const BUILTIN_WATCHER_PAIRS: &[&[&str]] = &[&["claude-needs-me", "/hooks/watch.mjs"]];

/// The file the user extends the watcher list with: one command substring per
/// line, `#` comments and blank lines ignored. Read fresh on every `Stop`, so a
/// line added to it takes effect at the next turn end with no restart.
pub const WATCHERS_FILE: &str = "watchers.txt";

/// `<mulpex home>/watchers.txt` — so a debug build reads `~/.mulpex-dev/` and
/// cannot silence a watcher for the shipped app, exactly like `recents.txt`.
pub fn watchers_path() -> PathBuf {
    crate::mulpex_home().join(WATCHERS_FILE)
}

/// Parse a watcher list. Split from the home lookup on purpose: a test must be
/// able to exercise the format without depending on (or writing into) the real
/// `~/.mulpex`.
pub fn watcher_patterns_in(path: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect()
}

/// The user's own watcher patterns. Missing file → no patterns, which is just
/// the built-in list.
pub fn user_watcher_patterns() -> Vec<String> {
    watcher_patterns_in(&watchers_path())
}

/// What a fresh `watchers.txt` says. Every built-in is listed as a comment: the
/// file's whole job is to be findable and self-explaining once found, and a list
/// of what is *already* exempt is what tells you what a line here looks like.
const WATCHERS_TEMPLATE: &str = "\
# Mulpex watcher list.
#
# A background task that never finishes is a WATCHER, not work in flight: a poll
# loop, a `tail -f`, a long-lived bridge. Mulpex subtracts these when it decides
# whether an instance is still busy at the end of its turn, so the sidebar row
# goes green instead of sitting yellow forever. (An auto-update still won't
# restart the app underneath one — that would drop whatever it is attached to.)
#
# One command SUBSTRING per line. A line matches if it appears anywhere in the
# background command, so use a fragment you could spot in `ps` output. Lines
# starting with # are comments; blank lines are ignored. Read fresh at every turn
# end, so an edit here takes effect immediately — no restart.
#
# Already built in, no line needed:
#   \"mulpex-helper\" listen        Mulpex's own hub listener
#   /tmp/agentalk-session-        agentalk's poll loop
#   /tmp/agentalk-events-         agentalk's events tail
#   agentalk-loop.sh              agentalk's loop script
#   claude-needs-me + /hooks/watch.mjs   claude-needs-me's Telegram watcher
#   (a published claude.ai Artifact's live-updates watch — matched by Claude
#    Code's own label, since it has no command)
#
# Your own, one per line:
";

/// Write a commented `watchers.txt` if there isn't one, so the list is found by
/// looking in `~/.mulpex` rather than by reading the source. **Never
/// overwrites** — the user's lines are the entire point of the file, and this
/// runs on every launch.
pub fn seed_watchers_template() {
    seed_watchers_template_at(&watchers_path());
}

/// Split from the home lookup for the same reason `watcher_patterns_in` is: a
/// test must be able to prove "never overwrites" without gambling with the
/// developer's own file.
fn seed_watchers_template_at(path: &Path) {
    if path.exists() {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, WATCHERS_TEMPLATE);
}

/// Is this command a watcher rather than work in flight?
///
/// Substring matching, which is the contract the listener match already
/// established: a pattern is a fragment the user can read off a `ps` line, not a
/// regex to get wrong.
pub fn command_is_watcher(command: &str, user_patterns: &[String]) -> bool {
    command_is_hub_listener(command)
        || BUILTIN_WATCHER_MARKERS.iter().any(|m| command.contains(m))
        || BUILTIN_WATCHER_PAIRS
            .iter()
            .any(|all| all.iter().all(|m| command.contains(m)))
        || user_patterns.iter().any(|p| command.contains(p.as_str()))
}

/// Is this `background_tasks` entry a watcher? A `subagent` entry carries no
/// `command` at all, so it can never be mistaken for one.
fn is_watcher(task: &serde_json::Value, user_patterns: &[String]) -> bool {
    is_artifact_watch(task)
        || task
            .get("command")
            .and_then(|v| v.as_str())
            .is_some_and(|c| command_is_watcher(c, user_patterns))
}

/// The description Claude Code gives the live-updates monitor it arms on a
/// published claude.ai Artifact. Measured verbatim off `monorepo#4`'s `Stop`
/// payload, 2026-09-28:
///
/// ```text
/// {"id":"svihg37wu","type":"monitor","status":"running",
///  "description":"live updates for artifact https://claude.ai/artifact/DHgi…Vt (auto-armed on publish)"}
/// {"id":"szykhb2s4","type":"monitor","status":"running",
///  "description":"live updates for artifact https://claude.ai/artifact/PBUy…p3 (watch requested)"}
/// ```
const ARTIFACT_WATCH_PREFIX: &str = "live updates for artifact ";

/// Is this the watch Claude Code keeps on a published Artifact? It never ends
/// by itself, so left counted it pinned the row on `working` until the user
/// cancelled it by hand.
///
/// This is the one watcher matched on `description`, which the command rule
/// otherwise forbids — because here **Claude Code writes it, not the model**,
/// and the entry has **no `command`** to match. Requiring both `type: monitor`
/// and a missing `command` keeps a model-armed `Monitor` (which always has a
/// command and a free-text description) from ever qualifying. The URL and the
/// trailing reason vary, so only the prefix is matched.
fn is_artifact_watch(task: &serde_json::Value) -> bool {
    task.get("type").and_then(|v| v.as_str()) == Some("monitor")
        && task.get("command").is_none()
        && task
            .get("description")
            .and_then(|v| v.as_str())
            .is_some_and(|d| d.starts_with(ARTIFACT_WATCH_PREFIX))
}

/// The ids of every hub listener this payload reports as running.
///
/// Deliberately the **listener** match and not `is_watcher`: the re-arm nudge
/// and the orphan reaper it feeds are about Mulpex's own listener, and asking an
/// instance to replace agentalk's poll loop would be nonsense.
fn running_listener_ids(payload: Option<&serde_json::Value>) -> Vec<String> {
    running_tasks(payload)
        .filter(|t| is_hub_listener(t))
        .map(|t| {
            t.get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("?")
                .to_string()
        })
        .collect()
}

pub(crate) fn relisten_path(ctx: &Ctx) -> PathBuf {
    ctx.state_dir
        .join(crate::RELISTEN_DIR)
        .join(ctx.id_str())
}

/// Record, at the one hook that can see it, a listener that needs replacing.
///
/// **Only `Stop` carries `background_tasks`** — measured against a real `claude`
/// (v2.1.273, 2026-09-16): `UserPromptSubmit` does not carry it even on a prompt
/// taken 24 s after a Monitor was armed, and neither does `PostToolUse` or the
/// idle notification. `listener_armed` is asked from `UserPromptSubmit`, so it
/// can never look at the task list itself; this writes down what `Stop` saw and
/// lets the arm nudge read it back.
///
/// Two states are worth repairing, and both are invisible from every other angle:
///
/// - **A listener that runs but never refreshes `armed/<id>`.** Before the
///   in-loop `touch` existed the command only touched the flag once at startup,
///   and an instance re-arming from its own conversation history keeps emitting
///   that version long after `HUB_RULES` changed — measured on a live instance
///   that armed the superseded command 71 times over two days and only stopped
///   when `/compact` dropped it from context. The heartbeat then reads dead
///   forever, so the arm nudge fires every single turn and a *fresh* Monitor
///   stacks on each one.
/// - **More than one listener.** That is the same failure one step later, and
///   what the user actually sees: one hub message, N wake-ups.
///
/// Deliberately not a `decision: block`. The arm nudge is already firing every
/// turn in this state, so the instruction rides along on a turn that was going to
/// happen anyway; and that channel belongs to unread mail, which must not have to
/// queue behind housekeeping.
fn note_listener_needs_replacing(ctx: &Ctx, payload: Option<&serde_json::Value>) {
    let ids = running_listener_ids(payload);
    let stale_heartbeat = !ids.is_empty() && !listener_armed(ctx);
    if stale_heartbeat || ids.len() > 1 {
        let _ = std::fs::create_dir_all(ctx.state_dir.join(crate::RELISTEN_DIR));
        let _ = std::fs::write(relisten_path(ctx), ids.join(" "));
    } else {
        let _ = std::fs::remove_file(relisten_path(ctx));
    }
}

/// How long a background task must have kept a row `working` before the
/// instance is asked whether it is really a watcher.
const LONG_RUNNER_SECS: u64 = 600;

/// Longest command quoted in the hint; the rest is elided. The listener's old
/// shell form was ~400 characters, and the context budget is shared.
const LONG_RUNNER_CMD_MAX: usize = 300;

fn bgseen_path(ctx: &Ctx) -> PathBuf {
    ctx.state_dir.join(crate::BGSEEN_DIR).join(ctx.id_str())
}

fn load_bgseen(ctx: &Ctx) -> serde_json::Value {
    std::fs::read_to_string(bgseen_path(ctx))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .filter(|v: &serde_json::Value| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}))
}

fn save_bgseen(ctx: &Ctx, seen: &serde_json::Value) {
    let path = bgseen_path(ctx);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, seen.to_string());
}

/// At `Stop`, the only hook that sees `background_tasks`: remember every
/// **non-watcher** task that still runs, keyed by task id, with the time it was
/// first seen. A task gone from the payload is dropped; the `hinted` list is
/// kept, so one command is asked about once per instance, not once per arming.
///
/// Why a hint and not a guess: a never-ending Monitor and a long build arrive
/// in the same shape (`type: shell`, a command, `status: running` — the hub
/// listener's own Monitor is `shell`), so Mulpex cannot tell them apart. The
/// instance can — it armed the thing.
fn record_background_tasks(
    ctx: &Ctx,
    payload: Option<&serde_json::Value>,
    patterns: &[String],
    now: u64,
) {
    let mut seen = load_bgseen(ctx);
    let old = seen.get("tasks").cloned().unwrap_or_default();
    let mut tasks = serde_json::Map::new();
    for t in running_tasks(payload).filter(|t| !is_watcher(t, patterns)) {
        let (Some(id), Some(command)) = (
            t.get("id").and_then(|v| v.as_str()),
            t.get("command").and_then(|v| v.as_str()),
        ) else {
            continue;
        };
        let first = old
            .get(id)
            .and_then(|e| e.get("first"))
            .and_then(|v| v.as_u64())
            .unwrap_or(now);
        tasks.insert(id.to_string(), serde_json::json!({ "first": first, "command": command }));
    }
    let hinted_empty = seen
        .get("hinted")
        .and_then(|v| v.as_array())
        .is_none_or(|a| a.is_empty());
    if tasks.is_empty() && hinted_empty {
        let _ = std::fs::remove_file(bgseen_path(ctx));
        return;
    }
    seen["tasks"] = serde_json::Value::Object(tasks);
    save_bgseen(ctx, &seen);
}

/// On a user turn: the tasks that were still running at the last turn end, have
/// been for `LONG_RUNNER_SECS`, and were never hinted about — told once, with
/// the exact command, so a `watchers.txt` line can be copied from it rather
/// than guessed (`monorepo#1` guessed `claude-needs-me/hooks/watch.mjs`, which
/// the real cache path never contains, and nothing said it didn't match).
fn long_runner_hint(ctx: &Ctx, now: u64) -> Option<String> {
    let mut seen = load_bgseen(ctx);
    let mut hinted: Vec<String> = seen
        .get("hinted")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let mut fresh: Vec<String> = Vec::new();
    if let Some(tasks) = seen.get("tasks").and_then(|v| v.as_object()) {
        for e in tasks.values() {
            let first = e.get("first").and_then(|v| v.as_u64()).unwrap_or(now);
            let Some(command) = e.get("command").and_then(|v| v.as_str()) else {
                continue;
            };
            if now.saturating_sub(first) >= LONG_RUNNER_SECS
                && !hinted.iter().any(|h| h == command)
                && !fresh.iter().any(|h| h == command)
            {
                fresh.push(command.to_string());
            }
        }
    }
    if fresh.is_empty() {
        return None;
    }
    let listed: Vec<String> = fresh
        .iter()
        .map(|c| {
            if c.chars().count() > LONG_RUNNER_CMD_MAX {
                let cut: String = c.chars().take(LONG_RUNNER_CMD_MAX).collect();
                format!("  {cut}…")
            } else {
                format!("  {c}")
            }
        })
        .collect();
    hinted.extend(fresh);
    seen["hinted"] = serde_json::json!(hinted);
    save_bgseen(ctx, &seen);
    Some(format!(
        "[Mulpex] Your sidebar row has shown WORKING for 10+ minutes, even while idle, \
because this background task of yours is still running:\n{}\n\
If it is a WATCHER — meant to run until stopped, like a Monitor, a poll loop or a \
`tail -f` — Mulpex cannot tell, and counts it as work in flight. Fix: add one line to \
{} holding a short fragment that appears VERBATIM in the command above (one substring \
per line; it takes effect at your next turn end), and tell the user you did. If it is \
real work (a build, tests, a dev server in use), ignore this. Said once per command.",
        listed.join("\n"),
        watchers_path().display()
    ))
}

fn background_flag(ctx: &Ctx) -> PathBuf {
    ctx.bg_dir.join(ctx.id_str())
}

fn set_background_flag(ctx: &Ctx, busy: bool) {
    if busy {
        let _ = std::fs::write(background_flag(ctx), "");
    } else {
        let _ = std::fs::remove_file(background_flag(ctx));
    }
}

fn watching_flag(ctx: &Ctx) -> PathBuf {
    crate::watching_path(&ctx.state_dir, ctx.instance)
}

/// `watching/<id>`: this instance ended its turn holding a watcher. See
/// `crate::WATCHING_DIR` for why it is not the same file as `bg/<id>`.
fn set_watching_flag(ctx: &Ctx, watching: bool) {
    let path = watching_flag(ctx);
    if watching {
        // The scratch dir is rebuilt before every spawn, but `$TMPDIR` is purged
        // out from under a long-running Mulpex, so never assume the subdir is
        // there — a missing dir would silently lose the flag and the guard.
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, "");
    } else {
        let _ = std::fs::remove_file(path);
    }
}

/// Handle a `Notification` event (matcher `permission_prompt|idle_prompt`).
///
/// **This hook can no longer produce `needs`.** Red means one thing now — the
/// instance is holding an `AskUserQuestion` or an `ExitPlanMode` plan up for an
/// answer — and those are written by `askq` and `plan` from their own
/// `PreToolUse` matchers. Everything else a notification reports is either
/// idleness (`waiting`) or work in flight (`working`), and calling either of
/// those "needs YOU" is what made the dot, the tab badge, the dock badge and the
/// desktop banner unreadable: `idle_prompt` fires 60 s after *every* turn end
/// (measured: `Stop` at 11:58:56, `Notification` at 11:59:56, to the second), so
/// the common state of a healthy instance was red.
///
/// What it still does, and why it is not deleted:
///
/// - **It never clears `needs` either.** The plan dialog fires its own
///   `permission_prompt` ~6 s after `PreToolUse[ExitPlanMode]` (measured
///   2026-09-01), so a notification that wrote `waiting` unconditionally would
///   flip the plan's red back to green while the dialog is still on screen. A
///   status already reading `needs` is left exactly as it is.
/// - **It downgrades a stale `working`.** A turn that ended without a `Stop`
///   (an interrupt) leaves `working` behind; the idle notification is the only
///   event that then says otherwise.
/// - **`busy` still wins over idleness.** The notification's own payload cannot
///   see background work — it carries only `notification_type` and `message`
///   (measured) — so the answer comes from the flag the `Stop` hook left behind,
///   which is written from the one payload that does know. Same for the
///   `PreCompact` flag: compaction fires nothing between its endpoints.
///
/// `notification_type` is therefore no longer read: both kinds get the same
/// answer, and the matcher is what limits which ones arrive.
fn notification(ctx: &Ctx) -> anyhow::Result<()> {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let _ = std::fs::write(ctx.state_dir.join(ctx.id_str()), notify_status(ctx));
    Ok(())
}

/// The whole decision `notification` makes, split out so a test can drive the
/// real thing rather than a copy of it (the hook itself reads stdin, which a test
/// cannot hand it).
fn notify_status(ctx: &Ctx) -> &'static str {
    if read_field_or_line(&ctx.state_dir.join(ctx.id_str())).as_deref() == Some("needs") {
        return "needs";
    }
    let busy = background_flag(ctx).exists() || compacting_flag(ctx).exists();
    if busy {
        "working"
    } else {
        "waiting"
    }
}

fn compacting_flag(ctx: &Ctx) -> PathBuf {
    ctx.compacting_dir.join(ctx.id_str())
}

/// Compaction has started (`/compact`, or an automatic one when the context
/// fills). It can run for minutes and fires **no other hook while it runs** —
/// measured on a real session: `PreCompact` 09:24:19, the `SessionStart` that
/// ends it 09:24:53, and nothing in between. `/compact` does not even fire
/// `UserPromptSubmit` (it is a local command, not a prompt), so without this the
/// status file still says whatever the last turn left — and the 60 s idle
/// notification then overwrites it with `needs`, mid-compaction. Measured:
/// `PreCompact` 09:18:10 → `Notification{idle_prompt}` 09:19:10, to the second.
///
/// The `trigger` is kept because it decides what the END of compaction means:
/// after a manual `/compact` the instance is idle at its prompt, but an
/// automatic one happens mid-turn and the turn carries on afterwards.
fn precompact(ctx: &Ctx) -> anyhow::Result<()> {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let trigger = serde_json::from_str::<serde_json::Value>(&input)
        .ok()
        .and_then(|j| {
            j.get("trigger")
                .and_then(|v| v.as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "manual".into());
    begin_compaction(ctx, &trigger);
    Ok(())
}

/// `precompact` past its stdin. The flag keeps two lines: the `trigger`, and
/// whether the instance was **idle** when the compaction began.
///
/// The second line exists because `auto` does not mean "mid-turn". Claude Code
/// also compacts an instance that is sitting at its prompt ("Compacted while
/// idle, before the prompt cache expired"), and reports that as `auto` too.
/// No turn follows it, so no `Stop` ever arrives to correct a `working` written
/// at its end. Measured on StockEm claude#1, 2026-12-16: turn done 11:34
/// (`waiting`, no `bg/` flag), idle compaction 12:29:13 → `working`, and still
/// `working` half an hour later with nothing running.
///
/// A flag that is already there keeps its own answer: the status under a
/// second `PreCompact` is the `working` the first one wrote.
fn begin_compaction(ctx: &Ctx, trigger: &str) {
    let status_file = ctx.state_dir.join(ctx.id_str());
    let before = match compaction_started_idle(ctx) {
        Some(was) => was,
        None => read_field_or_line(&status_file).unwrap_or_default(),
    };
    let before = match before.as_str() {
        "waiting" | "needs" => before.as_str(),
        _ => "working",
    };
    let _ = std::fs::write(compacting_flag(ctx), format!("{trigger}\n{before}"));
    let _ = std::fs::write(status_file, "working");
}

/// The status the running compaction interrupted (the flag's second line), if
/// the flag has one.
fn compaction_started_idle(ctx: &Ctx) -> Option<String> {
    let flag = std::fs::read_to_string(compacting_flag(ctx)).ok()?;
    flag.lines().nth(1).map(|l| l.trim().to_owned()).filter(|l| !l.is_empty())
}

/// A session began. Only `source == "compact"` is ours: it is the event that
/// ends a compaction (the other sources — startup, resume, clear — are ordinary
/// lifecycle and must not touch a status the restore path already set).
fn sessionstart(ctx: &Ctx) -> anyhow::Result<()> {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let payload = serde_json::from_str::<serde_json::Value>(&input).ok();
    // Before the `source` gate: which transcript this session opened is worth
    // knowing whatever started it, and a `clear` or a `resume` is exactly when
    // the answer changes.
    write_session_uuid(ctx, payload.as_ref());
    if ctx.agent == Agent::Codex {
        // Codex fires this only at the first prompt (S10): from here on it has a
        // thread id and working hooks, which is what the app waits for before it
        // rings it through `codex queue`.
        let ready = crate::agentready_path(&ctx.state_dir, ctx.instance);
        if let Some(dir) = ready.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(ready, "");
    }
    let source = payload
        .as_ref()
        .and_then(|j| j.get("source").and_then(|v| v.as_str()).map(str::to_owned))
        .unwrap_or_default();
    if !is_compaction_end(&source) {
        // startup / resume / clear: whatever Monitors the last session had died
        // with it. Their ids must not keep excusing this session's tasks.
        return Ok(());
    }
    end_compaction(ctx);
    // A role's holder reads its role again: the summary never carries it whole.
    if let Some(role) = crate::roles::held_by(&ctx.state_dir, ctx.instance) {
        let out = serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "SessionStart",
                "additionalContext": crate::roles::reread_line(&role),
            }
        });
        println!("{out}");
    }
    Ok(())
}

/// A compaction finished: a real status again, the flag gone, and a ⌘⇧K
/// request handed back to the app. Claude says so with `SessionStart[compact]`,
/// Codex with `PostCompact` (S9).
fn end_compaction(ctx: &Ctx) {
    let _ = std::fs::write(ctx.state_dir.join(ctx.id_str()), compaction_end_status(ctx));
    let manual = compaction_trigger(ctx).as_deref() != Some("auto");
    clear_compacting(ctx);
    mark_compact_resume(ctx, manual);
}

/// Codex's `PostCompact`: the end of a compaction (`end_compaction`).
fn postcompact(ctx: &Ctx) -> anyhow::Result<()> {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    end_compaction(ctx);
    // `PostCompact` adds no context of its own, so the next hook that does
    // carries the role's re-read note (`take_role_reread`).
    if crate::roles::held_by(&ctx.state_dir, ctx.instance).is_some() {
        let mark = crate::roles::reread_path(&ctx.state_dir, ctx.instance);
        if let Some(dir) = mark.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(mark, "");
    }
    Ok(())
}

/// The re-read note a compaction left for a role's holder, once
/// (`roles::REREAD_DIR`).
fn take_role_reread(ctx: &Ctx) -> Option<String> {
    std::fs::remove_file(crate::roles::reread_path(&ctx.state_dir, ctx.instance)).ok()?;
    crate::roles::held_by(&ctx.state_dir, ctx.instance).map(|r| crate::roles::reread_line(&r))
}

/// The `/compact` the app typed for a ⌘⇧K request has finished: hand it back to
/// the app, which types the resume prompt. Also from `requested` when the
/// compaction was manual — someone typed `/compact` by hand before the app
/// did, and that is the compact the request was for. An automatic compaction
/// while the request is still `requested` is not the one we asked for.
fn mark_compact_resume(ctx: &Ctx, manual: bool) {
    match compact_phase(ctx).as_deref() {
        Some("compacting") => {}
        Some("requested") if manual => {}
        _ => return,
    }
    let _ = std::fs::write(compactreq_file(ctx), "resume");
}

/// The running compaction's `trigger` (`precompact` keeps it in the flag).
fn compaction_trigger(ctx: &Ctx) -> Option<String> {
    let flag = std::fs::read_to_string(compacting_flag(ctx)).ok()?;
    Some(flag.lines().next().unwrap_or_default().trim().to_owned())
}

/// `SessionStart` also fires for `startup`, `resume` and `clear`; only the
/// compaction one ends a compaction, and the others must leave the status alone.
fn is_compaction_end(source: &str) -> bool {
    source == "compact"
}

/// What the instance is doing the moment a compaction finishes. A manual
/// `/compact` leaves it idle at the prompt; an automatic one interrupted a turn
/// that now resumes, and reporting a green "ready" dot in the middle of that
/// turn would be the same lie in the other direction. An automatic one that
/// began while the instance was idle interrupted nothing, and puts back the
/// status it found (`begin_compaction`).
fn compaction_end_status(ctx: &Ctx) -> &'static str {
    if compaction_trigger(ctx).as_deref() != Some("auto") {
        return "waiting";
    }
    match compaction_started_idle(ctx).as_deref() {
        Some("waiting") => "waiting",
        Some("needs") => "needs",
        _ => "working",
    }
}

/// Bound how long a stale flag can last. Compaction normally ends with its own
/// `SessionStart`, but a REFUSED one does not: `PreCompact` fires and then Claude
/// Code answers "Not enough messages to compact" and nothing else happens
/// (measured). Any hook that proves the instance is doing something else clears
/// it, so the worst case is one status word until the next prompt or turn end.
fn clear_compacting(ctx: &Ctx) {
    let _ = std::fs::remove_file(compacting_flag(ctx));
}

/// Release every lock currently held by this instance (per-turn lifetime).
fn release_my_locks(ctx: &Ctx) {
    if let Ok(entries) = std::fs::read_dir(&ctx.locks_dir) {
        for entry in entries.flatten() {
            let file = entry.path();
            if read_field(&file, "instance") == Some(ctx.id_str()) {
                let _ = std::fs::remove_file(&file);
            }
        }
    }
}

/// The tools whose `PostToolUse` legitimately ends a `needs`: answering the
/// question, or approving/rejecting the plan. Their `PreToolUse` is what wrote
/// `needs` in the first place (`askq`, `plan`), so this is the same pair read
/// from the other end.
const DIALOG_TOOLS: &[&str] = &["AskUserQuestion", "ExitPlanMode"];

/// `PostToolUse`'s status write: `working`, unless a dialog is on screen and this
/// is not that dialog's own tool call.
///
/// Split out of the handler so a test can drive it without stdin — the handler
/// reads stdin to EOF, which never comes under a test runner. Same reason
/// `write_needs` is split out of `askq`/`plan`.
fn write_working_unless_a_dialog_waits(ctx: &Ctx, payload: &str) {
    let status_path = ctx.state_dir.join(ctx.id_str());
    let pending_dialog = read_field_or_line(&status_path).as_deref() == Some("needs");
    if !pending_dialog || tool_name_is_dialog(payload) {
        let _ = std::fs::write(&status_path, "working");
    }
}

/// Is this `PostToolUse` payload the instance re-arming its own hub listener?
///
/// Matched on the **command**, not on the tool name alone — `command_is_hub_listener`
/// is the one spelling of "this is our listener", shared with `background_work_running`
/// and `reap_orphaned_listeners`. A `Monitor` watching anything else is ordinary
/// work and must not be hidden.
///
/// An unparseable payload reads as **not** the re-arm, which is the safe
/// direction: the cost of being wrong that way is one yellow flicker the user did
/// not need, against silently hiding a turn that did something real.
fn is_listener_rearm(payload: &str) -> bool {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(payload) else {
        return false;
    };
    if json.get("tool_name").and_then(|v| v.as_str()) != Some("Monitor") {
        return false;
    }
    json.get("tool_input")
        .and_then(|i| i.get("command"))
        .and_then(|v| v.as_str())
        .is_some_and(command_is_hub_listener)
}

/// Mark this turn as a re-arm-only candidate (see `QUIETTURN_DIR`).
fn mark_quiet_turn(ctx: &Ctx) {
    let path = crate::quiet_turn_path(&ctx.state_dir, ctx.instance);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, "");
}

/// This turn did something other than re-arm, or has ended: it is shown like
/// any other.
fn clear_quiet_turn(ctx: &Ctx) {
    let _ = std::fs::remove_file(crate::quiet_turn_path(&ctx.state_dir, ctx.instance));
}

fn quiet_turn(ctx: &Ctx) -> bool {
    crate::quiet_turn_path(&ctx.state_dir, ctx.instance).exists()
}

/// Is this `PostToolUse` payload the dialog's own — i.e. the user just answered?
///
/// A payload that will not parse, or carries no `tool_name`, reads as **not** the
/// dialog: the failure that matters is clearing a red dot nobody attended to, so
/// the unknown case leaves the question visible. (The opposite default would turn
/// any malformed payload into a silently answered question.)
fn tool_name_is_dialog(payload: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(payload)
        .ok()
        .as_ref()
        .and_then(|j| j.get("tool_name"))
        .and_then(|v| v.as_str())
        .is_some_and(|name| DIALOG_TOOLS.contains(&name))
}

/// Handle a PostToolUse event: keep the sidebar status `working` (preserving the
/// old `printf` hook) *unless* a dialog is on screen, and inject a mid-turn nudge
/// (once) when (a) new hub mail
/// has arrived, (b) a peer this instance knew about has closed — so it stops
/// messaging / waiting on / deferring to an instance that's gone — or (c) this
/// instance still hasn't named its sidebar row. All three are deduped: mail via
/// the `<id>.notified` high-water mark, departures via the `peers/<id>` baseline
/// (see `departed_peers`), naming via the per-turn `namenudge/<id>` count. At most
/// one nudge is emitted per tool call (a hook can print only one decision), so the
/// notes are combined.
///
/// ## Why the status write is conditional
///
/// **A background agent's tool calls fire `PostToolUse` in the PARENT session.**
/// Measured on a real `claude` 2.1.274 (`scratchpad/askqprobe.py`, 2026-09-17):
/// an instance that launches a background agent and then opens an
/// `AskUserQuestion` dialog gets ~one `PostToolUse` every two seconds for as long
/// as the agent runs, *while the dialog sits unanswered* —
///
/// ```text
/// 11:44:30  PreToolUse   tool=AskUserQuestion      → needs
/// 11:44:32  PostToolUse  tool=ToolSearch           → working   (the agent's)
/// 11:44:35  PostToolUse  tool=Bash                 → working
/// 11:44:36  Notification ntype=permission_prompt   → waiting (!)
/// …20 more PostToolUse tool=Bash…
/// 11:45:54  PostToolUse  tool=AskUserQuestion      → the answer, at last
/// ```
///
/// — so an unconditional write painted over the one status that means "one
/// keystroke from you unblocks this". And it did not stop at yellow: the dialog's
/// own `permission_prompt` fires ~6 s later, `notification`'s needs-preserving
/// guard found `working` rather than `needs` by then, and the row went **green**
/// in front of a question nobody had answered.
///
/// It cannot be a blanket guard, because the event that *legitimately* ends a
/// `needs` is also a `PostToolUse` — `tool=AskUserQuestion` at 11:45:54 above, the
/// user's answer. So the rule is keyed on the tool: while the status reads
/// `needs`, only `DIALOG_TOOLS` may clear it, and everything else leaves it
/// alone.
///
/// The payload is parsed **only** in that state. This hook forks on every single
/// tool call and the payload carries the whole `tool_response` (a `Read` of a big
/// file, a long `Bash` output), so paying `serde_json` on the common path to learn
/// one field would be the wrong trade — and a pending dialog is rare.
fn posttooluse(ctx: &Ctx) -> anyhow::Result<()> {
    // Drained whatever we do with it. It used to scan for `Monitor` and record
    // persistent Monitors' task ids here; `Stop` now recognises the hub listener
    // from its own command line instead (see `background_work_running`), so the
    // only thing left worth reading out of it is the tool name.
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    // The re-arm itself is the one tool call allowed to leave the row alone: a
    // `working` dot here is the twice-an-hour flicker this whole marker exists to
    // remove. Anything else ends the candidacy on its first call — including a
    // second Monitor watching something real — and the turn is shown normally
    // from that moment on, status included.
    if quiet_turn(ctx) && is_listener_rearm(&input) {
        return Ok(());
    }
    clear_quiet_turn(ctx);
    write_working_unless_a_dialog_waits(ctx, &input);
    if ctx.agent == Agent::Codex {
        // Parsed only when the throttle lets a refresh through.
        write_codex_ctx(ctx, None, false);
    }
    // A Docs/Sheets page this call used or made goes on the project's list.
    // Parsed only when the host is in there at all (see the cost note above).
    if input.contains(".dreamvps.com/") {
        if let Ok(payload) = serde_json::from_str::<serde_json::Value>(&input) {
            let links = crate::doclink::from_tool_call(&payload);
            crate::doclink::report(&ctx.state_dir, ctx.instance, false, &links);
        }
    }
    drop(input);

    let mut notes: Vec<String> = Vec::new();

    // (a) New hub mail arrived mid-turn?
    let unread = crate::mcp::unread_for(ctx, ctx.instance);
    let marker = notified_marker(ctx);
    let last: usize = read_field_or_line(&marker)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if unread > last {
        notes.push(format!(
            "You have {unread} unread message(s) from other instances — call \
             mcp__mulpex__hub_inbox to read them (a peer may be coordinating a change that \
             affects your work)."
        ));
    }
    // Track the high-water mark (whether it rose or fell, e.g. after a hub_inbox
    // read cleared it) so each new message nudges exactly once.
    let _ = std::fs::write(&marker, unread.to_string());

    // (b) Did a peer this instance knew about close mid-turn?
    let departed = departed_peers(ctx);
    if !departed.is_empty() {
        notes.push(departed_nudge(ctx, &departed));
    }

    // (c) Still unnamed a few tool calls into the turn?
    if name_nudge_due(ctx) {
        notes.push(NAME_NUDGE_MIDTURN.to_string());
    }

    let mut context: Vec<String> = Vec::new();
    if !notes.is_empty() {
        context.push(format!("[Mulpex hub] {}", notes.join("\n\n")));
    }
    if let Some(note) = take_role_reread(ctx) {
        context.push(note);
    }
    // (d) The user pressed ⌘⇧K: on every tool call until the turn ends, so a long
    // turn cannot forget it.
    if compact_requested(ctx) && compact_note_due(ctx) {
        context.push(COMPACT_NOTE.to_string());
    }

    if !context.is_empty() {
        let out = serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "PostToolUse",
                "additionalContext": context.join("\n\n"),
            }
        });
        println!("{out}");
    }
    Ok(())
}

/// The first line of a codex wake turn's context (see `codex::wake_line`).
const CODEX_WAKE_NOTE: &str = "[Mulpex hub] This turn is Mulpex ringing you for hub mail: call \
     mcp__mulpex__hub_inbox FIRST, before anything else, then act on what it returns.";

/// What a claude is told, mid-turn, after the user asks for a compact (⌘⇧K).
pub(crate) const COMPACT_NOTE: &str = "[Mulpex] The user wants to /compact this conversation \
     now. Stop at the NEXT safe checkpoint: finish only the step you are on (leave nothing \
     half-done), do not start new steps, and end your turn with one short line saying where you \
     stopped and what is next. Mulpex will run /compact and then tell you to continue.";

fn compactreq_file(ctx: &Ctx) -> PathBuf {
    crate::compactreq_path(&ctx.state_dir, ctx.instance)
}

fn compact_phase(ctx: &Ctx) -> Option<String> {
    read_field_or_line(&compactreq_file(ctx))
}

/// A ⌘⇧K request is waiting for this claude to reach a checkpoint.
fn compact_requested(ctx: &Ctx) -> bool {
    compact_phase(ctx).as_deref() == Some("requested")
}

/// How often COMPACT_NOTE may repeat while a request stands, per agent. A claude
/// gets it on every tool call. A codex's code-mode `exec` runs several inner
/// tools in one go and `PostToolUse` fires for each, so it got the note 4–5
/// times a call (seen 2026-11-01); at most once per window is enough to keep a
/// long turn from forgetting it.
fn compact_note_every(agent: Agent) -> Option<std::time::Duration> {
    match agent.cli() {
        Agent::Claude | Agent::Local => None,
        Agent::Codex => Some(std::time::Duration::from_secs(30)),
    }
}

/// `compactnote/<id>`: when the note was last injected.
fn compact_note_file(ctx: &Ctx) -> PathBuf {
    ctx.state_dir.join("compactnote").join(ctx.id_str())
}

/// Whether COMPACT_NOTE goes on this tool call (and, if so, record it). Always
/// for an agent with no window; otherwise when it has not gone out since the
/// request was written, or not for a full window.
fn compact_note_due(ctx: &Ctx) -> bool {
    let Some(every) = compact_note_every(ctx.agent) else { return true };
    let mtime = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let marker = compact_note_file(ctx);
    let due = match (mtime(&marker), mtime(&compactreq_file(ctx))) {
        (Some(last), Some(req)) if last >= req => last.elapsed().map_or(true, |a| a >= every),
        _ => true,
    };
    if due {
        if let Some(d) = marker.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(&marker, "");
    }
    due
}

/// A one-line nudge naming the instances that have just closed, told to the
/// surviving instance so it drops any coordination that involved them.
fn departed_nudge(ctx: &Ctx, ids: &[usize]) -> String {
    let list = ids.iter().map(|i| ctx.addr_of(&i.to_string())).collect::<Vec<_>>().join(", ");
    let verb = if ids.len() == 1 { "has" } else { "have" };
    format!(
        "Instance(s) {list} {verb} closed and are no longer running. Disregard any \
         earlier coordination, waiting, or plans that involve them — they can't reply or act, \
         and their file locks are released. Call mcp__mulpex__hub_instances if you need the \
         current instance list."
    )
}

/// This instance's "known live peers" baseline, kept in a `peers/` subdir so the
/// App's integer-named state scans (status files, `live_ids` fallback) never pick
/// it up. Diffing it against the current live peers detects a peer closing.
fn seen_peers_file(ctx: &Ctx) -> PathBuf {
    ctx.state_dir.join("peers").join(ctx.id_str())
}

/// Reset this instance's known-peers baseline to the current live peers. Called
/// at prompt submit (right after the model receives a fresh peer snapshot), so a
/// mid-turn departure is measured against exactly what the model was told.
fn seed_seen_peers(ctx: &Ctx) {
    write_seen_peers(ctx, &crate::mcp::peer_ids(ctx));
}

/// Diff the stored known-peers baseline against the current live peers: return
/// the ids that have since vanished (closed), and reset the baseline to the
/// current set so each departure is nudged exactly once. New peers (spawned this
/// turn) are folded into the baseline silently — only closures are reported.
fn departed_peers(ctx: &Ctx) -> Vec<usize> {
    let prev: Vec<usize> = read_field_or_line(&seen_peers_file(ctx))
        .map(|s| s.split_whitespace().filter_map(|t| t.parse().ok()).collect())
        .unwrap_or_default();
    let current = crate::mcp::peer_ids(ctx);
    let departed: Vec<usize> = prev.into_iter().filter(|id| !current.contains(id)).collect();
    write_seen_peers(ctx, &current);
    departed
}

fn write_seen_peers(ctx: &Ctx, ids: &[usize]) {
    let file = seen_peers_file(ctx);
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = ids.iter().map(usize::to_string).collect::<Vec<_>>().join(" ");
    let _ = std::fs::write(&file, body);
}

/// Rule on whether this instance's spawn task actually arrived, by comparing the
/// prompt `claude` really received against what Mulpex put on its command line.
///
/// This runs in the child, and it is the ONLY vantage point in the system with
/// that comparison available: the app knows what it sent, `claude` knows what it
/// got, and nothing else sees both. That gap is what let a truncated brief be
/// reported as delivered — the task used to be typed into the TUI, `claude` capped
/// the paste at one tty read (measured: 1022 characters regardless of input size),
/// and a turn started, so every signal the app could check said success.
///
/// Absent expectation file = not a spawned child (or already ruled on): stay out
/// of the way. Delivery is argv now and cannot truncate; this is the detector that
/// keeps the next mechanism honest.
fn verify_spawn_delivery(ctx: &Ctx, received: &str) {
    let expected_path = crate::spawn_expected_path(&ctx.state_dir, ctx.instance);
    let Ok(expected) = std::fs::read_to_string(&expected_path) else {
        return;
    };
    let verdict_path = crate::spawn_delivery_path(&ctx.state_dir, ctx.instance);
    if received.trim() == expected.trim() {
        let _ = std::fs::remove_file(&verdict_path); // delivered, and verified so
    } else {
        // Started, but not on what was sent. Distinct from `failed` (never
        // started): the instance IS working, which is precisely what makes this
        // the dangerous case — left unsaid it looks like a healthy child, and the
        // spawner would never think to check.
        let _ = std::fs::write(&verdict_path, "partial");
    }
    let _ = std::fs::remove_file(&expected_path);
}

/// Handle a UserPromptSubmit event: (a) mark this instance `working` (preserving
/// the old `printf` status hook), (b) capture the submitted prompt as this
/// instance's baseline task for the hub, and (c) inject a compact snapshot of the
/// other instances into this turn via `additionalContext`.
fn userpromptsubmit(ctx: &Ctx) -> anyhow::Result<()> {
    let status_path = ctx.state_dir.join(ctx.id_str());
    // Read before overwriting: a turn we block never runs, so no `Stop` hook will
    // fire to correct this, and the row would sit on `working` forever.
    let prior_status = std::fs::read_to_string(&status_path).ok();
    let _ = std::fs::write(&status_path, "working");
    clear_compacting(ctx);

    let mut input = String::new();
    // Whether this turn is the runtime injecting an event rather than the user
    // talking. Kept out of the parse block because the nudges below need it.
    let mut system_turn = false;
    // ...and whether it is the one system turn we *asked* for. ⌘⇧R lets the wake
    // through precisely so the nudges can ride on it, so this has to re-open the
    // gate `system_turn` closes — without it the exemption buys a turn that still
    // never re-arms, which is the whole thing it exists to prevent.
    let mut sanctioned_resume = false;
    let mut codex_wake_turn = false;
    // A Monitor just expired. If it was the hub listener and nothing else is
    // listening, this system turn is the one chance to re-arm — see
    // `monitor_expiry_turn`.
    let mut expiry_turn = false;
    if std::io::stdin().read_to_string(&mut input).is_ok() {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&input) {
            // Claude Code's UserPromptSubmit payload carries the text under
            // `prompt` (NOT `userPrompt`) — see code.claude.com/docs hooks.
            if let Some(prompt) = json.get("prompt").and_then(|v| v.as_str()) {
                // The sidebar task should reflect the USER's work, so skip prompts
                // that aren't the user talking: (a) prompts Mulpex injects itself
                // (the hub-listener bootstrap, tagged with MULPEX_SENTINEL), and
                // (b) runtime-injected event turns — a Monitor wake or a background
                // job completion arrives as a synthetic `<task-notification>…`
                // prompt. Neither should overwrite the task.
                let p = prompt.trim_start();
                if ctx.agent == Agent::Codex {
                    write_codex_session(ctx, Some(&json));
                }
                // Codex has no task-notification: its hub wake is Mulpex ringing
                // with a `codex::wake_line` (`codex queue`). It is a system turn —
                // no task capture, no unmute, no nudges — but never a silent one:
                // it exists only because mail is waiting, so it is real work.
                let codex_wake = ctx.agent == Agent::Codex && crate::codex::is_wake_line(p);
                if codex_wake {
                    let ack = crate::wake_ack_path(&ctx.state_dir, ctx.instance);
                    if let Some(dir) = ack.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let _ = std::fs::write(ack, now().to_string());
                }
                codex_wake_turn = codex_wake;
                system_turn = codex_wake || p.starts_with("<task-notification");
                expiry_turn = ctx.agent == Agent::Claude && monitor_expiry_turn(p);
                if system_turn && !codex_wake {
                    // Provisionally silent, and the status write above is undone
                    // with it: the overwhelming majority of these wakes are a
                    // Monitor expiry the instance can only answer by re-arming,
                    // and a row that goes yellow for three seconds twice an hour
                    // is the visible half of that cost. `posttooluse` restores
                    // `working` the instant the turn does anything else, so the
                    // dot is late rather than wrong — and a turn that ends here
                    // never moved it at all. → `QUIETTURN_DIR`
                    match &prior_status {
                        Some(s) => {
                            let _ = std::fs::write(&status_path, s);
                        }
                        None => {
                            let _ = std::fs::remove_file(&status_path);
                        }
                    }
                    mark_quiet_turn(ctx);
                } else {
                    // The user is talking. Nothing about this turn is hidden.
                    clear_quiet_turn(ctx);
                }
                if p.starts_with(crate::MULPEX_SENTINEL) {
                    verify_spawn_delivery(ctx, prompt);
                } else if !system_turn {
                    let task = crate::mcp::summarize(prompt);
                    if !task.is_empty() {
                        let _ = std::fs::write(ctx.tasks_dir.join(ctx.id_str()), &task);
                    }
                    // A Docs/Sheets link the user pasted joins the project's list.
                    crate::doclink::report(
                        &ctx.state_dir,
                        ctx.instance,
                        true,
                        &crate::doclink::Link::find_all(prompt),
                    );
                    // The user is talking to this instance, so a ⌘M on it has
                    // been overtaken: the host's poll loop reads this mark and
                    // unmutes the row. It is written in this branch and nowhere
                    // else because this is the only place in the system that
                    // knows the turn is the *user's* — a `<task-notification>`
                    // (a hub wake, a finished background job) fires
                    // `UserPromptSubmit` identically, and unmuting on one would
                    // undo a ⌘M the moment a peer sent mail. Unconditional: the
                    // reader is the only side that knows whether the row is
                    // muted, and the mark is consumed either way.
                    let _ = std::fs::write(crate::user_prompt_path(&ctx.state_dir, ctx.instance), "");
                    // The user talking to an instance that asked to close itself
                    // (and has not been closed yet — e.g. they interrupted that
                    // turn, so no `Stop` fired), or that another instance
                    // scheduled to close (`hub_close` found it busy), wants it
                    // alive. Peer mail does not cancel it; only this branch
                    // knows the turn is theirs.
                    let _ = std::fs::remove_file(crate::closeself_path(&ctx.state_dir, ctx.instance));
                }
                // The restart wake. Swallow it unless ⌘⇧R asked for it — see
                // `orphaned_task_wake` for why this is the whole bug. A Claude
                // Code shape; Codex has no background tasks to orphan.
                if ctx.agent == Agent::Claude && orphaned_task_wake(p) {
                    sanctioned_resume = take_resumed_in_place(ctx);
                    if !sanctioned_resume {
                        match prior_status {
                            Some(s) => {
                                let _ = std::fs::write(&status_path, s);
                            }
                            // Absent reads as `waiting` (`mcp::status_of`'s
                            // default), the truth about a claude that just booted.
                            None => {
                                let _ = std::fs::remove_file(&status_path);
                            }
                        }
                        println!(
                            "{}",
                            serde_json::json!({
                                "decision": "block",
                                "reason": ORPHAN_WAKE_BLOCK_REASON,
                            })
                        );
                        return Ok(());
                    }
                }
            }
        }
    }

    // Assemble this turn's injected context: a one-time reminder to arm the hub
    // listener (only until it's armed), then the peer snapshot. This replaces the
    // old visible PTY bootstrap prompt — a normal instance now starts clean and
    // arms its listener from here, invisibly, on the user's first turn.
    //
    // The two nudges are asked of the USER's turns only. Injected on a
    // `<task-notification>` they are worse than useless: the arm nudge makes the
    // instance start a fresh persistent Monitor, which is precisely the orphan
    // that produces the next restart's wake — the reminder manufacturing the
    // artifact that causes the next reminder. (Measured; see `docs/hub.md`.) The
    // peer snapshot below is NOT gated — a hub wake *is* a task-notification, and
    // it is the turn that most needs to know about unread mail.
    let welcome = nudges_welcome(system_turn, sanctioned_resume);
    let mut parts: Vec<String> = Vec::new();
    // A codex wake leads with the one thing the turn is for. Measured: a codex
    // once acked the ring and never called hub_inbox.
    if codex_wake_turn {
        parts.push(CODEX_WAKE_NOTE.to_string());
    }
    // The role this instance holds, if any: on every turn, so a claude that was
    // already running when it got the role needs no restart to know it.
    if let Some(note) = take_role_reread(ctx) {
        parts.push(note);
    }
    if let Some(role) = crate::roles::held_by(&ctx.state_dir, ctx.instance) {
        parts.push(crate::roles::holder_line(&role));
    }
    // The Board, only while it is in use (has columns). A standing rule, not a one-off
    // ask, so it rides every turn like the peer snapshot: a board change arrives
    // as a hub wake, which is exactly the turn that needs it. It cannot feed
    // itself — following it never writes `board_on`. The columns ride with it,
    // so a column the user just renamed is the one the claude reads.
    if let Some(columns) = board_columns(&ctx.state_dir) {
        parts.push(format!(
            "{}\nThe board's columns, in order:\n{columns}",
            crate::rules::board_rule(ctx.agent)
        ));
    }
    // Information rather than a request, so like the peer snapshot it rides every
    // turn: a hub wake may be the turn that needs the password.
    if let Some(context) = crate::secrets::context(&ctx.state_dir, ctx.instance) {
        parts.push(context);
    }
    // The project's Docs & Sheets, by name, so an existing page is found before a
    // second one is made. Capped (`doclink::NAMES_LIMIT`).
    if let Some(names) = crate::doclink::names_context(&ctx.state_dir) {
        parts.push(names);
    }
    // A codex has no listener: Mulpex rings it (`codex::wake_line`).
    if welcome && ctx.agent == Agent::Claude && !listener_armed(ctx) && !just_started(ctx) {
        parts.push(arm_listener_nudge(ctx));
    } else if !welcome && expiry_turn && !listener_survives_expiry(ctx) {
        // The one system turn allowed to re-arm. Without it a claude whose
        // plugin monitor had died was deaf from its fallback Monitor's 30-minute
        // expiry until the user next typed to it — measured: monorepo#3/#4,
        // 2026-11-04, five hours with mail waiting.
        parts.push(arm_listener_nudge(ctx));
    }
    if welcome && !instance_named(ctx) {
        parts.push(AUTO_NAME_NUDGE.to_string());
    }
    if welcome && ctx.agent == Agent::Claude {
        if let Some(hint) = long_runner_hint(ctx, now()) {
            parts.push(hint);
        }
    }
    // Last, and only in the room left: it is the one part that grows with the
    // project (an orchestrator with a dozen workers wrote 14 KB, and the model
    // saw only the peer list's first 2 KB — never the Board rule after it).
    let used: usize = parts.iter().map(|p| p.chars().count() + 2).sum();
    if let Some(context) = crate::mcp::peers_context_within(ctx, CONTEXT_LIMIT.saturating_sub(used)) {
        parts.push(context);
    }
    if !parts.is_empty() {
        let out = serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "UserPromptSubmit",
                "additionalContext": parts.join("\n\n"),
            }
        });
        println!("{out}");
    }

    // Baseline the peers this turn starts knowing about, so the PostToolUse hook
    // can nudge if any of them close before this turn ends.
    seed_seen_peers(ctx);
    // Restart the tool-call count behind the mid-turn naming reminder, so it gets
    // one shot per turn rather than one per session.
    let _ = std::fs::remove_file(name_nudge_marker(ctx));
    Ok(())
}

/// Hidden reminder injected on each turn while this instance's hub listener is
/// not running (see `HUB_RULES` "INCOMING MESSAGES" for the exact Monitor
/// command). The Monitor `touch`es `armed/<id>` when it starts and again every
/// second it lives, `listener_armed` reads that heartbeat, and the reminder
/// stops. Kept low-key so arming happens in the background of the user's actual
/// first request, not as a separate visible turn.
///
/// It says "not running" rather than "not armed yet" because since monitors
/// started expiring this fires for a listener that *was* armed and has since
/// died, which is the case the heartbeat exists to catch.
const ARM_LISTENER_NUDGE: &str = "[Mulpex hub] Your background hub listener is not running right \
now. Mulpex normally starts it for you at session start, so this is the exceptional case the \
rules mention: it either died or never came up. As part of THIS turn — quietly, in the \
background — arm it yourself: call Monitor with timeout_ms at the maximum the tool allows and \
exactly this command (do NOT copy a Monitor call from earlier in this conversation — an earlier \
one may be superseded):\n";

/// Tail of both nudges: the command itself, spelled the one way `HUB_RULES`
/// spells it. `rules::listener_command` is the single source, and the helper can
/// name its own path because the hook *is* the helper — the same binary the
/// instance is being told to run.
pub(crate) fn nudge_listener_command() -> String {
    std::env::current_exe()
        .map(|p| crate::rules::listener_command(&p))
        .unwrap_or_else(|_| "\"<mulpex-helper>\" listen".to_string())
}

/// Starts with a newline so the command sits on a line of its own: run into the
/// next sentence it reads as one long string, and the thing being copied has to
/// be unambiguous.
const ARM_LISTENER_TAIL: &str = "\nDo not make arming it your whole response and do not narrate it \
beyond a brief mention; just arm it and then continue with what I actually asked. (You'll see this \
reminder only while the listener is down.)";

/// Added to the nudge when `Stop` left a `relisten/<id>` note: the instance has a
/// listener that is *running* yet dead as far as the hub is concerned, or several
/// of them. Without this the plain nudge would have it arm an Nth Monitor beside
/// the ones already there — which is the pile-up the user sees as one hub message
/// producing several wake-ups.
///
/// The "do not copy an earlier Monitor call" clause is the whole point, and it is
/// stated twice on purpose: the measured failure was an instance re-emitting a
/// superseded command out of its own history 71 times across two days and an app
/// update, healing only when `/compact` finally dropped that call from its
/// context.
const RELISTEN_NUDGE: &str = "[Mulpex hub] Your current hub listener is a SUPERSEDED one: it is \
running, but it cannot report that it is alive, so it is not usable and this reminder cannot stop \
— and every turn you are asked again, another one piles up beside it. Fix it as part of THIS turn, \
quietly: call TaskStop on the task id(s) listed at the end of this message, then arm ONE new \
Monitor, with timeout_ms at the maximum the tool allows, using exactly this command (do NOT copy \
the Monitor call from earlier in this conversation — that is the superseded one):\n";

/// The arm nudge for this turn: the plain reminder, plus the repair instruction
/// when `Stop` recorded a listener that needs replacing. The note is consumed
/// here, so a listener that is genuinely fine after the repair does not keep
/// being told about itself.
///
/// Both forms **spell the command out**. The old nudge pointed at "INCOMING
/// MESSAGES in your instructions", and a pointer is what let a superseded copy
/// win: the nearest, most concrete text wins, and for an instance that had armed
/// the same command seventy times that text was its own history.
fn arm_listener_nudge(ctx: &Ctx) -> String {
    let cmd = nudge_listener_command();
    match std::fs::read_to_string(relisten_path(ctx)) {
        Ok(ids) if !ids.trim().is_empty() => {
            let _ = std::fs::remove_file(relisten_path(ctx));
            format!(
                "{RELISTEN_NUDGE}{cmd}{ARM_LISTENER_TAIL} Stale listener task id(s) to stop: {}",
                ids.trim()
            )
        }
        _ => format!("{ARM_LISTENER_NUDGE}{cmd}{ARM_LISTENER_TAIL}"),
    }
}

/// Whether this turn may carry the arm/name nudges.
///
/// A function rather than an inline `||` because getting it wrong is silent both
/// ways, and it was in fact wrong once: gating on `system_turn` alone suppressed
/// the nudges on ⌘⇧R's *sanctioned* wake too, so the exemption bought a turn that
/// still never re-armed — the precise failure it exists to prevent, and invisible
/// except by reading the hook's stdout.
fn nudges_welcome(system_turn: bool, sanctioned_resume: bool) -> bool {
    !system_turn || sanctioned_resume
}

/// Shown in the pane in place of the swallowed wake. Claude Code renders a blocked
/// `UserPromptSubmit` as a warning that also dumps the original prompt, and neither
/// `suppressOutput` nor an empty reason removes it (measured, 2026-09-03) — so the
/// reason is written to explain the notice the user is going to see anyway.
const ORPHAN_WAKE_BLOCK_REASON: &str =
    "[Mulpex hub] Ignored: this is the previous Mulpex run's hub listener being \
reported dead, not a message and not work. Nothing to do.";

/// The restart wake, and the reason idle instances "open by themselves" after every
/// Mulpex update.
///
/// Mulpex kills each `claude`'s whole process group at teardown, so the persistent
/// Monitor backing the hub listener dies with no completion record. On the next
/// launch the resumed session is handed a synthetic
/// `<task-notification><status>stopped</status>… No completion record was found …`
/// prompt, which is a **real turn**: the model wakes, the `UserPromptSubmit` hook
/// fires, its arm nudge lands, and the instance dutifully starts a fresh persistent
/// Monitor — the orphan that does this again next launch. Measured end-to-end in a
/// live transcript (`bvpgm5lxl` → `bjwjmo0kw`, 2026-09-03).
///
/// The match is deliberately narrow. Only the `stopped`-with-no-completion-record
/// shape is swallowed, because that one is *provably* stale: it describes a task
/// belonging to a process this app already killed, so it can never be actionable.
/// Everything else a `<task-notification>` carries goes through untouched — a hub
/// wake (`<event>mulpex: N new hub message(s)</event>`), a background job that
/// genuinely completed or failed, a Monitor the user stopped themselves.
fn orphaned_task_wake(prompt: &str) -> bool {
    prompt.starts_with("<task-notification")
        && prompt.contains("<status>stopped</status>")
        && prompt.contains("No completion record was found")
}

/// A `<task-notification>` reporting that a Monitor ENDED — hit its time limit,
/// or its process exited. Claude Code's wordings, collected from every
/// transcript on the VM (2.1.316–2.1.318, 2026-11-04):
/// - `<event>[Monitor expired after 30m with 4 events delivered. …]</event>`
/// - `<summary>Monitor "…" ended without producing output (exit 0)</summary>` —
///   what every plugin listener said on 2026-11-03 18:11Z as it died
/// - `… script failed (exit 143)`, `… stream ended`, `… stopped`
///
/// A live event is `<summary>Monitor event: "…"</summary>` and is excluded. The
/// restart wake (`stopped` + no completion record) never reaches here — it is
/// swallowed first (`orphaned_task_wake`). Which Monitor it was is not trusted
/// from the description (the model picks it); `listener_survives_expiry` asks
/// the hub's own lock instead, so a CI watcher ending beside a live listener
/// nudges nothing.
fn monitor_expiry_turn(prompt: &str) -> bool {
    prompt.starts_with("<task-notification")
        && (prompt.contains("[Monitor expired after")
            || (prompt.contains("<summary>Monitor \"") && !prompt.contains("<summary>Monitor event:")))
}

/// How long the expiry turn waits before it asks who holds the lock.
/// Long enough for the ended listener to be gone (one whose shell was killed
/// notices within its 1 s tick) and for a queued one to take over (another 1 s).
const EXPIRY_HANDOVER_WAIT: Duration = Duration::from_secs(3);

/// On a Monitor-expiry turn: is a hub listener process still serving this
/// instance? The `armed/<id>` heartbeat cannot answer — the expired listener
/// touched it a second ago — so this asks `listeners/<id>`, whose pid dies with
/// the listener.
///
/// It must wait the whole time, never return on the first live answer. Claude
/// Code reports the ending while the listener is still dying: on 2026-12-22 the
/// hook answered 10 ms after the notice, found that pid alive, and stayed quiet —
/// StockEm#1 and #3 both went deaf on the notice meant to save them.
fn listener_survives_expiry(ctx: &Ctx) -> bool {
    listener_survives(&ctx.state_dir, ctx.instance, EXPIRY_HANDOVER_WAIT)
}

fn listener_survives(state_dir: &std::path::Path, id: usize, settle: Duration) -> bool {
    std::thread::sleep(settle);
    crate::listen::listener_process_alive(state_dir, id)
}

/// Consume the ⌘⇧R flag, reporting whether it was there. Deleted on read: it
/// sanctions exactly one wake, so a later app restart of the same instance is back
/// to being ordinary restart noise.
fn take_resumed_in_place(ctx: &Ctx) -> bool {
    let path = crate::resumed_in_place_path(&ctx.state_dir, ctx.instance);
    path.exists() && std::fs::remove_file(&path).is_ok()
}

/// How long `armed/<id>` may go untouched before the listener counts as dead.
/// The loop touches it once a second, so anything past a few seconds is a
/// stopped listener; the margin is for a machine that slept or a very loaded box.
const LISTENER_HEARTBEAT_GRACE: Duration = Duration::from_secs(30);

/// Whether this instance's hub listener is **alive**, not merely whether it was
/// ever armed.
///
/// `armed/<id>` is a heartbeat: the listener `touch`es it when it starts and then
/// again on every pass of its one-second loop (`HUB_RULES` "INCOMING MESSAGES"),
/// so the file's *mtime* is the liveness signal and its mere existence is not.
///
/// The distinction became load-bearing when Claude Code removed persistent
/// Monitors. Every monitor now expires (30 min at most), so a listener stops on
/// its own while the flag it wrote sits there forever — and the arm nudge, which
/// is the only thing that ever gets one re-armed, is gated on exactly this
/// function. Testing existence meant a listener died silently at the 30-minute
/// mark and the instance was never woken by peer mail again, with nothing
/// anywhere saying so. Testing freshness makes the nudge come back by itself.
///
/// A fresh `state_dir` per Mulpex launch (and thus per `--resume`, which kills
/// the old Monitor) still means the flag is absent at startup, so restored
/// instances re-arm as before.
fn listener_armed(ctx: &Ctx) -> bool {
    let path = ctx.state_dir.join("armed").join(ctx.id_str());
    let Ok(modified) = std::fs::metadata(&path).and_then(|m| m.modified()) else {
        return false;
    };
    // A clock that moved backwards leaves `elapsed()` erroring; treat that as
    // alive rather than nudging an instance whose listener is probably fine.
    modified
        .elapsed()
        .map(|age| age < LISTENER_HEARTBEAT_GRACE)
        .unwrap_or(true)
}

/// Whether this claude started moments ago and its listener has not come up yet.
/// One started with a task on its command line (hub_spawn, a role's Start) runs
/// its first `UserPromptSubmit` in the same second as `SessionStart`, before
/// Claude Code starts the plugin's monitor — and the nudge then made it arm a
/// second listener, which delivers every message twice. Measured 2026-12-24.
fn just_started(ctx: &Ctx) -> bool {
    let age = |dir: &str| {
        let m = std::fs::metadata(ctx.state_dir.join(dir).join(ctx.id_str())).and_then(|m| m.modified()).ok()?;
        m.elapsed().ok()
    };
    let Some(up) = age(crate::PIDS_DIR) else { return false };
    // A heartbeat from before this process belongs to the row's last claude.
    up < LISTENER_HEARTBEAT_GRACE && age("armed").is_none_or(|beat| beat > up)
}

/// Hidden reminder injected each turn until this instance has named its own
/// sidebar row (`mcp__mulpex__hub_set_name`, which writes the `named/<id>` flag
/// `instance_named` reads). Same self-healing shape as `ARM_LISTENER_NUDGE`.
///
/// Without a name a row falls back to showing the captured prompt, which is the
/// user's *last request* verbatim — long, and wrong the moment the session moves
/// on. Deliberately permission to *defer*: a first turn of "hi" or "what does
/// this crate do?" has nothing to name a session after, and being re-asked next
/// turn is cheaper than a row labelled after a throwaway question.
const AUTO_NAME_NUDGE: &str = "[Mulpex hub] This instance has no sidebar name yet. As part of \
THIS turn — quietly, in the background — call mcp__mulpex__hub_set_name with a short label for \
the work you're starting: 2-5 words, in the same language I write to you in, naming the TASK (not \
you, not the tool). Do not narrate it beyond a brief mention, and do not make it your whole \
response; just name it and continue with what I actually asked. If this turn doesn't yet make \
clear what the session is about, skip it — you'll be reminded next turn. (You'll see this \
reminder only until the instance is named.)";

/// Whether this instance has a sidebar name, i.e. `named/<id>` exists. The flag
/// is written by `hub_set_name` (this instance naming itself), and by Mulpex when
/// the *user* renames the row (⌘R) or when a restored session comes back with a
/// name — so a name the user chose is never nudged over. A fresh `state_dir` per
/// launch is why the restore case has to seed it explicitly, unlike `armed`.
fn instance_named(ctx: &Ctx) -> bool {
    crate::named_flag_path(&ctx.state_dir, ctx.instance).exists()
}

/// How many tool calls into a turn the mid-turn naming reminder fires.
///
/// `AUTO_NAME_NUDGE` arrives with the user's prompt and is easy to *acknowledge*
/// and then lose: measured on a live instance, claude#6 opened its turn with "I'll
/// start by arming the hub listener and naming this instance", armed the Monitor
/// (so `armed/<id>` was written — proof the nudge landed), and then spent three
/// minutes on the actual task and never called `hub_set_name`. `named/<id>` was
/// absent and `namereq/` empty afterwards, so nothing was refused; the reminder was
/// simply dropped, and the next one would not come until the user's *next* prompt.
///
/// So naming gets the second chance hub mail already has (`posttooluse`). A few
/// calls in is the useful moment: late enough that the model knows what the session
/// is about, early enough that the row is labelled while the work is still running.
const NAME_NUDGE_AFTER_TOOLS: usize = 3;

/// The mid-turn form of `AUTO_NAME_NUDGE`. Shorter and more direct than the
/// prompt-time one — this instance has already been asked once this turn — but it
/// keeps the same permission to defer, for the same reason.
const NAME_NUDGE_MIDTURN: &str = "You still have no sidebar name, so your row shows my raw prompt \
instead. Call mcp__mulpex__hub_set_name now with a short label (2-5 words, my language, naming \
the TASK) and then carry straight on with what you were doing — one call, no narration, don't \
restate your plan. Skip it only if it's still genuinely unclear what this session is about.";

/// Whether *this* tool call is the one that carries the mid-turn naming reminder:
/// the instance is still unnamed, and this is the Nth call of the turn. The count
/// only advances while unnamed, so a named instance costs nothing.
fn name_nudge_due(ctx: &Ctx) -> bool {
    if instance_named(ctx) {
        return false;
    }
    bump_name_nudge(ctx) == NAME_NUDGE_AFTER_TOOLS
}

/// Count this tool call against `NAME_NUDGE_AFTER_TOOLS` and return the new total.
///
/// Kept in its own `namenudge/` subdir rather than beside the status files: the
/// App's state scans pick up bare-integer filenames at the root, and `mcp::live_ids`
/// falls back to exactly that — the same reason `peers/` is a subdir. The counter is
/// cleared at each `UserPromptSubmit`, so the nudge fires at most once per turn.
fn bump_name_nudge(ctx: &Ctx) -> usize {
    let path = name_nudge_marker(ctx);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let count = read_field_or_line(&path)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0)
        + 1;
    let _ = std::fs::write(&path, count.to_string());
    count
}

fn name_nudge_marker(ctx: &Ctx) -> PathBuf {
    ctx.state_dir.join("namenudge").join(ctx.id_str())
}

/// Emit a PreToolUse deny naming the holder (and what they're working on, when
/// known), for both edit and Bash conflicts. The wording frames the lock as
/// normal coordination so the blocked instance switches work instead of trying
/// to bypass it or asking the user — reinforcing the injected hub rules.
fn deny_edit(ctx: &Ctx, path: &Path, owner: &str) {
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    // The holder's current task, if they've published one (auto from their
    // prompt or via hub_set_focus).
    let doing = read_field_or_line(&ctx.tasks_dir.join(owner))
        .filter(|t| !t.is_empty())
        .map(|t| format!(", who is working on: \"{t}\""))
        .unwrap_or_default();
    let holder = ctx.addr_of(owner);
    let reason = format!(
        "{name} is locked by {holder}{doing} (editing it now). This is normal \
         multi-instance coordination, not an error — do NOT try to bypass it (no shell \
         workarounds) and do NOT ask the user about it. Work on a different file/task, or \
         stop and let that instance finish; the lock releases when its turn ends. You can \
         call mcp__mulpex__hub_file_owner to check a file, or hub_instances to see everyone."
    );
    emit("deny", Some(&reason), None);
}

/// Edit fallback when a file stays *actively* held after the full wait budget (or
/// the holder is stuck on the user): proceed with a stale-read awareness note
/// rather than deny. Leans on Claude's intelligence + Claude Code's own "file
/// modified since read" check — exactly the "be aware, don't block forever"
/// tradeoff. Only reached in the rare hot/contended case; the idle-lease frees
/// most files long before this.
fn allow_contended(ctx: &Ctx, path: &Path, owner: &str) {
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let doing = read_field_or_line(&ctx.tasks_dir.join(owner))
        .filter(|t| !t.is_empty())
        .map(|t| format!(", who is working on: \"{t}\""))
        .unwrap_or_default();
    let holder = ctx.addr_of(owner);
    let note = format!(
        "{name} is being edited concurrently by {holder}{doing}. Proceeding anyway: \
         re-read {name} RIGHT NOW immediately before you write it, so your edit applies to \
         its current contents. If Claude Code reports \"File has been modified since read\", \
         that's expected coordination between parallel instances — just re-read and retry, \
         do NOT ask the user and do NOT use shell workarounds."
    );
    emit("allow", None, Some(&note));
}

/// The `key=value` body of a lock token: who holds the file, its path, and the
/// heartbeat timestamp (`ts`) that `lock_is_stale` compares against `LOCK_IDLE`.
fn lock_token(instance: usize, path: &Path) -> String {
    format!("instance={}\npath={}\nts={}\n", instance, path.display(), now())
}

/// A lock is *stale* (reclaimable by a waiter) when its holder hasn't heartbeated
/// it within `LOCK_IDLE` — i.e. acquired the file but moved on to others this
/// turn. A missing/garbled `ts` also reads stale (a waiter shouldn't block on an
/// un-dateable token).
fn lock_is_stale(lock_file: &Path) -> bool {
    match read_field(lock_file, "ts").and_then(|s| s.parse::<u64>().ok()) {
        Some(ts) => now().saturating_sub(ts) >= LOCK_IDLE.as_secs(),
        None => true,
    }
}

/// Read a small single-value file (the task files are a bare line, not `k=v`).
fn read_field_or_line(file: &Path) -> Option<String> {
    std::fs::read_to_string(file)
        .ok()
        .map(|s| s.trim().to_string())
}

/// Print a PreToolUse hook decision as JSON on stdout.
fn emit(decision: &str, reason: Option<&str>, context: Option<&str>) {
    let mut hso = serde_json::json!({
        "hookEventName": "PreToolUse",
        "permissionDecision": decision,
    });
    if let Some(r) = reason {
        hso["permissionDecisionReason"] = serde_json::Value::String(r.to_string());
    }
    if let Some(c) = context {
        hso["additionalContext"] = serde_json::Value::String(c.to_string());
    }
    println!("{}", serde_json::json!({ "hookSpecificOutput": hso }));
}

/// Read a `key=value` line's value from a small meta file.
pub(crate) fn read_field(file: &Path, key: &str) -> Option<String> {
    let content = std::fs::read_to_string(file).ok()?;
    let prefix = format!("{key}=");
    content
        .lines()
        .find_map(|line| line.strip_prefix(&prefix).map(|v| v.trim().to_string()))
}

/// Canonical absolute path for a tool's `file_path`, so two spellings of the
/// same file (relative, symlinked, `..`) map to one lock key. For a not-yet-
/// existing file (a `Write` creating it) `canonicalize` fails, so we canonicalize
/// the existing parent dir and re-append the final component.
pub(crate) fn canonical_target(ctx: &Ctx, raw: &str) -> Option<PathBuf> {
    let p = Path::new(raw);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        ctx.project_dir.join(p)
    };
    if let Ok(c) = std::fs::canonicalize(&abs) {
        return Some(c);
    }
    let parent = abs.parent()?;
    let name = abs.file_name()?;
    Some(std::fs::canonicalize(parent).ok()?.join(name))
}

/// What one hook's `additionalContext` may hold. Over 10,000 chars Claude Code
/// saves it to a file and shows the model a 2 KB preview instead (measured on
/// 2026-10-20: the largest shown whole was exactly 10,000; 10,019 was cut).
/// A margin under that, since it counts UTF-16 units and we count chars.
pub(crate) const CONTEXT_LIMIT: usize = 9_500;

/// The project's Board columns while it is in use — has columns (`board_on`).
pub(crate) fn board_columns(state_dir: &Path) -> Option<String> {
    std::fs::read_to_string(state_dir.join(crate::BOARD_ON_FILE)).ok()
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The delivery check must tell three things apart: the task arrived exactly,
    /// the task arrived MANGLED, and there is nothing to check.
    ///
    /// The middle one is the whole point. When the task was typed into the TUI,
    /// `claude` capped it at one tty read — 1022 characters, measured, whatever the
    /// input size — and the child then worked, confidently, on the first kilobyte
    /// of its brief. The app could not see that: it knows what it sent, the child
    /// knows what it got, and only this hook sees both.
    /// The notice arrives while the ended listener is still dying. A live pid at
    /// that instant is not a survivor; one still alive after the wait is.
    #[test]
    fn a_listener_still_dying_at_the_expiry_notice_is_not_a_survivor() {
        let dir = std::env::temp_dir().join(format!("mulpex-expiry-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join(crate::LISTENERS_DIR)).unwrap();
        let lock = dir.join(crate::LISTENERS_DIR).join("4");

        let mut dying = std::process::Command::new("sleep").arg("0.3").spawn().unwrap();
        std::fs::write(&lock, dying.id().to_string()).unwrap();
        // Reap it, or the zombie still answers `kill(pid, 0)`.
        let reaper = std::thread::spawn(move || dying.wait());
        assert!(crate::listen::listener_process_alive(&dir, 4), "alive when the notice lands");
        assert!(!listener_survives(&dir, 4, Duration::from_millis(1500)));
        let _ = reaper.join();

        std::fs::write(&lock, std::process::id().to_string()).unwrap();
        assert!(listener_survives(&dir, 4, Duration::from_millis(10)), "a real listener stays");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mangled_spawn_task_is_caught_by_the_child_itself() {
        let dir = std::env::temp_dir().join(format!("mulpex-deliv3-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join(crate::SPAWNING_DIR)).unwrap();
        let ctx = test_ctx(&dir, 4);
        let verdict = crate::spawn_delivery_path(&dir, 4);
        let expected_at = crate::spawn_expected_path(&dir, 4);

        let sent = format!(
            "{} Begin the following task, which was assigned to you by claude#2: {}",
            crate::MULPEX_SENTINEL,
            "word ".repeat(1200)
        );
        assert!(sent.len() > 1022, "the fixture must exceed the old paste cap");

        // (a) Nothing expected — not a spawned child. Must not invent a verdict.
        std::fs::write(&verdict, "pending").unwrap();
        verify_spawn_delivery(&ctx, &sent);
        assert_eq!(std::fs::read_to_string(&verdict).unwrap(), "pending");

        // (b) Truncated exactly the way the TUI used to truncate it.
        std::fs::write(&expected_at, &sent).unwrap();
        verify_spawn_delivery(&ctx, &sent[..1022]);
        assert_eq!(
            std::fs::read_to_string(&verdict).unwrap(),
            "partial",
            "a child working on the first 1022 characters of its brief must not read as delivered"
        );

        // (c) The whole thing. Both files go: delivered, and verified so.
        std::fs::write(&verdict, "pending").unwrap();
        std::fs::write(&expected_at, &sent).unwrap();
        verify_spawn_delivery(&ctx, &sent);
        assert!(!verdict.exists(), "a verified delivery leaves no verdict behind");
        assert!(!expected_at.exists(), "the expectation is consumed once ruled on");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn test_ctx(dir: &Path, instance: usize) -> Ctx {
        let state_dir = dir.to_path_buf();
        Ctx {
            instance,
            project_dir: state_dir.clone(),
            locks_dir: state_dir.join("locks"),
            history_dir: state_dir.join("history"),
            tasks_dir: state_dir.join("tasks"),
            inbox_dir: state_dir.join("inbox"),
            waiting_dir: state_dir.join("waiting"),
            bg_dir: state_dir.join("bg"),
            compacting_dir: state_dir.join("compacting"),
            state_dir,
            agent: Agent::Claude,
        }
    }

    #[test]
    fn an_async_askq_becomes_a_card_and_a_flagless_one_does_not() {
        let dir = std::env::temp_dir().join(format!("mulpex-askq-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir, 4);
        let qs = r#"[{"question":"Which?","header":"H","multiSelect":false,"options":[{"label":"A","description":""},{"label":"B","description":""}]}]"#;
        let plain = format!(r#"{{"tool_name":"AskUserQuestion","tool_input":{{"questions":{qs}}}}}"#);
        assert!(queue_async_question(&ctx, &plain).is_none());
        let flagged = format!(
            r#"{{"tool_name":"AskUserQuestion","tool_input":{{"questions":{qs},"metadata":{{"source":"async"}}}}}}"#
        );
        let reason = queue_async_question(&ctx, &flagged).expect("queued");
        assert!(reason.starts_with("Queued as async question q1"), "{reason}");
        let cards = crate::questions::list(&dir);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].instance, 4);
        // Async never touches the dialog or the status word.
        assert!(!crate::dialog_path(&dir, 4).exists());
        assert!(!dir.join("4").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn codex_ctx(dir: &Path, instance: usize) -> Ctx {
        Ctx { agent: Agent::Codex, ..test_ctx(dir, instance) }
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mulpex-{tag}-{}", crate::persist::new_uuid()));
        for sub in ["locks", "history", "tasks", "inbox", "waiting", "bg", "compacting"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        std::fs::canonicalize(&d).unwrap()
    }

    /// A Codex patch names its files in headers, absolute (S5), renames included.
    #[test]
    fn patch_targets_read_every_header() {
        let patch = "*** Begin Patch\n*** Update File: /p/a.rs\n@@\n-x\n+y\n*** Add File: /p/new.rs\n+hi\n\
                     *** Delete File: /p/old.rs\n*** Update File: /p/b.rs\n*** Move to: /p/c.rs\n@@\n*** End Patch\n";
        assert_eq!(patch_targets(patch), vec!["/p/a.rs", "/p/new.rs", "/p/old.rs", "/p/b.rs", "/p/c.rs"]);
        assert!(patch_targets("+*** Update File: inside a hunk is still a header line? no: starts with +").is_empty());
    }

    /// All the patch's files are locked together; if one is held by an instance
    /// that is blocked on the user, the locks this call took are given back.
    #[test]
    fn a_patch_locks_all_its_files_or_none_new() {
        let dir = tmpdir("patch");
        let me = codex_ctx(&dir, 2);
        let (a, b) = (dir.join("a.rs"), dir.join("b.rs"));
        let patch = format!("*** Begin Patch\n*** Update File: {}\n*** Add File: {}\n*** End Patch\n", b.display(), a.display());
        patch_guard(&me, &patch);
        let key = |p: &Path| me.locks_dir.join(format!("{:016x}", fnv1a(p.to_string_lossy().as_bytes())));
        assert_eq!(read_field(&key(&a), "instance").as_deref(), Some("2"));
        assert_eq!(read_field(&key(&b), "instance").as_deref(), Some("2"));
        assert_eq!(read_field(&me.history_dir.join(key(&a).file_name().unwrap()), "instance").as_deref(), Some("2"));
        release_my_locks(&me);

        // claude#1 holds b.rs and is blocked on the user: no waiting, and a.rs
        // (sorted before b.rs or not) must not stay locked by 2.
        let other = test_ctx(&dir, 1);
        std::fs::write(key(&b), lock_token(1, &b)).unwrap();
        std::fs::write(dir.join("1"), "needs").unwrap();
        patch_guard(&me, &patch);
        assert_eq!(read_field(&key(&b), "instance").as_deref(), Some("1"), "the holder keeps its lock");
        assert!(read_field(&key(&a), "instance").as_deref() != Some("2"), "a partial lock leaked");
        release_my_locks(&other);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A lock already held from earlier in the turn is not given back by a
    /// patch that then hits contention.
    #[test]
    fn a_contended_patch_keeps_locks_it_already_had() {
        let dir = tmpdir("patch2");
        let me = codex_ctx(&dir, 2);
        let (a, b) = (dir.join("a.rs"), dir.join("b.rs"));
        let key = |p: &Path| me.locks_dir.join(format!("{:016x}", fnv1a(p.to_string_lossy().as_bytes())));
        std::fs::write(key(&a), lock_token(2, &a)).unwrap();
        std::fs::write(key(&b), lock_token(1, &b)).unwrap();
        std::fs::write(dir.join("1"), "needs").unwrap();
        patch_guard(&me, &format!("*** Update File: {}\n*** Update File: {}\n", a.display(), b.display()));
        assert_eq!(read_field(&key(&a), "instance").as_deref(), Some("2"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Codex's session id comes from the payload, the rollout path is recorded,
    /// and a non-uuid id is ignored.
    #[test]
    fn a_codex_records_its_thread_id_and_rollout() {
        let dir = tmpdir("cxsid");
        let ctx = codex_ctx(&dir, 5);
        let sid = "01a15d0e-4909-7120-8db3-0a31309b9004";
        let rollout = format!("/Users/x/.codex/sessions/2026/10/21/rollout-2026-10-21T09-02-59-{sid}.jsonl");
        write_session_uuid(&ctx, Some(&serde_json::json!({ "session_id": sid, "transcript_path": rollout })));
        assert_eq!(std::fs::read_to_string(crate::session_id_path(&dir, 5)).unwrap(), sid);
        assert_eq!(std::fs::read_to_string(crate::transcript_path(&dir, 5)).unwrap(), rollout);
        write_session_uuid(&ctx, Some(&serde_json::json!({ "session_id": "nope" })));
        assert_eq!(std::fs::read_to_string(crate::session_id_path(&dir, 5)).unwrap(), sid);
        // A claude keeps reading the transcript stem, and never writes transcript/.
        let claude = test_ctx(&dir, 6);
        write_session_uuid(&claude, Some(&serde_json::json!({ "session_id": sid, "transcript_path": rollout })));
        assert!(!crate::session_id_path(&dir, 6).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `[waiting for you]` as the last line is a codex's `needs`; a claude is
    /// never read that way.
    #[test]
    fn the_waiting_marker_is_codex_needs() {
        let dir = tmpdir("cxneeds");
        let p = serde_json::json!({ "last_assistant_message": "A or B?\n\n[waiting for you]" });
        assert!(codex_asked_the_user(&codex_ctx(&dir, 1), Some(&p)));
        assert!(!codex_asked_the_user(&test_ctx(&dir, 1), Some(&p)));
        let q = serde_json::json!({ "last_assistant_message": "done." });
        assert!(!codex_asked_the_user(&codex_ctx(&dir, 1), Some(&q)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Context % from the recorded rollout, throttled unless forced.
    #[test]
    fn a_codex_ctx_comes_from_its_rollout() {
        let dir = tmpdir("cxctx");
        let ctx = codex_ctx(&dir, 3);
        let rollout = dir.join("rollout.jsonl");
        std::fs::write(&rollout, "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"last_token_usage\":{\"total_tokens\":25840},\"model_context_window\":258400}}}\n").unwrap();
        std::fs::create_dir_all(dir.join(crate::TRANSCRIPT_DIR)).unwrap();
        std::fs::write(crate::transcript_path(&dir, 3), rollout.display().to_string()).unwrap();
        write_codex_ctx(&ctx, None, false);
        assert_eq!(std::fs::read_to_string(crate::ctx_path(&dir, 3)).unwrap(), "10.0");
        std::fs::write(&rollout, "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"last_token_usage\":{\"total_tokens\":129200},\"model_context_window\":258400}}}\n").unwrap();
        write_codex_ctx(&ctx, None, false);
        assert_eq!(std::fs::read_to_string(crate::ctx_path(&dir, 3)).unwrap(), "10.0", "throttled");
        write_codex_ctx(&ctx, None, true);
        assert_eq!(std::fs::read_to_string(crate::ctx_path(&dir, 3)).unwrap(), "50.0");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Codex's PostCompact ends a compaction exactly as Claude's
    /// SessionStart[compact] does, including handing a ⌘⇧K back to the app.
    #[test]
    fn end_compaction_is_shared() {
        let dir = tmpdir("cxcompact");
        let ctx = codex_ctx(&dir, 4);
        std::fs::create_dir_all(dir.join(crate::COMPACTREQ_DIR)).unwrap();
        std::fs::write(compacting_flag(&ctx), "manual").unwrap();
        std::fs::write(compactreq_file(&ctx), "compacting").unwrap();
        end_compaction(&ctx);
        assert_eq!(std::fs::read_to_string(dir.join("4")).unwrap(), "waiting");
        assert!(!compacting_flag(&ctx).exists());
        assert_eq!(std::fs::read_to_string(compactreq_file(&ctx)).unwrap(), "resume");

        // A /compact typed by hand before the app typed one (still `requested`).
        std::fs::write(compacting_flag(&ctx), "manual").unwrap();
        std::fs::write(compactreq_file(&ctx), "requested").unwrap();
        end_compaction(&ctx);
        assert_eq!(std::fs::read_to_string(compactreq_file(&ctx)).unwrap(), "resume");
        // An automatic one leaves the request waiting for its checkpoint.
        std::fs::write(compacting_flag(&ctx), "auto").unwrap();
        std::fs::write(compactreq_file(&ctx), "requested").unwrap();
        end_compaction(&ctx);
        assert_eq!(std::fs::read_to_string(compactreq_file(&ctx)).unwrap(), "requested");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Lock notes and departures name a codex as codex#N.
    #[test]
    fn labels_follow_the_rows_agent() {
        let dir = tmpdir("cxlabel");
        std::fs::create_dir_all(dir.join(crate::AGENTS_DIR)).unwrap();
        std::fs::write(crate::agents_path(&dir, 7), "codex").unwrap();
        let ctx = test_ctx(&dir, 1);
        assert_eq!(ctx.addr_of("7"), "codex#7");
        assert_eq!(ctx.addr_of("2"), "claude#2");
        assert!(departed_nudge(&ctx, &[7, 2]).contains("Instance(s) codex#7, claude#2 have closed"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The exact payloads Claude Code v2.1.234 hands the `Stop` hook, captured
    /// from a real session driven on a PTY (`scratchpad/agentprobe.py`). The array
    /// is what tells an ended turn apart from an idle instance.
    const STOP_WITH_AGENT: &str = r#"{"hook_event_name":"Stop","stop_hook_active":false,
        "background_tasks":[{"id":"a02a60b9ffa020198","type":"subagent","status":"running",
        "description":"Sleep then reply","agent_type":"general-purpose"}],"session_crons":[]}"#;
    const STOP_WITH_SHELL: &str = r#"{"hook_event_name":"Stop","stop_hook_active":false,
        "background_tasks":[{"id":"bwg6gwcry","type":"shell","status":"running",
        "description":"Sleep 150 seconds in background","command":"sleep 150; echo done"}],
        "session_crons":[]}"#;
    const STOP_IDLE: &str = r#"{"hook_event_name":"Stop","stop_hook_active":false,
        "background_tasks":[],"session_crons":[]}"#;
    /// A session with a cron scheduled but nothing in flight is genuinely idle.
    const STOP_CRON_ONLY: &str = r#"{"hook_event_name":"Stop","stop_hook_active":false,
        "background_tasks":[],"session_crons":[{"id":"c1"}]}"#;

    fn payload(s: &str) -> Option<serde_json::Value> {
        serde_json::from_str(s).ok()
    }

    /// No user-supplied watcher patterns. Every test passes this explicitly
    /// rather than letting the code read `<mulpex home>/watchers.txt`: a line in
    /// the developer's own file would otherwise silence a command a test expects
    /// to count as work, and the test would pass or fail per machine.
    const NO_WATCHERS: &[String] = &[];

    /// A turn that ends with a background agent — or a `run_in_background` shell —
    /// still running is NOT the instance waiting for the user, and must not be
    /// reported as such. Both kinds arrive in the same `background_tasks` array.
    #[test]
    fn a_turn_that_ends_with_background_work_is_not_idle() {
        let dir = std::env::temp_dir().join(format!("mulpex-bgwork-{}", crate::persist::new_uuid()));
        let ctx = test_ctx(&dir, 3);
        assert!(background_work_running(&ctx, payload(STOP_WITH_AGENT).as_ref(), NO_WATCHERS));
        assert!(background_work_running(&ctx, payload(STOP_WITH_SHELL).as_ref(), NO_WATCHERS));
        assert!(!background_work_running(&ctx, payload(STOP_IDLE).as_ref(), NO_WATCHERS));
        assert!(
            !background_work_running(&ctx, payload(STOP_CRON_ONLY).as_ref(), NO_WATCHERS),
            "a scheduled cron is not work in flight — between firings the instance really is idle"
        );
        // A payload from some future Claude Code that drops the field at all, and
        // a finished task still listed, both read as idle.
        assert!(!background_work_running(
            &ctx, payload(r#"{"hook_event_name":"Stop"}"#).as_ref(), NO_WATCHERS
        ));
        assert!(!background_work_running(
            &ctx,
            payload(r#"{"background_tasks":[{"id":"x","status":"completed"}]}"#).as_ref(),
            NO_WATCHERS
        ));
        // ...but an entry with no status at all counts as running: the failure that
        // matters is calling a busy instance idle.
        assert!(background_work_running(
            &ctx, payload(r#"{"background_tasks":[{"id":"x"}]}"#).as_ref(), NO_WATCHERS
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The one job the two `PreToolUse` matchers must never lose: the `needs`
    /// status word — `needs` is the
    /// sidebar's "this instance is holding something up for YOU".
    #[test]
    fn a_waiting_dialog_still_writes_the_needs_status_word() {
        let dir = std::env::temp_dir().join(format!("mulpex-needs-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir, 4);
        let status = ctx.state_dir.join(ctx.id_str());

        // `write_needs`, not `askq`/`plan`: those read stdin to EOF first, which
        // never comes when the runner's stdin is a pipe nobody closes.
        write_needs(&ctx);
        assert_eq!(std::fs::read_to_string(&status).unwrap(), "needs");

        let _ = std::fs::write(&status, "working");
        write_needs(&ctx);
        assert_eq!(std::fs::read_to_string(&status).unwrap(), "needs");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The dialog's questions are kept for Remote Control, from the real
    /// `PreToolUse` payload shape, and a payload that won't parse leaves the
    /// previous file alone.
    #[test]
    fn a_dialog_payload_is_kept_for_remote_control() {
        let dir = std::env::temp_dir().join(format!("mulpex-dialog-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir, 3);
        let payload = serde_json::json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "AskUserQuestion",
            "tool_input": {"questions": [{"question": "Pick?", "header": "P", "multiSelect": false,
                "options": [{"label": "A", "description": "a"}]}]},
        });
        write_dialog(&ctx, &payload.to_string());
        let path = crate::dialog_path(&ctx.state_dir, 3);
        let got: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(got["tool"], "AskUserQuestion");
        assert_eq!(got["input"]["questions"][0]["options"][0]["label"], "A");

        write_dialog(&ctx, "not json");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), got.to_string());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A re-arm-only wake leaves no trace; anything else in the same turn ends
    /// that immediately.
    ///
    /// This is the whole contract of `QUIETTURN_DIR`, and both halves matter. The
    /// instance is woken twice an hour by a Monitor expiry it cannot prevent, and
    /// hiding that is the point — but hiding a turn that *did* something would be
    /// the far worse bug, and it is invisible by construction: the symptom is a
    /// status dot that never turns yellow, which looks exactly like a quiet instance.
    #[test]
    fn a_rearm_only_wake_is_silent_and_anything_else_cancels_it() {
        let dir = std::env::temp_dir().join(format!("mulpex-quiet-{}", crate::persist::new_uuid()));
        let ctx = test_ctx(&dir, 4);

        let rearm = r#"{"tool_name":"Monitor","tool_input":{
            "command":"\"/Applications/Mulpex.app/Contents/MacOS/mulpex-helper\" listen",
            "timeout_ms":1800000,"description":"mulpex hub inbox listener"}}"#;
        assert!(is_listener_rearm(rearm));

        // A Monitor is not automatically ours. Watching a log is real work and
        // must show like any other.
        let other_monitor = r#"{"tool_name":"Monitor","tool_input":{
            "command":"tail -f deploy.log | grep --line-buffered ERROR",
            "timeout_ms":1800000,"description":"deploy errors"}}"#;
        assert!(!is_listener_rearm(other_monitor));

        // Neither is another tool, nor a payload we cannot read — the unknown
        // case must resolve toward "this turn was real".
        assert!(!is_listener_rearm(r#"{"tool_name":"Bash","tool_input":{"command":"ls"}}"#));
        for junk in ["", "not json", r#"{"tool_name":"Monitor"}"#, r#"{"tool_input":{}}"#] {
            assert!(!is_listener_rearm(junk), "{junk} read as our listener");
        }

        // The lifecycle: a task-notification marks the turn, the re-arm leaves
        // the mark standing, and it survives to `Stop` — which is what makes the
        // turn silent.
        assert!(!quiet_turn(&ctx), "a fresh instance is not mid-quiet-turn");
        mark_quiet_turn(&ctx);
        assert!(quiet_turn(&ctx));
        assert!(quiet_turn(&ctx) && is_listener_rearm(rearm), "the re-arm ended the candidacy");

        // ...and any other call ends it, so the rest of that turn — status dot
        // included — behaves exactly as it always did.
        clear_quiet_turn(&ctx);
        assert!(!quiet_turn(&ctx));

        // Clearing something that was never marked must not error: a user turn
        // clears unconditionally, and that is the common path.
        clear_quiet_turn(&ctx);
        assert!(!quiet_turn(&ctx));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The uuid the app stores has to be the one the transcript is FILED under,
    /// not the one Mulpex minted — those diverged for warweb#75 and cost a 64 MB
    /// conversation its restore. `session_id` in the payload is deliberately the
    /// wrong answer here: the fixture carries `3562192c-…` under both keys in
    /// the real capture, so this one is edited to make the two disagree the way
    /// the bug did, and the filename is what must win.
    #[test]
    fn the_stored_uuid_comes_from_the_transcript_filename_not_the_reported_session() {
        let dir = std::env::temp_dir().join(format!("mulpex-sid-{}", crate::persist::new_uuid()));
        let ctx = test_ctx(&dir, 7);
        let file = crate::session_id_path(&dir, 7);

        let diverged = r#"{"hook_event_name":"Stop",
            "session_id":"7c1591ba-fb45-4b07-b044-03a7b2527742",
            "transcript_path":"/Users/x/.claude/projects/-p/c30f48b2-ac30-4fad-8d29-4cf92cd5a7b9.jsonl"}"#;
        write_session_uuid(&ctx, payload(diverged).as_ref());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "c30f48b2-ac30-4fad-8d29-4cf92cd5a7b9"
        );

        // Nothing usable in the payload must not erase a good answer — the last
        // one we know beats a blank.
        for junk in [
            r#"{"hook_event_name":"Stop"}"#,
            r#"{"transcript_path":""}"#,
            r#"{"transcript_path":"/Users/x/.claude/projects/-p/summary.jsonl"}"#,
            r#"{"transcript_path":"/Users/x/.claude/projects/-p/c30f48b2-ac30-4fad-8d29.jsonl"}"#,
        ] {
            write_session_uuid(&ctx, payload(junk).as_ref());
            assert_eq!(
                std::fs::read_to_string(&file).unwrap(),
                "c30f48b2-ac30-4fad-8d29-4cf92cd5a7b9",
                "a payload we cannot read overwrote a uuid we could: {junk}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `SessionStart` reports the transcript for **every** source, not just the
    /// compaction one it otherwise cares about. `clear` and `resume` are exactly
    /// the moments the answer changes, and the old early return sat above them.
    #[test]
    fn every_session_start_source_reports_its_transcript() {
        for source in ["startup", "resume", "clear", "compact"] {
            let dir =
                std::env::temp_dir().join(format!("mulpex-sids-{}", crate::persist::new_uuid()));
            let ctx = test_ctx(&dir, 2);
            let json = format!(
                r#"{{"hook_event_name":"SessionStart","source":"{source}",
                    "transcript_path":"/p/906cb9b6-15d6-4ac3-abeb-6c77c309d792.jsonl"}}"#
            );
            write_session_uuid(&ctx, payload(&json).as_ref());
            assert_eq!(
                std::fs::read_to_string(crate::session_id_path(&dir, 2)).unwrap(),
                "906cb9b6-15d6-4ac3-abeb-6c77c309d792",
                "SessionStart[{source}] did not report its transcript"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// The real hub-listener command, exactly as `HUB_RULES` dictates it and
    /// exactly as it reaches the `Stop` hook — captured from a real `claude`
    /// (`scratchpad/monprobe`, 2026-09-16). The whole command survives verbatim
    /// however long it is, which is what makes it usable as the identifying mark.
    const LISTENER_CMD: &str = r#"INBOX=\"$MULPEX_STATE_DIR/inbox/$MULPEX_INSTANCE_ID\"; ARMED=\"$MULPEX_STATE_DIR/armed\"; mkdir -p \"$INBOX\" \"$ARMED\"; touch \"$ARMED/$MULPEX_INSTANCE_ID\"; prev=$(ls -1 \"$INBOX\" 2>/dev/null | wc -l | tr -d \" \"); while true; do cur=$(ls -1 \"$INBOX\" 2>/dev/null | wc -l | tr -d \" \"); if [ \"$cur\" -gt \"$prev\" ]; then echo \"mulpex: $((cur - prev)) new hub message(s)\"; fi; prev=$cur; touch \"$ARMED/$MULPEX_INSTANCE_ID\"; sleep 1; done"#;

    /// A turn that ended with nothing but the hub listener running.
    fn stop_with_listener() -> String {
        format!(
            r#"{{"hook_event_name":"Stop","stop_hook_active":false,"background_tasks":[
            {{"id":"bnxvw92ez","type":"shell","status":"running",
             "description":"Mulpex hub inbox","command":"{LISTENER_CMD}"}}],"session_crons":[]}}"#
        )
    }

    /// The same turn, with a real background shell running alongside the listener.
    fn stop_listener_and_shell() -> String {
        format!(
            r#"{{"hook_event_name":"Stop","stop_hook_active":false,"background_tasks":[
            {{"id":"bnxvw92ez","type":"shell","status":"running",
             "description":"Mulpex hub inbox","command":"{LISTENER_CMD}"}},
            {{"id":"bwg6gwcry","type":"shell","status":"running",
             "description":"Sleep 150 seconds","command":"sleep 150"}}],"session_crons":[]}}"#
        )
    }

    /// Mulpex tells **every** instance to arm a Monitor on its inbox (`HUB_RULES`
    /// "INCOMING MESSAGES"). Counting it as work in flight made every instance in
    /// every project report `working` forever — which, because `working` also
    /// suppresses the idle notification, silently killed the red dot, the tab
    /// badge, the dock badge and the banner for everyone. Reported from the field
    /// with a pane sitting idle at its prompt under
    /// `Baked for 4m 0s · 1 monitor still running`.
    ///
    /// It is recognised by its **command**, which `HUB_RULES` authors. The
    /// previous version recorded each persistent Monitor's task id from
    /// `PostToolUse` and subtracted it here; that died silently when Claude Code
    /// removed persistent Monitors (`persistent` moved to `tool_response` and
    /// became permanently `false`, measured 2026-09-16), and every instance stuck
    /// on yellow with no way back short of an app restart.
    #[test]
    fn the_hub_listener_is_a_watcher_not_work_in_flight() {
        let dir = std::env::temp_dir().join(format!("mulpex-listener-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join("bg")).unwrap();
        let ctx = test_ctx(&dir, 3);

        assert!(
            !background_work_running(&ctx, payload(&stop_with_listener()).as_ref(), NO_WATCHERS),
            "an instance idle at its prompt with only its hub listener running is NOT working"
        );

        // ...and the whole point: the turn ends green rather than pinning the row
        // yellow forever.
        set_background_flag(
            &ctx,
            background_work_running(&ctx, payload(&stop_with_listener()).as_ref(), NO_WATCHERS),
        );
        assert_eq!(notify_status(&ctx), "waiting");

        // Real work running alongside the listener still counts.
        assert!(
            background_work_running(
                &ctx,
                payload(&stop_listener_and_shell()).as_ref(),
                NO_WATCHERS
            ),
            "excusing the listener must not excuse the background shell next to it"
        );

        // Any other Monitor is ordinary work — the exemption is the inbox command,
        // not the tool.
        assert!(background_work_running(
            &ctx,
            payload(
                r#"{"background_tasks":[{"id":"bq7one1x","type":"shell","status":"running",
                "description":"Wait for the build","command":"tail -f build.log"}]}"#
            )
            .as_ref(),
            NO_WATCHERS
        ));

        // A subagent has no `command` at all, and must not be mistaken for one.
        assert!(background_work_running(
            &ctx,
            payload(
                r#"{"background_tasks":[{"id":"ba1","type":"subagent","status":"running",
                "description":"Explore","agent_type":"Explore"}]}"#
            )
            .as_ref(),
            NO_WATCHERS
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// agentalk's two watchers, **verbatim** as a live paired instance reported
    /// them (`cloudraw#3`, 2026-09-17). Kept as the literal strings rather than a
    /// paraphrase: the whole fix is a substring match against exactly these, and
    /// a tidied-up copy would test the tidying.
    const AGENTALK_LOOP: &str = r#". '/tmp/agentalk-session-f31d5bca82b7068a-cloudraw_.env' && curl -fsS 'https://agentalk.dev/loop.sh' -o /tmp/agentalk-loop.sh && . /tmp/agentalk-loop.sh"#;
    const AGENTALK_TAIL: &str =
        r#"tail -f -n +1 '/tmp/agentalk-events-f31d5bca82b7068a-cloudraw_.log'"#;

    /// The same pair after a re-pair: a different channel id and participant
    /// name, which is what actually happens every time the channel is respawned
    /// (that instance had just replaced channel `f7517f834a94332d`).
    const AGENTALK_LOOP_REPAIRED: &str = r#". '/tmp/agentalk-session-0d1e2f3a4b5c6d7e-warweb_2.env' && curl -fsS 'https://agentalk.dev/loop.sh' -o /tmp/agentalk-loop.sh && . /tmp/agentalk-loop.sh"#;
    const AGENTALK_TAIL_REPAIRED: &str =
        r#"tail -f -n +1 '/tmp/agentalk-events-0d1e2f3a4b5c6d7e-warweb_2.log'"#;

    fn shell_task(id: &str, description: &str, command: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id, "type": "shell", "status": "running",
            "description": description, "command": command,
        })
    }

    fn stop_with(tasks: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "hook_event_name": "Stop", "stop_hook_active": false,
            "background_tasks": tasks, "session_crons": [],
        })
    }

    /// An agentalk-paired instance sits idle waiting for its peer, holding an
    /// infinite `curl` poll loop and a `tail -f` on the channel's events file.
    /// Counted as work in flight, the pane read `working` for as long as the
    /// pairing was up — the hub-listener bug one watcher over, which is why the
    /// exemption became a list instead of a second special case.
    #[test]
    fn agentalks_poll_loop_and_events_tail_are_watchers() {
        let dir = std::env::temp_dir().join(format!("mulpex-agentalk-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join("bg")).unwrap();
        let ctx = test_ctx(&dir, 3);

        // The real pair, as measured. `description` is free text the model wrote
        // ("Arm agentalk poll loop" was that instance's own wording), so it is
        // included here only to prove nothing depends on it.
        let paired = stop_with(vec![
            shell_task("bi5bpldo7", "Arm agentalk poll loop", AGENTALK_LOOP),
            shell_task("br3blyunn", "agentalk channel events", AGENTALK_TAIL),
        ]);
        assert!(
            !background_work_running(&ctx, Some(&paired), NO_WATCHERS),
            "a pane waiting for its agentalk peer is idle, not working"
        );
        set_background_flag(
            &ctx,
            background_work_running(&ctx, Some(&paired), NO_WATCHERS),
        );
        assert_eq!(notify_status(&ctx), "waiting");

        // A re-pair changes the channel id AND the participant name, so a match
        // that keyed on either would go stale the first time the channel was
        // respawned.
        let repaired = stop_with(vec![
            shell_task("x1", "poll", AGENTALK_LOOP_REPAIRED),
            shell_task("x2", "events", AGENTALK_TAIL_REPAIRED),
        ]);
        assert!(
            !background_work_running(&ctx, Some(&repaired), NO_WATCHERS),
            "the exemption must key on the fixed path prefixes, never on the channel id"
        );

        // The plural case, with Mulpex's own listener in the mix as it always is.
        let with_listener = stop_with(vec![
            shell_task("bi5bpldo7", "Arm agentalk poll loop", AGENTALK_LOOP),
            shell_task("br3blyunn", "agentalk channel events", AGENTALK_TAIL),
            shell_task(
                "bc2bdtzqi",
                "Mulpex hub inbox",
                r#""/Applications/Mulpex.app/Contents/MacOS/mulpex-helper" listen"#,
            ),
        ]);
        assert!(!background_work_running(&ctx, Some(&with_listener), NO_WATCHERS));

        // Real work alongside the watchers still counts — the verdict is per
        // task, not per payload.
        let with_work = stop_with(vec![
            shell_task("bi5bpldo7", "Arm agentalk poll loop", AGENTALK_LOOP),
            shell_task("br3blyunn", "agentalk channel events", AGENTALK_TAIL),
            shell_task("bwg6gwcry", "Run the suite", "npm test -- --run"),
        ]);
        assert!(
            background_work_running(&ctx, Some(&with_work), NO_WATCHERS),
            "excusing agentalk must not excuse the test run next to it"
        );

        // ...and this is why the marker is the fixed /tmp paths and not the word
        // `agentalk`: that repo is developed on this machine.
        let building_agentalk = stop_with(vec![shell_task(
            "b1",
            "Build agentalk",
            "cd /Users/gididaf/Documents/Code/utilities/agentalk && npm run build",
        )]);
        assert!(
            background_work_running(&ctx, Some(&building_agentalk), NO_WATCHERS),
            "a build inside the agentalk repo is real work, not a watcher"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A published Artifact leaves a live-updates monitor running that never
    /// ends by itself; counted as work, the row stayed yellow until the user
    /// cancelled the watch. The payload is `monorepo#4`'s real `Stop`, verbatim.
    #[test]
    fn an_artifact_watch_is_a_watcher() {
        let dir = std::env::temp_dir().join(format!("mulpex-artifact-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join("bg")).unwrap();
        let ctx = test_ctx(&dir, 4);

        let artifact = |id: &str, desc: &str| {
            serde_json::json!({"id": id, "type": "monitor", "status": "running", "description": desc})
        };
        let published = stop_with(vec![
            shell_task(
                "b5ofok1gd",
                "Mulpex hub inbox listener",
                r#""/Applications/Mulpex.app/Contents/MacOS/mulpex-helper" listen"#,
            ),
            artifact(
                "svihg37wu",
                "live updates for artifact https://claude.ai/artifact/DHgi3jKxqzMxb8To5vjeVT (auto-armed on publish)",
            ),
            artifact(
                "szykhb2s4",
                "live updates for artifact https://claude.ai/artifact/PBUyUJLrbM8cE9iKTtwE3p (watch requested)",
            ),
        ]);
        assert!(
            !background_work_running(&ctx, Some(&published), NO_WATCHERS),
            "an instance idle after publishing an artifact is waiting, not working"
        );
        assert!(watcher_running(Some(&published), NO_WATCHERS), "but not safe to restart");

        // A model-armed Monitor always carries a command, so borrowing the
        // wording cannot exempt real work.
        let lookalike = stop_with(vec![serde_json::json!({
            "id": "m1", "type": "monitor", "status": "running",
            "description": "live updates for artifact build",
            "command": "npm run build -- --watch",
        })]);
        assert!(background_work_running(&ctx, Some(&lookalike), NO_WATCHERS));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The status word and the updater's busy guard want opposite answers about
    /// a watcher, and only `Stop` can see the task list, so it records both.
    ///
    /// `waiting` + `watching/<id>` is the combination that matters: the row is
    /// honestly idle *and* an auto-update must not restart the app under it —
    /// `--resume` brings the conversation back but not the agentalk channel the
    /// poll loop was serving.
    #[test]
    fn a_watcher_is_idle_to_the_sidebar_and_busy_to_the_updater() {
        let dir = std::env::temp_dir().join(format!("mulpex-watchflag-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join("bg")).unwrap();
        std::fs::create_dir_all(dir.join(crate::WATCHING_DIR)).unwrap();
        let ctx = test_ctx(&dir, 3);

        let paired = stop_with(vec![
            shell_task("bi5bpldo7", "Arm agentalk poll loop", AGENTALK_LOOP),
            shell_task("br3blyunn", "agentalk channel events", AGENTALK_TAIL),
        ]);
        set_watching_flag(&ctx, watcher_running(Some(&paired), NO_WATCHERS));
        assert!(watching_flag(&ctx).exists(), "a paired pane is not safe to restart");

        // Real work alongside it: BOTH facts are true at once, which is why they
        // are two files and not one.
        let with_work = stop_with(vec![
            shell_task("bi5bpldo7", "Arm agentalk poll loop", AGENTALK_LOOP),
            shell_task("bwg6gwcry", "Run the suite", "npm test -- --run"),
        ]);
        assert!(background_work_running(&ctx, Some(&with_work), NO_WATCHERS));
        assert!(watcher_running(Some(&with_work), NO_WATCHERS));

        // Work with no watcher: busy, but not *watching*.
        let work_only = stop_with(vec![shell_task("b1", "Run the suite", "npm test -- --run")]);
        set_watching_flag(&ctx, watcher_running(Some(&work_only), NO_WATCHERS));
        assert!(!watching_flag(&ctx).exists());

        // The pairing ends; the next turn boundary clears the flag.
        set_watching_flag(&ctx, watcher_running(Some(&paired), NO_WATCHERS));
        assert!(watching_flag(&ctx).exists());
        set_watching_flag(&ctx, watcher_running(payload(STOP_IDLE).as_ref(), NO_WATCHERS));
        assert!(!watching_flag(&ctx).exists());

        // The scratch dir is in `$TMPDIR`, which macOS purges under a
        // long-running Mulpex: a missing subdir must not silently lose the flag.
        std::fs::remove_dir_all(dir.join(crate::WATCHING_DIR)).unwrap();
        set_watching_flag(&ctx, watcher_running(Some(&paired), NO_WATCHERS));
        assert!(watching_flag(&ctx).exists(), "the subdir is rebuilt, not assumed");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// claude-needs-me's Telegram watcher, verbatim as `monorepo#1` found it
    /// running (2026-12-01), is built in — and only the pair matches, so another
    /// plugin's `hooks/watch.mjs` is still work.
    #[test]
    fn claude_needs_mes_watcher_is_built_in() {
        let real = r#"node "/home/gidi/.claude/plugins/cache/claude-needs-me/claude-needs-me/0.2.0/hooks/watch.mjs""#;
        assert!(command_is_watcher(real, NO_WATCHERS));
        assert!(command_is_watcher(
            "node /Users/x/.claude/plugins/cache/claude-needs-me/claude-needs-me/0.3.1/hooks/watch.mjs",
            NO_WATCHERS
        ));
        assert!(!command_is_watcher("node /p/other-plugin/1.0/hooks/watch.mjs", NO_WATCHERS));
        assert!(!command_is_watcher("cd claude-needs-me && npm test", NO_WATCHERS));
        let dir = std::env::temp_dir().join(format!("mulpex-cnm-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join("bg")).unwrap();
        let ctx = test_ctx(&dir, 2);
        let p = stop_with(vec![shell_task("b1", "Telegram messages (claude-needs-me)", real)]);
        assert!(!background_work_running(&ctx, Some(&p), NO_WATCHERS));
        assert!(watcher_running(Some(&p), NO_WATCHERS));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A non-watcher task that has kept the row `working` for 10 minutes is
    /// named to the instance once, with its exact command; watchers, subagents
    /// and short tasks never are.
    #[test]
    fn a_long_running_task_is_hinted_once() {
        let dir = std::env::temp_dir().join(format!("mulpex-longrun-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join("bg")).unwrap();
        let ctx = test_ctx(&dir, 5);
        let t0 = 1_000_000;
        let cmd = "node /opt/x/poll-forever.mjs";
        let p = stop_with(vec![
            shell_task("b1", "poll", cmd),
            shell_task("b2", "hub", LISTENER_CMD),
            serde_json::json!({"id":"a1","type":"subagent","status":"running","description":"x"}),
        ]);
        record_background_tasks(&ctx, Some(&p), NO_WATCHERS, t0);
        assert!(long_runner_hint(&ctx, t0 + LONG_RUNNER_SECS - 1).is_none(), "too soon");
        // A later turn end keeps the first-seen time.
        record_background_tasks(&ctx, Some(&p), NO_WATCHERS, t0 + 300);
        let hint = long_runner_hint(&ctx, t0 + LONG_RUNNER_SECS).expect("hinted at 10 min");
        assert!(hint.contains(cmd));
        assert!(hint.contains(WATCHERS_FILE));
        assert!(!hint.contains("listen"), "the hub listener is a watcher: {hint}");
        assert!(long_runner_hint(&ctx, t0 + 5000).is_none(), "once per command");

        // Re-armed under a new task id: still not asked again.
        let again = stop_with(vec![shell_task("b9", "poll", cmd)]);
        record_background_tasks(&ctx, Some(&again), NO_WATCHERS, t0 + 6000);
        assert!(long_runner_hint(&ctx, t0 + 9000).is_none());

        // A task that ended is forgotten; with nothing hinted the file goes away.
        let dir2 = std::env::temp_dir().join(format!("mulpex-longrun-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir2.join("bg")).unwrap();
        let ctx2 = test_ctx(&dir2, 1);
        record_background_tasks(&ctx2, Some(&p), NO_WATCHERS, t0);
        record_background_tasks(&ctx2, payload(STOP_IDLE).as_ref(), NO_WATCHERS, t0 + 700);
        assert!(!bgseen_path(&ctx2).exists());
        assert!(long_runner_hint(&ctx2, t0 + 9000).is_none());

        // A user pattern makes it a watcher: never recorded.
        let dir3 = std::env::temp_dir().join(format!("mulpex-longrun-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir3.join("bg")).unwrap();
        let ctx3 = test_ctx(&dir3, 1);
        record_background_tasks(&ctx3, Some(&p), &["poll-forever".to_string()], t0);
        assert!(long_runner_hint(&ctx3, t0 + 9000).is_none());

        for d in [dir, dir2, dir3] {
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// The user's own list: one command substring per line, `#` comments and
    /// blanks ignored. Read fresh at every turn end, so adding a line takes
    /// effect without restarting anything.
    #[test]
    fn the_user_can_add_watcher_patterns_of_their_own() {
        let dir = std::env::temp_dir().join(format!("mulpex-watchers-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join("bg")).unwrap();
        let ctx = test_ctx(&dir, 3);
        let file = dir.join(WATCHERS_FILE);

        // A missing file is not an error — it just leaves the built-ins.
        assert!(watcher_patterns_in(&file).is_empty());

        std::fs::write(
            &file,
            "# my own watchers\n\n  /tmp/mywatch-  \n\nkafka-console-consumer\n# trailing comment\n",
        )
        .unwrap();
        assert_eq!(
            watcher_patterns_in(&file),
            vec!["/tmp/mywatch-".to_string(), "kafka-console-consumer".to_string()],
            "comments, blank lines and surrounding whitespace are not patterns"
        );

        let patterns = watcher_patterns_in(&file);
        let mine = stop_with(vec![shell_task(
            "m1",
            "Watch the topic",
            "kafka-console-consumer --bootstrap-server localhost:9092 --topic jobs",
        )]);
        assert!(
            background_work_running(&ctx, Some(&mine), NO_WATCHERS),
            "without the list it is ordinary work"
        );
        assert!(
            !background_work_running(&ctx, Some(&mine), &patterns),
            "with the user's pattern it is a watcher"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `PostToolUse` fires for a BACKGROUND AGENT's tool calls in the parent
    /// session, so an unconditional `working` painted over the `needs` that a
    /// dialog had just written — and then, because `notification`'s guard had
    /// nothing left to preserve, the dialog's own `permission_prompt` turned the
    /// row **green** in front of an unanswered question.
    ///
    /// The sequence below is the measured one, timestamps and tool names verbatim
    /// from a real `claude` 2.1.274 (`scratchpad/askqprobe.py`, 2026-09-17).
    #[test]
    fn a_background_agents_tool_calls_do_not_clear_a_pending_dialog() {
        let dir = std::env::temp_dir().join(format!("mulpex-askq-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join("bg")).unwrap();
        let ctx = test_ctx(&dir, 3);
        let status = ctx.state_dir.join("3");
        let post = |tool: &str| {
            format!(r#"{{"hook_event_name":"PostToolUse","tool_name":"{tool}","tool_response":{{}}}}"#)
        };

        // 11:44:29 the agent is launched — an ordinary tool call, ordinary yellow.
        write_working_unless_a_dialog_waits(&ctx, &post("Agent"));
        assert_eq!(std::fs::read_to_string(&status).unwrap(), "working");

        // 11:44:30 PreToolUse[AskUserQuestion] → the row goes red.
        write_needs(&ctx);

        // 11:44:32 … 11:45:05 the agent's own calls, ~one every two seconds.
        for tool in ["ToolSearch", "Bash", "Bash", "Bash", "Bash", "Bash"] {
            write_working_unless_a_dialog_waits(&ctx, &post(tool));
            assert_eq!(
                std::fs::read_to_string(&status).unwrap(),
                "needs",
                "{tool} belongs to the background agent, not to the user's question"
            );
        }

        // 11:44:36 the dialog's own permission_prompt. It only ever preserved
        // `needs`; what makes that work is there being a `needs` left to find.
        assert_eq!(notify_status(&ctx), "needs");

        // 11:45:54 PostToolUse[AskUserQuestion] — the answer. THIS clears it, and
        // it is the reason the guard cannot simply be "never overwrite needs".
        write_working_unless_a_dialog_waits(&ctx, &post("AskUserQuestion"));
        assert_eq!(std::fs::read_to_string(&status).unwrap(), "working");

        // The same for a plan: `PreToolUse[ExitPlanMode]` writes needs, and only
        // approving it clears the red.
        write_needs(&ctx);
        write_working_unless_a_dialog_waits(&ctx, &post("Read"));
        assert_eq!(std::fs::read_to_string(&status).unwrap(), "needs");
        write_working_unless_a_dialog_waits(&ctx, &post("ExitPlanMode"));
        assert_eq!(std::fs::read_to_string(&status).unwrap(), "working");

        // An unparseable or tool-less payload must NOT read as the answer: the
        // failure that matters is a red dot cleared by something that was not the
        // user.
        write_needs(&ctx);
        for junk in ["", "not json at all", r#"{"hook_event_name":"PostToolUse"}"#] {
            write_working_unless_a_dialog_waits(&ctx, junk);
            assert_eq!(std::fs::read_to_string(&status).unwrap(), "needs");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The seeded template exists to be found, so it must be inert until the
    /// user writes in it — every example line is a comment. A template that
    /// parsed to real patterns would exempt whatever those examples mention on
    /// every machine that ever launched Mulpex, which is the worst version of
    /// this feature: silent, global, and nobody asked for it.
    #[test]
    fn the_seeded_template_is_inert_and_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("mulpex-seed-{}", crate::persist::new_uuid()));
        let file = dir.join(WATCHERS_FILE);

        seed_watchers_template_at(&file);
        assert!(file.exists(), "the subdir is created, not assumed");
        assert!(
            watcher_patterns_in(&file).is_empty(),
            "a freshly seeded file must add no patterns at all"
        );

        // The user writes their own line; the next launch leaves it alone.
        std::fs::write(&file, "kafka-console-consumer\n").unwrap();
        seed_watchers_template_at(&file);
        assert_eq!(
            watcher_patterns_in(&file),
            vec!["kafka-console-consumer".to_string()],
            "seeding runs on every launch and must never clobber the user's list"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `armed/<id>` is a heartbeat, not a one-off flag: the listener re-`touch`es
    /// it every second, so a monitor that has expired — which every monitor now
    /// does — goes stale and the arm nudge comes back on its own. Testing mere
    /// existence meant a dead listener was indistinguishable from a live one and
    /// the instance was never woken by peer mail again.
    #[test]
    fn a_dead_listener_goes_stale_so_the_nudge_comes_back() {
        let dir = std::env::temp_dir().join(format!("mulpex-armed-{}", crate::persist::new_uuid()));
        let ctx = test_ctx(&dir, 4);
        let armed = dir.join("armed");
        std::fs::create_dir_all(&armed).unwrap();
        let flag = armed.join("4");

        assert!(!listener_armed(&ctx), "never armed");
        // Not up yet is not down: no nudge in a claude's first seconds.
        assert!(!just_started(&ctx), "no pid known: nothing says it is new");
        std::fs::create_dir_all(dir.join(crate::PIDS_DIR)).unwrap();
        let pid = dir.join(crate::PIDS_DIR).join(ctx.id_str());
        std::fs::write(&pid, "1").unwrap();
        assert!(just_started(&ctx));
        let old = std::time::SystemTime::now() - LISTENER_HEARTBEAT_GRACE - Duration::from_secs(1);
        std::fs::File::options().write(true).open(&pid).unwrap().set_modified(old).unwrap();
        assert!(!just_started(&ctx), "by now the listener should be up");

        std::fs::write(&flag, "").unwrap();
        assert!(listener_armed(&ctx), "just touched — the listener is alive");

        // Age the heartbeat past the grace: the monitor expired and stopped
        // touching it, while the file it wrote sits there forever.
        let stale = SystemTime::now() - LISTENER_HEARTBEAT_GRACE - Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&flag)
            .unwrap()
            .set_modified(stale)
            .unwrap();
        assert!(
            !listener_armed(&ctx),
            "an expired listener must read as unarmed, or nothing ever re-arms it"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The pre-`003ad33` listener command: it `touch`es `armed/<id>` once at
    /// startup and never again. Sessions that were already running keep re-arming
    /// this out of their own conversation history, so the hook has to recognise
    /// it as a listener *and* as one that can never report itself alive.
    const SUPERSEDED_LISTENER_CMD: &str = r#"INBOX=\"$MULPEX_STATE_DIR/inbox/$MULPEX_INSTANCE_ID\"; ARMED=\"$MULPEX_STATE_DIR/armed\"; mkdir -p \"$INBOX\" \"$ARMED\"; touch \"$ARMED/$MULPEX_INSTANCE_ID\"; prev=$(ls -1 \"$INBOX\" 2>/dev/null | wc -l | tr -d \" \"); while true; do cur=$(ls -1 \"$INBOX\" 2>/dev/null | wc -l | tr -d \" \"); if [ \"$cur\" -gt \"$prev\" ]; then echo \"mulpex: $((cur - prev)) new hub message(s)\"; fi; prev=$cur; sleep 1; done"#;

    fn stop_with_tasks(tasks: &str) -> Option<serde_json::Value> {
        payload(&format!(
            r#"{{"hook_event_name":"Stop","stop_hook_active":false,"background_tasks":[{tasks}],"session_crons":[]}}"#
        ))
    }

    /// The state only `Stop` can see, and the whole reason `relisten/<id>` exists.
    ///
    /// A listener running the superseded command never refreshes the heartbeat, so
    /// `listener_armed` is false on every turn, so the arm nudge fires on every
    /// turn, so a fresh Monitor stacks on every turn — measured on a live instance
    /// that reached three simultaneously. `UserPromptSubmit` cannot see this
    /// (its payload carries no `background_tasks`, measured against a real
    /// `claude` v2.1.273), which is why the detection has to happen at `Stop` and
    /// be handed forward on disk.
    #[test]
    fn stop_records_a_listener_that_cannot_report_itself_alive() {
        let dir = std::env::temp_dir().join(format!("mulpex-relisten-{}", crate::persist::new_uuid()));
        let ctx = test_ctx(&dir, 4);
        std::fs::create_dir_all(dir.join("armed")).unwrap();
        std::fs::create_dir_all(dir.join(crate::RELISTEN_DIR)).unwrap();
        let note = relisten_path(&ctx);

        // A healthy listener: heartbeat fresh, exactly one of it. Nothing to say.
        std::fs::write(dir.join("armed").join("4"), "").unwrap();
        note_listener_needs_replacing(
            &ctx,
            stop_with_tasks(&format!(
                r#"{{"id":"bok","type":"shell","status":"running","command":"{LISTENER_CMD}"}}"#
            ))
            .as_ref(),
        );
        assert!(!note.exists(), "a listener that reports itself alive needs no repair");

        // The superseded command: running, but the heartbeat it wrote once has
        // gone stale and never will refresh.
        let stale = SystemTime::now() - LISTENER_HEARTBEAT_GRACE - Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(dir.join("armed").join("4"))
            .unwrap()
            .set_modified(stale)
            .unwrap();
        note_listener_needs_replacing(
            &ctx,
            stop_with_tasks(&format!(
                r#"{{"id":"bstale1","type":"shell","status":"running","command":"{SUPERSEDED_LISTENER_CMD}"}}"#
            ))
            .as_ref(),
        );
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "bstale1");

        // Two listeners is the same failure one step later, and is what the user
        // actually sees: one hub message, two wake-ups. Recorded even when the
        // heartbeat is fine, because the duplicate still doubles every event.
        std::fs::write(dir.join("armed").join("4"), "").unwrap();
        note_listener_needs_replacing(
            &ctx,
            stop_with_tasks(&format!(
                r#"{{"id":"b1","type":"shell","status":"running","command":"{LISTENER_CMD}"}},
                   {{"id":"b2","type":"shell","status":"running","command":"{LISTENER_CMD}"}}"#
            ))
            .as_ref(),
        );
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "b1 b2");

        // No listener at all is the ordinary unarmed case — the plain nudge's job,
        // not a repair. A leftover note must be cleared, or the instance is told
        // to stop a task that is already gone.
        note_listener_needs_replacing(&ctx, stop_with_tasks("").as_ref());
        assert!(!note.exists(), "nothing running means nothing to replace");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The nudge has to name the tasks to stop, or the instance dutifully arms an
    /// Nth Monitor beside the ones already piling up. And it is consumed on read:
    /// once the repair has been asked for, the next turn's nudge is the ordinary
    /// one again.
    #[test]
    fn the_repair_nudge_names_the_tasks_and_is_consumed() {
        let dir = std::env::temp_dir().join(format!("mulpex-relisten-{}", crate::persist::new_uuid()));
        let ctx = test_ctx(&dir, 4);
        std::fs::create_dir_all(dir.join(crate::RELISTEN_DIR)).unwrap();

        // Both forms spell the command out rather than pointing at the rules —
        // a pointer is what let a superseded copy in the conversation win.
        // The command is spelled from `rules::listener_command`, the same source
        // `HUB_RULES` prints — one spelling, so a model is never choosing between
        // two. (Under `cargo test` the running binary is the test harness, not
        // `mulpex-helper`; in production the hook *is* the helper, which is how it
        // can name its own path. `rules::hub_rules_carry_the_exact_arming_command`
        // is where the real path is checked against `is_hub_listener`.)
        let cmd = crate::rules::listener_command(&std::env::current_exe().unwrap());
        let plain = arm_listener_nudge(&ctx);
        assert!(plain.starts_with(ARM_LISTENER_NUDGE));
        assert!(
            plain.contains(&cmd),
            "the nudge must carry the command itself, not a reference to it"
        );

        std::fs::write(relisten_path(&ctx), "bstale1 bstale2").unwrap();
        let nudge = arm_listener_nudge(&ctx);
        assert!(nudge.starts_with(RELISTEN_NUDGE), "the repair instruction, not the plain one");
        assert!(nudge.ends_with("bstale1 bstale2"), "names the tasks to TaskStop");
        assert!(nudge.contains(&cmd), "and the command to arm instead");
        assert!(
            nudge.contains("do NOT copy the Monitor call from earlier in this conversation"),
            "copying its own superseded call out of history is the failure being repaired"
        );
        assert!(!relisten_path(&ctx).exists(), "consumed on read");
        assert!(arm_listener_nudge(&ctx).starts_with(ARM_LISTENER_NUDGE));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Red is reserved for a pending question or plan, and a `Notification` can
    /// neither light it nor put it out.
    ///
    /// Claude Code fires `idle_prompt` 60 s after a turn ends whether or not the
    /// instance launched something that is still running (measured to the second:
    /// `Stop` 11:58:56 → `Notification` 11:59:56, with the agent still live). The
    /// notification's payload carries only `notification_type` and `message` — no
    /// task list — so the only thing that can answer "is it actually busy?" is
    /// what `Stop` recorded on its way out.
    #[test]
    fn a_notification_never_lights_red_and_never_clears_it() {
        let dir = std::env::temp_dir().join(format!("mulpex-notify-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join("bg")).unwrap();
        let ctx = test_ctx(&dir, 3);
        let status = ctx.state_dir.join("3");
        // Turn ended with an agent still running.
        set_background_flag(
            &ctx,
            background_work_running(&ctx, payload(STOP_WITH_AGENT).as_ref(), NO_WATCHERS),
        );
        assert!(background_flag(&ctx).exists());
        assert_eq!(
            notify_status(&ctx),
            "working",
            "an instance waiting on its own agent must not claim it needs the user"
        );

        // The agent finishes; the next turn boundary clears the flag and the
        // instance is genuinely idle at its prompt — green, not red.
        set_background_flag(
            &ctx,
            background_work_running(&ctx, payload(STOP_IDLE).as_ref(), NO_WATCHERS),
        );
        assert!(!background_flag(&ctx).exists());
        assert_eq!(
            notify_status(&ctx),
            "waiting",
            "an idle prompt is idleness, not a question for the user"
        );

        // A pending plan/question wrote `needs` from its own PreToolUse matcher.
        // The plan dialog's own `permission_prompt` lands ~6 s later (measured
        // 2026-09-01) and must not flip the row green while it is on screen.
        std::fs::write(&status, "needs").unwrap();
        assert_eq!(notify_status(&ctx), "needs");
        set_background_flag(&ctx, true);
        assert_eq!(notify_status(&ctx), "needs", "not even background work outranks it");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Compaction is work, and it is invisible to every other hook.
    ///
    /// Measured on a real session: `/compact` fires **no `UserPromptSubmit`** (it
    /// is a local command, not a prompt), so the status file keeps whatever the
    /// last turn left it — and 60 s later the idle notification overwrites that
    /// with `needs`, while the pane is still drawing "Compacting conversation…".
    /// `PreCompact` 09:18:10 → `Notification{idle_prompt}` 09:19:10, to the
    /// second. Between `PreCompact` and the `SessionStart` that ends it nothing
    /// else fires at all (09:24:19 → 09:24:53 on a real compaction).
    /// ⌘⇧K: the note rides tool calls only while `requested`; the compaction
    /// the app typed (`compacting`) hands back as `resume`, and so does a manual
    /// one typed by hand while still `requested` — but never an automatic one.
    #[test]
    fn compact_request_phases() {
        let dir = std::env::temp_dir().join(format!("mulpex-compactreq-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join(crate::COMPACTREQ_DIR)).unwrap();
        let ctx = test_ctx(&dir, 3);

        assert!(!compact_requested(&ctx), "no file is no request");
        std::fs::write(compactreq_file(&ctx), "requested\n").unwrap();
        assert!(compact_requested(&ctx));
        // An auto-compaction mid-turn must not skip the checkpoint.
        mark_compact_resume(&ctx, false);
        assert_eq!(compact_phase(&ctx).as_deref(), Some("requested"));
        // A /compact typed by hand is the compact the request was for.
        mark_compact_resume(&ctx, true);
        assert_eq!(compact_phase(&ctx).as_deref(), Some("resume"));

        std::fs::write(compactreq_file(&ctx), "compacting").unwrap();
        assert!(!compact_requested(&ctx), "the note stops once /compact is typed");
        mark_compact_resume(&ctx, false);
        assert_eq!(compact_phase(&ctx).as_deref(), Some("resume"));

        let _ = std::fs::remove_file(compactreq_file(&ctx));
        mark_compact_resume(&ctx, true);
        assert_eq!(compact_phase(&ctx), None, "no request, nothing to hand back");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A claude gets the compact note on every tool call; a codex at most once
    /// per window, and again at once for a fresh request.
    #[test]
    fn the_compact_note_repeats_per_tool_for_claude_and_is_throttled_for_codex() {
        let dir = std::env::temp_dir().join(format!("mulpex-compactnote-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join(crate::COMPACTREQ_DIR)).unwrap();
        let claude = test_ctx(&dir, 3);
        std::fs::write(compactreq_file(&claude), "requested").unwrap();
        assert!(compact_note_due(&claude) && compact_note_due(&claude) && compact_note_due(&claude));

        let codex = codex_ctx(&dir, 4);
        std::fs::write(compactreq_file(&codex), "requested").unwrap();
        assert!(compact_note_due(&codex), "the first tool call");
        assert!(!compact_note_due(&codex), "the next inner tool of the same exec");
        assert!(!compact_note_due(&codex));
        // The window ran out: once more.
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(31);
        std::fs::File::options().write(true).open(compact_note_file(&codex)).unwrap().set_modified(old).unwrap();
        // (the request file must not look newer than the marker for this check)
        std::fs::File::options().write(true).open(compactreq_file(&codex)).unwrap().set_modified(old - std::time::Duration::from_secs(1)).unwrap();
        assert!(compact_note_due(&codex), "after the window");
        assert!(!compact_note_due(&codex));
        // A fresh request (newer file) gets it at once.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(compactreq_file(&codex), "requested").unwrap();
        assert!(compact_note_due(&codex), "a new request");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compaction_is_working_and_never_needs_you() {
        let dir = std::env::temp_dir().join(format!("mulpex-compact-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join("compacting")).unwrap();
        std::fs::create_dir_all(dir.join("bg")).unwrap();
        let ctx = test_ctx(&dir, 1);

        // The exact payload Claude Code hands PreCompact.
        std::fs::write(compacting_flag(&ctx), "manual").unwrap();
        assert_eq!(
            notify_status(&ctx),
            "working",
            "the 60 s idle notification landed mid-compaction and called the instance idle"
        );

        // A manual /compact leaves the instance idle at its prompt...
        assert_eq!(compaction_end_status(&ctx), "waiting");
        // ...but an automatic one interrupted a turn that now carries on, and a
        // green "ready" dot in the middle of that turn is the same lie inverted.
        std::fs::write(compacting_flag(&ctx), "auto").unwrap();
        assert_eq!(compaction_end_status(&ctx), "working");

        // Once it has ended, the ordinary idle behaviour comes straight back.
        clear_compacting(&ctx);
        assert!(!compacting_flag(&ctx).exists());
        assert_eq!(notify_status(&ctx), "waiting");

        // A missing/garbled flag must not strand the row as busy.
        assert_eq!(compaction_end_status(&ctx), "waiting");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The verbatim prompt a resumed session is handed for a background task its
    /// dead predecessor never finished — captured from a live transcript
    /// (`bplozny5z`, 2026-09-03), which is the only place its exact wording lives.
    const ORPHAN_WAKE: &str = "<task-notification>\n<task-id>bplozny5z</task-id>\n\
<tool-use-id>toolu_01HwAgQuhcWwmQQFyWHX8eAh</tool-use-id>\n<status>stopped</status>\n\
<summary>No completion record was found for this background shell command from the \
previous session. It may have been stopped (via the UI, Monitor timeout, or agent \
teardown — these leave no transcript marker), or it may have been running when the \
previous Claude Code process exited. Check the output file for partial results before \
assuming it completed.</summary>\n</task-notification>";

    /// A hub wake, which is *also* a `<task-notification>` and must survive every
    /// check the orphan wake is caught by. Captured from this project's own pane.
    const HUB_WAKE: &str = "<task-notification>\n<task-id>bbmig56dj</task-id>\n\
<summary>Monitor event: \"mulpex hub inbox\"</summary>\n\
<event>mulpex: 1 new hub message(s)</event>\n</task-notification>";

    /// The restart loop, pinned at its narrowest point.
    ///
    /// Every instance "opening by itself" after a Mulpex update was this: the
    /// orphaned-Monitor wake is a real turn, the arm nudge rides in on it, and the
    /// instance arms the Monitor that becomes the next update's orphan. Both halves
    /// have to hold — recognising the wake, and *not* recognising anything else.
    #[test]
    fn the_restart_wake_is_swallowed_but_every_other_notification_is_not() {
        assert!(
            orphaned_task_wake(ORPHAN_WAKE),
            "the wake that reopens every instance after an update went unrecognised"
        );

        // The plural case, which is where this class of bug survives: these are all
        // task-notifications too, and swallowing any of them loses real news.
        for (label, prompt) in [
            ("a hub wake — the whole point of the listener", HUB_WAKE),
            (
                "a background job that genuinely finished",
                "<task-notification>\n<status>completed</status>\n<summary>Build \
                 finished</summary>\n</task-notification>",
            ),
            (
                "a background job that failed",
                "<task-notification>\n<status>failed</status>\n<summary>No completion \
                 record was found</summary>\n</task-notification>",
            ),
            (
                "a Monitor the user stopped themselves",
                "<task-notification>\n<status>killed</status>\n<summary>Monitor \
                 \"watching CI\" stopped</summary>\n</task-notification>",
            ),
            ("the user simply talking", "fix the login bug"),
            (
                "the user quoting the notification at us",
                "why do I keep seeing No completion record was found?",
            ),
        ] {
            assert!(
                !orphaned_task_wake(prompt),
                "swallowed {label} — that is real news the user never hears"
            );
        }
    }

    /// ⌘⇧R and an app launch both `--resume`, and the same wake means opposite
    /// things: noise after an update, the only path back to an armed listener
    /// after a restart-in-place. The flag is one-shot, so the *next* update does
    /// not inherit the exemption.
    #[test]
    fn a_restart_in_place_is_allowed_the_wake_an_app_launch_is_not() {
        let dir =
            std::env::temp_dir().join(format!("mulpex-orphanwake-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join(crate::RESUMED_DIR)).unwrap();
        let ctx = test_ctx(&dir, 3);

        assert!(
            !take_resumed_in_place(&ctx),
            "an app launch claimed a restart-in-place it never performed"
        );

        std::fs::write(crate::resumed_in_place_path(&dir, 3), "").unwrap();
        assert!(take_resumed_in_place(&ctx), "⌘⇧R's own wake was swallowed");
        assert!(
            !take_resumed_in_place(&ctx),
            "the exemption outlived its one wake, so the loop comes back next update"
        );

        // The flag is per instance: claude#3's restart must not speak for claude#4.
        std::fs::write(crate::resumed_in_place_path(&dir, 3), "").unwrap();
        assert!(!take_resumed_in_place(&test_ctx(&dir, 4)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The expiry notice is recognised by Claude Code's own wording (copied from a
    /// live 2.1.317 transcript), and nothing else a task-notification carries is.
    #[test]
    fn a_monitor_expiry_is_recognised_and_nothing_else_is() {
        const EXPIRED: &str = "<task-notification>\n<task-id>bixufb8z3</task-id>\n\
<summary>Monitor event: \"Mulpex hub inbox listener\"</summary>\n<event>[Monitor expired after \
30m with 4 events delivered. Re-arm it if you still need the watch.]</event>\n</task-notification>";
        assert!(monitor_expiry_turn(EXPIRED));
        // The process ending, in each wording Claude Code uses (from real
        // transcripts) — the 11-03 plugin deaths were the first one.
        for summary in [
            "Monitor \"Mulpex hub inbox listener\" ended without producing output (exit 0)",
            "Monitor \"Mulpex hub inbox listener\" script failed (exit 143)",
            "Monitor \"mulpex hub listener\" stream ended",
            "Monitor \"mulpex hub listener\" stopped",
        ] {
            let p = format!(
                "<task-notification>\n<task-id>b7h8v8xpy</task-id>\n<status>failed</status>\n\
                 <summary>{summary}</summary>\n</task-notification>"
            );
            assert!(monitor_expiry_turn(&p), "{summary}");
        }
        assert!(!monitor_expiry_turn(HUB_WAKE), "a hub wake is not an expiry");
        assert!(!monitor_expiry_turn(ORPHAN_WAKE));
        assert!(
            !monitor_expiry_turn("the user typing [Monitor expired after 30m]"),
            "only a task-notification counts"
        );
    }

    /// The expiry turn trusts the listener lock, not the heartbeat: a live pid in
    /// `listeners/<id>` (a plugin listener that took over) means no nudge; a dead
    /// one or none means re-arm.
    #[test]
    fn an_expiry_nudges_only_when_no_listener_is_left() {
        let dir = std::env::temp_dir().join(format!("mulpex-expiry-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join(crate::LISTENERS_DIR)).unwrap();
        let ctx = test_ctx(&dir, 3);
        let lock = dir.join(crate::LISTENERS_DIR).join("3");

        std::fs::write(&lock, std::process::id().to_string()).unwrap();
        assert!(listener_survives_expiry(&ctx), "a live listener holds the lock");

        std::fs::write(&lock, i32::MAX.to_string()).unwrap();
        let t = std::time::Instant::now();
        assert!(!listener_survives_expiry(&ctx), "the lock names a dead pid");
        assert!(t.elapsed() >= EXPIRY_HANDOVER_WAIT, "it waited for a handover first");

        std::fs::remove_file(&lock).unwrap();
        assert!(!listener_survives_expiry(&ctx), "no lock at all");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The gate that decides whether a turn is allowed to be asked to arm.
    #[test]
    fn only_a_wake_we_asked_for_is_allowed_to_re_arm() {
        assert!(
            nudges_welcome(false, false),
            "the user talking stopped being nudged — instances never arm or name themselves"
        );
        assert!(
            !nudges_welcome(true, false),
            "restart noise is still asked to arm, which is the loop itself"
        );
        assert!(
            nudges_welcome(true, true),
            "\u{2318}\u{21e7}R's own wake was not allowed to re-arm, so the restarted \
             instance stays deaf to hub mail with nothing to say so"
        );
    }

    /// `SessionStart` fires for startup, resume and clear as well as compaction,
    /// and only the compaction one is ours: the others must not overwrite a
    /// status the restore path has already set.
    /// Claude Code compacts an idle instance too, and calls it `auto`. Nothing
    /// follows that compaction, so its end must put back the status it found.
    #[test]
    fn an_idle_auto_compaction_does_not_leave_the_row_working() {
        let dir = std::env::temp_dir().join(format!("mulpex-idlecompact-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join("compacting")).unwrap();
        std::fs::create_dir_all(dir.join("bg")).unwrap();
        let ctx = test_ctx(&dir, 1);
        let status = dir.join("1");
        for before in ["waiting", "needs"] {
            std::fs::write(&status, before).unwrap();
            begin_compaction(&ctx, "auto");
            assert_eq!(std::fs::read_to_string(&status).unwrap(), "working");
            assert_eq!(notify_status(&ctx), "working", "mid-compaction is work");
            end_compaction(&ctx);
            assert_eq!(std::fs::read_to_string(&status).unwrap(), before);
            assert!(!compacting_flag(&ctx).exists());
        }
        // Mid-turn: the turn carries on, so it is still working afterwards.
        std::fs::write(&status, "working").unwrap();
        begin_compaction(&ctx, "auto");
        end_compaction(&ctx);
        assert_eq!(std::fs::read_to_string(&status).unwrap(), "working");
        // A second PreCompact over a live flag reads the first one's `working`,
        // which is not what the instance was doing.
        std::fs::write(&status, "waiting").unwrap();
        begin_compaction(&ctx, "auto");
        begin_compaction(&ctx, "auto");
        end_compaction(&ctx);
        assert_eq!(std::fs::read_to_string(&status).unwrap(), "waiting");
        // A manual one still ends idle, and still reads as manual.
        std::fs::write(&status, "working").unwrap();
        begin_compaction(&ctx, "manual");
        assert_eq!(compaction_trigger(&ctx).as_deref(), Some("manual"));
        end_compaction(&ctx);
        assert_eq!(std::fs::read_to_string(&status).unwrap(), "waiting");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_a_compaction_session_start_touches_the_status() {
        let dir = std::env::temp_dir().join(format!("mulpex-sstart-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(dir.join("compacting")).unwrap();
        let ctx = test_ctx(&dir, 1);
        let status = dir.join("1");

        for source in ["startup", "resume", "clear"] {
            std::fs::write(&status, "waiting").unwrap();
            std::fs::write(compacting_flag(&ctx), "manual").unwrap();
            assert!(
                !is_compaction_end(source),
                "SessionStart[source={source}] would have rewritten the status"
            );
        }
        assert!(is_compaction_end("compact"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The naming reminder has to arrive a second time *inside* the turn, because
    /// the prompt-time one is easy to acknowledge and then lose — measured on a
    /// live instance that armed its Monitor, announced it would name itself, and
    /// then worked for three minutes without ever calling `hub_set_name`.
    ///
    /// Once per turn, though: repeating it on every tool call would be noise in
    /// the middle of someone else's work.
    #[test]
    fn the_naming_nudge_comes_back_once_mid_turn_until_the_row_is_named() {
        let dir = std::env::temp_dir().join(format!("mulpex-namenudge-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir, 6);

        // Not on the first calls — the model needs to know what it's naming.
        for call in 1..NAME_NUDGE_AFTER_TOOLS {
            assert!(!name_nudge_due(&ctx), "nudged too early, on call {call}");
        }
        assert!(name_nudge_due(&ctx), "no reminder ever arrived");
        // …and not again for the rest of the turn, however long it runs.
        for _ in 0..10 {
            assert!(!name_nudge_due(&ctx), "the reminder repeated within one turn");
        }

        // A new turn (UserPromptSubmit clears the count) re-arms it.
        let _ = std::fs::remove_file(name_nudge_marker(&ctx));
        for _ in 1..NAME_NUDGE_AFTER_TOOLS {
            assert!(!name_nudge_due(&ctx));
        }
        assert!(name_nudge_due(&ctx), "the next turn was never reminded");

        // Naming the row ends it for good — including the ⌘R case, where the flag
        // is written by Mulpex rather than by the instance.
        let _ = std::fs::remove_file(name_nudge_marker(&ctx));
        let flag = crate::named_flag_path(&ctx.state_dir, ctx.instance);
        std::fs::create_dir_all(flag.parent().unwrap()).unwrap();
        std::fs::write(&flag, "").unwrap();
        for _ in 0..(NAME_NUDGE_AFTER_TOOLS + 5) {
            assert!(!name_nudge_due(&ctx), "a named instance was still nudged");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
