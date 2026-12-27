//! The `mulpex mcp` subcommand — the inner **coordination hub**. Mulpex registers
//! this same binary (via `--mcp-config`) as a stdio MCP server on every `claude`
//! instance, so the instances can see what the others are doing and message each
//! other. Like `hook.rs`, identity comes from the inherited env
//! (`MULPEX_INSTANCE_ID` / `MULPEX_STATE_DIR` / `MULPEX_PROJECT_DIR`) and all
//! cross-instance "shared memory" is plain files under `state_dir` — no network.
//!
//! Transport is the MCP **stdio** protocol: newline-delimited JSON-RPC 2.0. We
//! implement the minimum a client needs — `initialize`, `tools/list`,
//! `tools/call`, plus `ping` — and ignore notifications (no `id`). Every handler
//! **fails soft**: a bad request is skipped and a tool error is returned as text,
//! never a crash, so the hub can't wedge a Claude turn.
//!
//! Tools (namespaced `mcp__mulpex__*` in Claude):
//! - `hub_instances` — every instance's id / status / task / held files (+ my unread count)
//! - `hub_set_focus` — publish *my* current task (refines the auto-captured prompt)
//! - `hub_set_name` — label *my own* sidebar row (a real, persisted rename)
//! - `hub_file_owner` — who holds a given path, and what they're working on
//! - `hub_send` — leave a message for another instance (or `all`)
//! - `hub_inbox` — read (and clear) the messages addressed to me
//! - `hub_spawn` — start new instances, each seeded with a task, and get their ids
//! - `hub_terminal_open` / `_send` / `_read` / `_close` — create and drive plain
//!   shell terminals in this project, and read their output incrementally
//! - `hub_board` — the project's Board: my cards, in the user's columns, shown
//!   in Mulpex's side panel (the app owns the board; this only forwards the call)

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::hook::{canonical_target, now, read_field, Ctx};
use crate::registry::{self, Address, ProjectEntry, Registry};
use crate::remote;
use crate::persist::{fnv1a, new_uuid};
use crate::termlog;

/// Entry point for `mulpex mcp`. Runs the stdio JSON-RPC loop until stdin closes
/// (the parent `claude` exiting). Always returns `Ok`.
///
/// Each `tools/call` is handled on its own thread, with only the response write
/// serialized. Claude Code batches independent tool calls into one message
/// routinely, and some tools here genuinely block — `hub_terminal_read` can wait
/// half a minute for a build to say something, and `hub_spawn` waits several
/// seconds for its children. Handling calls one at a time would park the whole
/// batch behind whichever one is waiting. JSON-RPC responses are matched by `id`,
/// so replying out of order is legal.
pub fn run(_args: &[String]) -> anyhow::Result<()> {
    let Some(ctx) = Ctx::from_env() else {
        return Ok(()); // no coordination context → a no-op server
    };
    let ctx = Arc::new(ctx);
    let stdin = std::io::stdin();
    // One writer, so two concurrent replies can't interleave mid-line.
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let mut workers: Vec<std::thread::JoinHandle<()>> = Vec::new();

    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(&line) else {
            continue; // unparseable → skip
        };
        let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let id = req.get("id").cloned();

        // No id → a notification (e.g. notifications/initialized); never reply.
        let Some(id) = id else { continue };

        // Everything but a tool call is a cheap, purely local answer; handling
        // those inline keeps the common path allocation-free.
        let response = match method {
            "initialize" => {
                let pv = req
                    .get("params")
                    .and_then(|p| p.get("protocolVersion"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("2025-06-18");
                ok(&id, json!({
                    "protocolVersion": pv,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "mulpex-hub", "version": env!("CARGO_PKG_VERSION") },
                }))
            }
            "ping" => ok(&id, json!({})),
            "tools/list" => ok(&id, json!({ "tools": tool_defs() })),
            "tools/call" => {
                let ctx = Arc::clone(&ctx);
                let out = Arc::clone(&out);
                let params = req.get("params").cloned();
                workers.retain(|h| !h.is_finished());
                workers.push(std::thread::spawn(move || {
                    let response = match call_tool(&ctx, params.as_ref()) {
                        Ok(text) => {
                            ok(&id, json!({ "content": [ { "type": "text", "text": text } ] }))
                        }
                        Err(text) => ok(
                            &id,
                            json!({ "content": [ { "type": "text", "text": text } ], "isError": true }),
                        ),
                    };
                    if let Ok(mut w) = out.lock() {
                        let _ = writeln!(w, "{response}");
                        let _ = w.flush();
                    }
                }));
                continue;
            }
            _ => err(&id, -32601, "method not found"),
        };
        if let Ok(mut w) = out.lock() {
            let _ = writeln!(w, "{response}");
            let _ = w.flush();
        }
    }
    Ok(())
}

fn ok(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn err(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Most instances one `hub_spawn` call may create — a batch is fine, a flood is
/// not (each new instance is a full `claude` process sharing this working tree).
const MAX_SPAWN_PER_CALL: usize = 8;

/// The hub tools, as MCP tool definitions.
pub(crate) fn tool_defs() -> Value {
    let empty = json!({ "type": "object", "properties": {} });
    json!([
        {
            "name": "hub_instances",
            "description": "List every parallel instance Mulpex is running in THIS project — claudes and codexes (claude#1, codex#2, …), each with its `agent`, with each one's status (working/waiting/needs), current task, its sidebar `name` (null if unnamed) and `name_set_by` (who set it: `user` = the user named it, so treat it as a role they assigned; `instance` = it named itself; `spawn` = cut from its hub_spawn task; `auto` = a label Mulpex made up), the files it currently holds a lock on, and the `address` to message it at. Also reports how many unread hub messages you have; every shell terminal open in this project (term#1, term#2 — whether opened by you, by another instance, or by the user) with how much output is waiting for you to read; and `other_projects`: the OTHER projects open in Mulpex right now with their instances and cross-project addresses, which is the only way to discover them. Call this to coordinate before starting overlapping work.",
            "inputSchema": empty,
        },
        {
            "name": "hub_set_focus",
            "description": "Publish what YOU are currently working on so the other instances can see it (shown in Mulpex and via hub_instances). Refines the task auto-captured from your prompt.",
            "inputSchema": {
                "type": "object",
                "properties": { "task": { "type": "string", "description": "Short description of your current task/intent." } },
                "required": ["task"],
            },
        },
        {
            "name": "hub_set_name",
            "description": "Give YOUR OWN instance a short label for the Mulpex sidebar, so the user can tell the parallel instances apart at a glance. Name it after the work, not after yourself: 2-5 words, in the same language the user writes to you in (a Hebrew prompt gets a Hebrew name). Call this once, early, as soon as you know what this session is about — and again later only if the work genuinely changes to something else. If the user has named this instance themselves, their name wins and yours is ignored.",
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string", "description": "Short label for this instance, e.g. \"vtgrid soft-wrap fix\"." } },
                "required": ["name"],
            },
        },
        {
            "name": "hub_file_owner",
            "description": "Check whether a file is currently locked by another instance (because it's being edited), and if so which instance and what they're working on. Use before editing a shared file, or after an edit is denied.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string", "description": "File path (absolute, or relative to the project root)." } },
                "required": ["path"],
            },
        },
        {
            "name": "hub_send",
            "description": "Leave a message for another instance (e.g. 'I'm refactoring auth, hold off on session.rs'), or broadcast to every other instance in this project at once with to: \"all\". It appears in the recipient's hub_inbox and wakes it even if it is sitting idle. A message is mandatory reading for whoever receives it — an instance cannot finish a turn holding unread mail — so use \"all\" only for what genuinely concerns EVERY instance. When a message concerns a few of them, pass to as a list of just those (e.g. [\"3\", \"5\"]) — each recipient sees who else got it. You can also message an instance in ANOTHER project open in Mulpex, as \"<project>#<n>\" (get the exact addresses from hub_instances' `other_projects`). That instance works in a DIFFERENT repository and working tree and cannot see your files, so make such a message self-contained.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "to": { "description": "Who to message. In THIS project: the instance number (\"3\") or \"claude#3\", or its exact sidebar name (e.g. \"Deployer\", case-insensitive; refused if no instance or several have it). In another open project: \"<project>#<n>\", e.g. \"central-one#3\". A list of any of those to reach several at once, e.g. [\"3\", \"claude#5\", \"central-one#2\"] — prefer this over \"all\" whenever only some instances are concerned; a closed one in the list is skipped and reported, the rest still get it. Or \"all\" to broadcast to every other instance in this project (a broadcast is always project-local). Terminals cannot receive messages — use hub_terminal_send for those." },
                    "message": { "type": "string", "description": "The message body." },
                },
                "required": ["to", "message"],
            },
        },
        {
            "name": "hub_inbox",
            "description": "Read and clear the messages sent to you. Returns each message's body and its sender, given as the address you would reply to: \"claude#2\" for an instance in this project, \"<project>#<n>\" for one in another open project, or \"term#<n> (remote claude)\" for a remote claude you are driving (reply to that one with hub_terminal_send, not hub_send).",
            "inputSchema": empty,
        },
        {
            "name": "hub_spawn",
            "description": "Start one or more NEW instances (by default the same kind as you: claude, codex or local coder — see `agent`) in this same project, each seeded with its own task that it begins working on immediately and autonomously. Use this to fan work out — e.g. fetch a list of tickets/items and spawn one instance per item to handle it in parallel. Each new instance is a full sibling on the coordination hub; it is told you are its spawner and will hub_send its result back to you when done. Returns the new instances' ids so you can track them (hub_instances) or message them (hub_send). Max 8 per call — for more, call again in batches. Seeding is NOT instant: the task is typed into each new instance once its UI is up, so this call waits for that and reports it. Read the reply: `ok` is true ONLY when every task actually reached its instance. `tasks_not_delivered_yet` means still starting (leave them alone, re-check with hub_instances); `tasks_never_delivered` means the task was LOST and you must hub_send it yourself. A brand-new instance reporting `status: waiting` with no visible activity is normal while delivery is pending — do not read it as a failure.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tasks": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "One task per new instance to create. Each string is the full assignment that instance will start on (e.g. one ticket's title + details).",
                    },
                    "agent": { "type": "string", "enum": ["claude", "codex", "local"], "description": "Optional: which coding agent the new instances run — \"claude\" (Claude Code), \"codex\" (OpenAI Codex CLI) or \"local\" (a local coder: Claude Code on the user's self-hosted model, shown as local#N). Defaults to your own kind, or to what the user set for the workers of the role you hold. Spawn \"local\" ONLY when the user explicitly asks for a local coder — never on your own judgment." },
                },
                "required": ["tasks"],
            },
        },
        {
            "name": "hub_close",
            "description": "Close Claude instances in this project and remove their sidebar rows — the inverse of hub_spawn. Use it to clean up after fanning work out: once a worker has reported its result, close it rather than leaving a dead row behind for the user to tidy — right away, even while it is still finishing that turn. Only instances in YOUR OWN project can be closed, never one in another project. You may close YOURSELF (to: \"self\" or your own number) when the user asked you to wrap up: nothing happens mid-turn — your row closes once this turn ends, after a 5-second on-screen countdown that lets the user read your last reply (they may press Keep open to cancel), so send any report (hub_send) and finish your reply first; it is not undone by later mail. An instance that is mid-turn is not killed under its own task: its close is SCHEDULED, and Mulpex closes it by itself once its current turn ends (after the same 5-second countdown; if the user types to it first, the close is cancelled) — nothing to poll or retry. Pass force: true only if you genuinely mean to interrupt it now. Closing releases the instance's file locks, and any mail it never read is bounced back to whoever sent it. Terminals are not instances: close those with hub_terminal_close. The reply lists what was closed, what was scheduled, and, for anything refused, why.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "to": {
                        "description": "Which instance(s) to close, in THIS project: the number (\"40\"), the address (\"claude#40\"), \"self\" for yourself, or an array of any of these to close several at once. \"all\" is not accepted — name the instances you mean.",
                    },
                    "force": {
                        "type": "boolean",
                        "description": "Close even an instance that is mid-turn, killing whatever it is doing. Default false, which schedules a busy instance's close for when its current turn ends.",
                    },
                },
                "required": ["to"],
            },
        },
        {
            "name": "hub_docs",
            "description": "The project's Docs and Sheets: shared pages the user reads and edits live in Mulpex's side panel (⌘⇧F) or a browser. A Doc is Markdown; a Sheet is a table. Use this INSTEAD of publishing an Artifact. `list` gives this project's pages with their links; `create` makes one and returns its link; `add` puts an existing link on the list. To read or edit a page, `curl` its link: the reply is the guide to its API.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "add"] },
                    "kind": { "type": "string", "enum": ["doc", "sheet"], "description": "For `create`: `doc` for prose (a plan, report, spec, notes, a checklist), `sheet` for rows and columns (tracking, comparisons, data)." },
                    "name": { "type": "string", "description": "For `create`: the page's title, one line, in the user's language." },
                    "text": { "type": "string", "description": "For `create` with kind `doc`: its first content, Markdown. A sheet starts empty; fill it through its API." },
                    "url": { "type": "string", "description": "For `add`: a https://docs.dreamvps.com/d/… or https://sheets.dreamvps.com/s/… link." },
                },
                "required": ["action"],
            },
        },
        {
            "name": "hub_role",
            "description": "The project's roles: saved long-lived jobs (a deployer, a bug autopilot, an orchestrator), each with a fixed row in the sidebar, its own number and its own folder under mulpex/roles/. One instance holds a role at a time; when nobody does it is empty, and mail to it waits until the user starts it. ONLY the user decides that a role should exist, so use `draft` and `submit` only when the user asked you for one. A role you hold needs no tool: edit its files directly.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "draft", "submit", "handover_ready"], "description": "`list`: the project's roles, who holds each, and its folder. `draft` (with `name` and `about`): start a new role the user asked for; the reply gives the folder to write in and how to write it. `submit`: the draft is written; the user now reviews it, and Mulpex messages you their answer. `handover_ready`: Mulpex asked you to hand your role over and your notes are saved; a fresh instance takes the row when this turn ends." },
                    "name": { "type": "string", "description": "For `draft`: the role's name as the sidebar shows it, 1-4 words, in the user's language." },
                    "about": { "type": "string", "description": "For `draft` and `submit`: one short sentence saying what the role does." },
                },
                "required": ["action"],
            },
        },
        {
            "name": "hub_board",
            "description": "The project's Board in Mulpex's side panel: columns the USER defines (Mulpex lists them, with what each one means, every turn), and cards. In use only while it has columns. Each card has an assignee; you see and keep YOUR cards: `list` returns your active cards (archived ones never), each with its number `n` and column. Every other action answers only what it did. Move a card as its column's description says. Cards in the last column show their title only; `list` with `id` reads one card in full, with its 10 newest comments and image paths; `scope: \"all\"` lists every card on the board, slim.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "add", "update", "move", "comment", "archive", "columns", "watch", "unwatch"], "description": "What to do. `move` puts a card (or several) in a column, at its top. `comment` adds to a card's thread (with `id`, `text` and/or `images`) — where you answer the user and ask follow-ups. `archive` hides a card that no longer matters (only the user deletes). `columns` PROPOSES a change to the columns (with `changes` and `why`): nothing changes until the user approves it in the panel; Mulpex messages you their answer. `watch` (with `column`, or `scope: \"all\"` for the whole board) makes Mulpex message you whenever a card there changes — enters, leaves, new comment, urgent, edited, handed over, archived, deleted — by the user or another claude; never for your own changes or your own cards. Use it only when your job is to follow cards that are not yours; it lasts until `unwatch` (same params; `scope: \"all\"` ends every watch) or your row closes, and a role's watch passes to its next holder. `list` shows what you watch." },
                    "items": {
                        "type": "array",
                        "description": "For `add`: the new cards. One card per THING — a QA pass is ONE card (\"QA the login flow\") with all its steps and questions in its `detail`, never one card per step.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "title": { "type": "string", "description": "One line, in the user's language." },
                                "detail": { "type": "string", "description": "Optional. Markdown (headings, lists, code, tables), up to 20,000 characters. Put LONG content here instead of in the conversation: QA/test steps, results, options compared, logs." },
                                "column": { "description": "Optional: the column's name (default: the first column)." },
                                "assignee": { "description": "Optional: whose card it is — default you. Another instance (\"7\" or \"claude#7\") when you coordinate workers (it is told), or null for nobody." },
                                "questions": { "type": "array", "items": { "type": "object" }, "description": "For a decision that can WAIT: AskUserQuestion's own `questions` array (1-4 questions, each {question, header, multiSelect, options: [{label, description, preview?}]}, 2-8 options), drawn on the card as the real dialog. The answer reaches you at once as a Mulpex message \"[board #N] …\", in AskUserQuestion's result wording. Anything you would block on goes to AskUserQuestion instead." },
                                "urgent": { "type": "boolean", "description": "Optional, default false. Only when the user's attention is really needed as soon as possible — not for ordinary cards. Urgent cards show on top, in red." },
                                "images": { "type": "array", "items": { "type": "string" }, "description": "Optional: absolute paths of PNG/JPG/GIF/WebP images to attach (at most 10, 10 MB each), e.g. a screenshot from your QA." },
                            },
                            "required": ["title"],
                        },
                    },
                    "id": { "description": "For update/comment: one card number `n`. For move/archive: a number or an array. For `list`: one card to read IN FULL (any card, even another's)." },
                    "comments": { "description": "For `list` with `id`: how many of the newest comments to read (default 10), or \"all\"." },
                    "comments_after": { "type": "integer", "description": "For `list` with `id`: only the comments after this comment number (each comment has its `n`) — to catch up on a card you already read." },
                    "column": { "description": "For `move`, `watch`, `unwatch`: the column's name." },
                    "title": { "type": "string", "description": "For `update`." },
                    "detail": { "type": "string", "description": "For `update` (empty string clears it). Markdown, up to 20,000 characters." },
                    "questions": { "type": "array", "items": { "type": "object" }, "description": "For `update`: new questions (a new ask — any earlier answer is dropped), or [] to remove them." },
                    "assignee": { "description": "For `update`: hand the card to another instance (\"7\"), or null for nobody." },
                    "urgent": { "type": "boolean", "description": "For `update`: set or clear URGENT." },
                    "images": { "type": "array", "items": { "type": "string" }, "description": "For `update` (added to the card) or `comment`: absolute paths of images to attach." },
                    "text": { "type": "string", "description": "For `comment`: what to say, in the user's language. Markdown, up to 20,000 characters." },
                    "changes": {
                        "type": "array",
                        "description": "For `columns`: one proposal, approved or rejected as a whole. Columns are named by their current name; a later change may name a column an earlier one adds or renames.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "op": { "type": "string", "enum": ["add", "edit", "move", "delete"] },
                                "column": { "type": "string", "description": "For edit/move/delete: the column." },
                                "name": { "type": "string", "description": "For add: its name. For edit: a new name." },
                                "desc": { "type": "string", "description": "For add/edit: what goes in the column — the rule every claude follows, in the user's language." },
                                "before": { "type": "string", "description": "For add/move: the column it goes before. Omitted: at the end." },
                                "to": { "type": "string", "description": "For delete: the column its cards move to. Omitted: they are archived." },
                            },
                            "required": ["op"],
                        },
                    },
                    "why": { "type": "string", "description": "For `columns`: one or two sentences the user reads next to the proposal." },
                    "scope": { "type": "string", "enum": ["mine", "all"], "description": "For `list`: \"all\" lists every active card on the board (slim) — to see what your workers already have. Default: yours. For `watch`/`unwatch`: \"all\" = the whole board." },
                },
                "required": ["action"],
            },
        },
        {
            "name": "hub_question_edit",
            "description": "Replace an async question you asked (an AskUserQuestion call with metadata.source \"async\", queued as qN) that the user has not answered yet. Pass its id and the full new `questions` array in AskUserQuestion's own shape (1-4 questions, each with question, header, options of {label, description, preview?}, multiSelect). The user's picks whose option label still exists are kept. Refused if it was already answered, dismissed or cancelled.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "The question id, e.g. \"q7\"." },
                    "questions": { "type": "array", "items": { "type": "object" }, "description": "The new questions, same schema as AskUserQuestion's `questions`." },
                },
                "required": ["id", "questions"],
            },
        },
        {
            "name": "hub_question_cancel",
            "description": "Withdraw an async question you asked (queued as qN) that you no longer need answered. Its card disappears from the user's side panel. Refused if it was already answered or dismissed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "The question id, e.g. \"q7\"." },
                },
                "required": ["id"],
            },
        },
        {
            "name": "hub_reply_broadcast",
            "description": "Answer a question the USER asked every claude at once (Mulpex's \"Ask All Claudes\"). Use it ONLY when a message from Mulpex asks you to, passing the id that message gives — it is the one way to reply to Mulpex (hub_send cannot reach it). Your answer is shown to the user next to every other claude's and summarized, so make it short, self-contained and to the point.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "The broadcast id from the Mulpex message." },
                    "answer": { "type": "string", "description": "Your answer, in the language the question was asked in." },
                },
                "required": ["id", "answer"],
            },
        },
        {
            "name": "hub_remote_open",
            "description": "Start a Claude Code instance on ANOTHER MACHINE over ssh, in a Mulpex terminal, and coordinate with it. Opens its own terminal by default; pass terminal_id to use one that already exists, including one the user ssh'd in on themselves. Use this when work has to happen on a remote server (a deploy, a staging box, anything that must run there rather than here). The remote instance is told it is being driven by you, works autonomously, and SIGNALS you when it finishes, gets blocked, or needs an answer — you are woken by a hub message, so do NOT sit polling it. Talk to it with hub_terminal_send and read it with hub_terminal_read, using the terminal id this returns. It is a terminal, NOT a hub instance: hub_send can never reach it. Requires working ssh key access to the target, and claude installed there.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ssh_target": { "type": "string", "description": "Where to ssh, e.g. \"root@10.0.0.5\" or an ~/.ssh/config alias. Key-based auth must already work — there is nowhere to type a password. Optional ONLY when 'terminal_id' names a terminal that is already logged in to the remote machine." },
                    "terminal_id": { "type": "integer", "description": "Use an EXISTING terminal instead of opening a new one. Two uses: a terminal sitting at a local shell (give ssh_target too and it will ssh from there), or one the user has ALREADY ssh'd in on (omit ssh_target — only claude is started, on the far side). Useful when the login needed a password, a VPN or a jump host. Refused if that terminal is busy or already running a claude." },
                    "cwd": { "type": "string", "description": "Directory ON THE REMOTE machine to start in (its project dir). Defaults to the login directory." },
                    "agent": { "type": "string", "enum": ["claude", "codex"], "description": "Optional: which agent to start on the remote — \"claude\" (default) or \"codex\" (OpenAI Codex CLI, which must be installed there)." },
                    "task": { "type": "string", "description": "What the remote should do. Include everything it needs: it cannot see your conversation, your files, or the user. Delivered on the remote claude's command line, so it cannot be truncated however long it is - up to a hard 32,000 characters, past which this call is REFUSED rather than sent in part (open with a short task and hub_terminal_send the rest). Note the reply says task_started, not delivered: a remote has no Mulpex hook, so nothing here can read back what it received." },
                },
                "required": ["ssh_target"],
            },
        },
        {
            "name": "hub_terminal_open",
            "description": "Open a NEW shell terminal in this project, shown in Mulpex's sidebar next to the instances, and optionally start a command in it. Unlike your Bash tool this is a real, persistent interactive shell: it keeps running after the command finishes, you can type into it again later (hub_terminal_send) and read its output at any time (hub_terminal_read). Use it for anything long-running or interactive — a dev server, a watcher, `tail -f`, a REPL or database shell, or a long build you want to keep an eye on while you do other work. For a quick command that returns promptly, just use Bash instead. Returns the new terminal's id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Optional command line to run as soon as the shell is ready (e.g. \"npm run dev\"). Sent verbatim — whitespace and layout are preserved. The shell stays open afterwards." },
                    "name": { "type": "string", "description": "Optional short label for the sidebar row. Defaults to the command." },
                },
            },
        },
        {
            "name": "hub_terminal_send",
            "description": "Type into a terminal: run a command in it, answer a question a running command asked, or send a control key. Provide `input` for text (submitted with Enter unless submit=false), or `control` for a control key such as \"c\" to interrupt a running process. When you submit a single-line command at a shell prompt, Mulpex tracks it so hub_terminal_read can tell you exactly when it finished and with what exit code; the reply's `tracking_completion` says whether it did. MULTI-LINE input is never tracked — the completion marker would land on the last line and break a heredoc terminator — so read the output to see when it finishes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer", "description": "Terminal id (from hub_terminal_open or hub_instances)." },
                    "input": { "type": "string", "description": "Text to type in. A command line, or an answer to a prompt." },
                    "submit": { "type": "boolean", "description": "Press Enter after the text. Default true. Set false to leave the text sitting at the prompt." },
                    "control": { "type": "string", "description": "A control key instead of text: a single letter for Ctrl-<letter> (\"c\" interrupts, \"d\" sends EOF), or \"enter\", \"escape\", \"tab\", \"up\", \"down\". Sent after `input` if both are given." },
                },
                "required": ["id"],
            },
        },
        {
            "name": "hub_terminal_read",
            "description": "Read a terminal's output. By default returns only what is NEW since YOUR last read of that terminal, so you can follow a long-running command by calling this repeatedly without re-reading everything. Also returns the terminal's current on-screen content, how long it has been idle, whether it is still running, and — if you submitted a command with hub_terminal_send — whether that command has finished and its exit code. Use `wait_ms` to block until there is something new instead of polling. IMPORTANT: an empty `new_output` does NOT mean nothing happened. Output enters the history only once it scrolls off the top of the screen, so a short command's output is on `current_screen` and nowhere else. Judge by `screen_changed` (did the screen move since YOUR last read) and `nothing_new` (present and true only when genuinely nothing changed) — never by `new_output` alone. `running` means the SHELL is alive; `command_running` means something is actually executing in it right now, and `cwd` is where the shell is sitting — both are omitted when Mulpex could not read them, so an absent field means unknown, not no. A FULL-SCREEN program (vim, top, a remote claude) repaints in place and never scrolls, so it puts nothing in the history at all: its earlier screens come back in `frames`, oldest first — unasked when you have not seen them, or the whole retained set with full:true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer", "description": "Terminal id." },
                    "wait_ms": { "type": "integer", "description": "Block up to this many milliseconds (max 30000) instead of returning immediately. If a command you submitted is still running, this waits for it to FINISH; otherwise it waits for any new output. Either way it returns early if the terminal exits, and the reply's `waited_for` says which of the two it was waiting on. Works with `full` too." },
                    "lines": { "type": "integer", "description": "Cap on how many lines to return, most recent kept. Default 200." },
                    "frames": { "type": "integer", "description": "How many earlier screen snapshots to return for a full-screen program (vim, top, a remote claude). Defaults to a few unseen ones, or 20 with full:true." },
                    "full": { "type": "boolean", "description": "Ignore your read position and return the whole retained history instead — including every retained screen snapshot of a full-screen program. Use when you need the beginning of a run you have already partly read." },
                },
                "required": ["id"],
            },
        },
        {
            "name": "hub_terminal_name",
            "description": "Give a terminal a short label, shown on its row in Mulpex's sidebar. Use this for a terminal you did NOT open — one the user started themselves shows up with name: null, and with several terminals open that leaves you telling them apart by their output. A terminal that already has a name is left alone and the call tells you what that name is: the existing one is usually the user's, and relabelling a row they titled on purpose is not yours to do. To name a terminal you are opening yourself, pass `name` to hub_terminal_open instead.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer", "description": "Terminal id (from hub_instances)." },
                    "name": { "type": "string", "description": "Short label for the sidebar row, 2-5 words, naming what the terminal is FOR (\"dev server\", \"api logs\")." },
                },
                "required": ["id", "name"],
            },
        },
        {
            "name": "hub_terminal_close",
            "description": "Close a terminal and remove it from the sidebar. Only close terminals you opened for your own work — a terminal the user opened themselves, or one another instance is using, is not yours to close unless you were asked to.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer", "description": "Terminal id." },
                },
                "required": ["id"],
            },
        },
    ])
}

/// Dispatch a `tools/call`. Returns `Ok(text)` on success or `Err(text)` for a
/// tool-level error (still delivered to the model, just flagged `isError`).
fn call_tool(ctx: &Ctx, params: Option<&Value>) -> Result<String, String> {
    let params = params.ok_or("missing params")?;
    let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or(json!({}));

    match name {
        "hub_instances" => Ok(hub_instances(ctx)),
        "hub_set_focus" => hub_set_focus(ctx, &args),
        "hub_set_name" => hub_set_name(ctx, &args),
        "hub_file_owner" => Ok(hub_file_owner(ctx, &args)),
        "hub_send" => hub_send(ctx, &args),
        "hub_inbox" => Ok(hub_inbox(ctx)),
        "hub_spawn" => hub_spawn(ctx, &args),
        "hub_close" => hub_close(ctx, &args),
        "hub_remote_open" => hub_remote_open(ctx, &args),
        "hub_board" => hub_board(ctx, &args),
        "hub_docs" => hub_docs(ctx, &args),
        "hub_role" => hub_role(ctx, &args),
        // A claude whose tool list predates the Board.
        "hub_todo" => Err("hub_todo was replaced by the project's Board — use mcp__mulpex__hub_board.".into()),
        "hub_reply_broadcast" => hub_reply_broadcast(ctx, &args),
        "hub_question_edit" => hub_question_edit(ctx, &args),
        "hub_question_cancel" => hub_question_cancel(ctx, &args),
        "hub_terminal_open" => hub_terminal_open(ctx, &args),
        "hub_terminal_send" => hub_terminal_send(ctx, &args),
        "hub_terminal_read" => hub_terminal_read(ctx, &args),
        "hub_terminal_name" => hub_terminal_name(ctx, &args),
        "hub_terminal_close" => hub_terminal_close(ctx, &args),
        other => Err(format!("unknown tool: {other}")),
    }
}

// ---- tool implementations -------------------------------------------------

fn hub_instances(ctx: &Ctx) -> String {
    let holds = locks_by_holder(ctx);
    let reg = Registry::read_for(&ctx.state_dir);
    let project = my_project_name(ctx, &reg);
    let mine = reg.project_for_dir(&ctx.project_dir);
    let roles = crate::roles::read(&ctx.state_dir);
    let list: Vec<Value> = live_ids(ctx)
        .into_iter()
        .map(|id| {
            let mut e = json!({
                "id": id,
                // Every instance reported here carries the string you would put
                // in hub_send's `to`, so nothing has to be assembled by hand.
                "address": crate::addr(&ctx.state_dir, id),
                "agent": crate::agent_of(&ctx.state_dir, id).word(),
                "is_me": id == ctx.instance,
                "status": status_of(ctx, id),
                "task": task_of(ctx, id),
                // The sidebar label, from the registry the app publishes. Peers
                // agree on roles by name ("only Deployer deploys"), which is
                // unworkable while the name is invisible here.
                "name": local_name(mine, id).map(|i| i.name.clone()),
                "name_set_by": local_name(mine, id).map(|i| i.name_by.clone()),
                "holds": holds.get(&id).cloned().unwrap_or_default(),
            });
            // The saved job this instance holds, only when it holds one.
            if let Some(r) = roles.iter().find(|r| r.held && r.id == id) {
                e["role"] = json!({ "name": r.name, "about": r.desc, "dir": r.dir });
            }
            // A spawned child whose task has not been typed into it yet looks
            // EXACTLY like an idle one — `waiting` is what `status_of` reports
            // when the status file does not exist. Say which it is, or a spawner
            // has no way to tell "still starting" from "its task was lost".
            if let Some((state, note)) = delivery_of(ctx, id) {
                e["task_delivery"] = json!(state);
                e["task_delivery_note"] = json!(note);
            }
            // Only when known down: a missing mark is "not known deaf", and the
            // field is absent rather than claiming `up`.
            if crate::is_deaf(&ctx.state_dir, id) {
                e["listener"] = json!("down");
                e["listener_note"] = json!(
                    "its hub listener is down: a message to it is delivered but will not wake \
                     it until its next turn"
                );
            }
            e
        })
        .collect();
    let mut out = json!({
        "project": project,
        "your_address": format!("{project}#{}", ctx.instance),
        "instances": list,
        "your_unread_messages": unread_for(ctx, ctx.instance),
        // Terminals ride along here rather than needing their own list call —
        // seeing "there is a dev server running in term#4" is exactly the
        // context an instance wants at the same moment it asks who else is here.
        "terminals": terminal_list(ctx),
        // Other PROJECTS open in this Mulpex window. Empty in the single-project
        // case, so it costs nothing there; when it isn't, it is the only way an
        // instance can learn a cross-project address exists at all.
        "other_projects": other_projects(ctx, &reg),
    });
    add_empty_roles(&mut out, &roles, |id| crate::addr(&ctx.state_dir, id));
    out.to_string()
}

/// List the roles nobody is on, apart from the instances: they can be sent mail,
/// but nothing answers until the user starts them. Absent when there are none.
fn add_empty_roles(out: &mut Value, roles: &[crate::roles::RoleEntry], addr: impl Fn(usize) -> String) {
    let empty: Vec<Value> = roles
        .iter()
        .filter(|r| !r.held)
        .map(|r| json!({ "name": r.name, "about": r.desc, "address": addr(r.id) }))
        .collect();
    if !empty.is_empty() {
        out["empty_roles"] = json!(empty);
        out["empty_roles_note"] = json!(
            "nobody is on these saved jobs now: a message to one waits until the user starts it"
        );
    }
}

/// What a sender is told when a recipient is an empty role.
fn add_waits_note(out: &mut Value, waiting: Vec<String>) {
    if waiting.is_empty() {
        return;
    }
    out["waits_for_start"] = json!(waiting);
    out["waits_for_start_note"] = json!(format!(
        "Kept, not read yet: nobody is on {} now. The message waits until the user starts the \
         role, so don't wait on a reply; tell the user if it is urgent.",
        waiting.join(", ")
    ));
}

/// How an empty role reads in a reply: `the role "Deployer" (claude#7)`.
fn role_label(r: &crate::roles::RoleEntry, addr: &str) -> String {
    format!("the role \"{}\" ({addr})", r.name)
}

/// The registry row for instance `id` of my project, when it has a name.
fn local_name(mine: Option<&ProjectEntry>, id: usize) -> Option<&registry::InstanceEntry> {
    mine?.instances.iter().find(|i| i.id == id && i.name.is_some())
}

/// Resolve a `to` word that is not an address as an instance's sidebar name in
/// MY project: exact, trimmed, case-insensitive. `Ok(None)` when no live
/// instance has it, so the caller can report the address error it already has.
/// Several matches are refused outright — a role name that two rows carry is a
/// question for the sender, not something to guess at.
fn resolve_name(ctx: &Ctx, reg: &Registry, word: &str) -> Result<Option<usize>, String> {
    // A role's name is its own: no other row can take it, and it is reachable
    // with nobody on it.
    if let Some(role) = crate::roles::by_name(&ctx.state_dir, word) {
        return Ok(Some(role.id));
    }
    let want = word.trim().to_lowercase();
    let live = live_ids(ctx);
    let hits: Vec<usize> = reg
        .project_for_dir(&ctx.project_dir)
        .map(|p| {
            p.instances
                .iter()
                .filter(|i| live.contains(&i.id))
                .filter(|i| i.name.as_deref().is_some_and(|n| n.trim().to_lowercase() == want))
                .map(|i| i.id)
                .collect()
        })
        .unwrap_or_default();
    match hits.as_slice() {
        [] => Ok(None),
        [id] => Ok(Some(*id)),
        many => {
            let who: Vec<String> = many.iter().map(|id| crate::addr(&ctx.state_dir, *id)).collect();
            Err(format!(
                "\"{}\" is the sidebar name of {} instances ({}) — nothing was sent. Address \
                 the one you mean by number.",
                word.trim(),
                many.len(),
                who.join(", ")
            ))
        }
    }
}

/// `parse_address`, falling back to a sidebar name in my project. The address
/// grammar wins, so a name can never shadow "all", "3" or "claude#3".
fn parse_target(ctx: &Ctx, reg: &Registry, word: &str) -> Result<Address, String> {
    if word.trim().ends_with(crate::send::SCRIPT_SUFFIX.trim()) {
        return Err(format!(
            "\"{}\" is a script (`mulpex-helper send`), not an instance — it cannot receive hub \
             messages, so nothing was sent. Act on its message, or answer it wherever it came \
             from (e.g. Slack).",
            word.trim()
        ));
    }
    match registry::parse_address(word) {
        Ok(a) => Ok(a),
        Err(e) => match resolve_name(ctx, reg, word)? {
            Some(id) => Ok(Address::Local(id)),
            None => Err(format!("{e} No instance in this project has that sidebar name either.")),
        },
    }
}

/// Every open project except mine, with each one's live instances and the
/// address to reach them at. Terminals are absent by design — a terminal is not
/// a hub peer, and one in another project cannot be driven from here either.
fn other_projects(ctx: &Ctx, reg: &Registry) -> Vec<Value> {
    reg.projects
        .iter()
        .filter(|p| !p.is_dir(&ctx.project_dir))
        .map(|p| {
            let instances: Vec<Value> = p
                .instances
                .iter()
                .map(|i| {
                    let mut e = json!({
                        "id": i.id,
                        "address": p.address(i.id),
                        "agent": crate::agent_of(Path::new(&p.state_dir), i.id).word(),
                        "status": i.status,
                        "task": i.task,
                        "name": i.name,
                        "name_set_by": i.name_by,
                    });
                    if crate::is_deaf(Path::new(&p.state_dir), i.id) {
                        e["listener"] = json!("down");
                    }
                    e
                })
                .collect();
            let mut e = json!({ "project": p.name, "dir": p.dir, "instances": instances });
            add_empty_roles(&mut e, &crate::roles::read(Path::new(&p.state_dir)), |id| p.address(id));
            e
        })
        .collect()
}

/// What each terminal is *doing*, as the app last observed it: whether a
/// foreground command is running, and the shell's cwd. Written by the poll loop
/// (`state.rs::sync_terminal_meta`) because the helper is a separate process. A
/// terminal absent from this map is one whose state could not be read — the
/// fields are then omitted rather than guessed, so "not known" never arrives
/// disguised as "no".
fn terminal_meta(ctx: &Ctx, id: usize) -> Option<Value> {
    let raw = std::fs::read_to_string(terminals_dir(ctx).join("meta")).ok()?;
    let all: Value = serde_json::from_str(&raw).ok()?;
    all.get(id.to_string())?.clone().into()
}

/// Copy `command_running` / `cwd` into a reply, when they are known.
fn add_terminal_meta(ctx: &Ctx, id: usize, map: &mut serde_json::Map<String, Value>) {
    let Some(meta) = terminal_meta(ctx, id) else { return };
    for key in ["command_running", "cwd"] {
        if let Some(v) = meta.get(key) {
            map.insert(key.into(), v.clone());
        }
    }
}

/// The project's terminals, from the manifest Mulpex maintains, each with how
/// much output is waiting for *this* reader.
fn terminal_list(ctx: &Ctx) -> Vec<Value> {
    let Ok(index) = std::fs::read_to_string(ctx.state_dir.join("terminals").join("index")) else {
        return Vec::new();
    };
    index
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let id: usize = parts.next()?.trim().parse().ok()?;
            let state = parts.next().unwrap_or("running");
            let label = parts.next().unwrap_or("").trim();
            let unread = LogView::open(ctx, id)
                .map(|v| v.total.saturating_sub(cursor_of(ctx, id).unwrap_or(0)))
                .unwrap_or(0);
            let mut entry = json!({
                "id": id,
                "running": state == "running",
                "name": if label.is_empty() { Value::Null } else { json!(label) },
                "new_output_bytes": unread,
            });
            add_terminal_meta(ctx, id, entry.as_object_mut().unwrap());
            Some(entry)
        })
        .collect()
}

fn hub_set_focus(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let task = args
        .get("task")
        .and_then(|v| v.as_str())
        .ok_or("missing 'task'")?;
    let task = summarize(task);
    std::fs::write(ctx.tasks_dir.join(ctx.id_str()), &task)
        .map_err(|e| format!("could not save focus: {e}"))?;
    Ok(json!({ "ok": true, "task": task }).to_string())
}

/// Name this instance's own sidebar row. The label goes to Mulpex as a
/// `namereq/<id>` file which the poll loop turns into a real (persisted) rename,
/// exactly as if the user had pressed ⌘R.
///
/// **Fire-and-forget, unlike the terminal ops**, which wait for a `<token>.done`
/// reply: nothing here depends on the outcome, and blocking a turn on a cosmetic
/// rename would cost more than the answer is worth. The one case where the
/// request is *refused* — the user named this instance themselves, so their name
/// wins — is read from the registry up front so the reply can say so: a reply
/// of "renamed" to a refused request is how a silent lock went unnoticed.
///
/// The `named/<id>` flag is written **here**, by the caller, rather than by
/// Mulpex when it applies the rename: it records that this instance has had its
/// say, which is what stops `AUTO_NAME_NUDGE` re-asking every turn. That has to
/// stop on a refusal too, so it cannot be keyed off the rename landing.
fn hub_set_name(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let raw = args
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or("missing 'name'")?;
    // One line, capped — the same shape a ⌘R name or a spawned child's
    // task-derived label has, since all three land in the same sidebar row.
    let name = flatten_label(raw);
    if name.is_empty() {
        return Err("'name' is empty — give a short label for this instance.".to_string());
    }
    // A role carries its own name, and lends it to nobody.
    let roles = crate::roles::read(&ctx.state_dir);
    if let Some(mine) = roles.iter().find(|r| r.id == ctx.instance) {
        mark_named(ctx);
        return Ok(json!({
            "ok": false,
            "refused": true,
            "name": mine.name,
            "note": "Not renamed: you hold this role, and the row always carries the role's name.",
        })
        .to_string());
    }
    if let Some(r) = roles.iter().find(|r| r.name.to_lowercase() == name.to_lowercase()) {
        return Err(format!(
            "\"{}\" is the name of a role in this project ({}), so no other row can have it. Pick \
             another name.",
            r.name,
            crate::addr(&ctx.state_dir, r.id)
        ));
    }
    // The user's name wins, and the model should hear that rather than be told
    // the rename worked. The registry can lag a fresh ⌘R by a poll tick, so
    // the app's own check in `name_verdict` stays the authority; this only
    // keeps the reply honest.
    let reg = Registry::read_for(&ctx.state_dir);
    if let Some(row) = local_name(reg.project_for_dir(&ctx.project_dir), ctx.instance)
        .filter(|i| i.name_by.as_deref() == Some("user"))
    {
        mark_named(ctx);
        return Ok(json!({
            "ok": false,
            "refused": true,
            "name": row.name,
            "note": "Not renamed: the user named this instance themselves, and their name stays. \
                     Don't retry; if a different name is needed, ask the user to clear or change \
                     it (⌘R).",
        })
        .to_string());
    }
    // Keyed by instance id, so a second call supersedes a still-pending first
    // one instead of queueing a rename the model has already thought better of.
    let path = crate::name_request_path(&ctx.state_dir, ctx.instance);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&path, &name)
        .map_err(|e| format!("could not request the rename: {e}"))?;
    mark_named(ctx);
    Ok(json!({
        "ok": true,
        "name": name,
        "note": "Your sidebar row is renamed. If the user has named this instance themselves, \
                 their name stays.",
    })
    .to_string())
}

/// Record that this instance has named itself, so the hook stops nudging it to.
/// Mirrors the `armed/<id>` flag the hub listener's Monitor touches.
fn mark_named(ctx: &Ctx) {
    let path = crate::named_flag_path(&ctx.state_dir, ctx.instance);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, "");
}

fn hub_file_owner(ctx: &Ctx, args: &Value) -> String {
    let Some(raw) = args.get("path").and_then(|v| v.as_str()) else {
        return json!({ "error": "missing 'path'" }).to_string();
    };
    let Some(path) = canonical_target(ctx, raw) else {
        return json!({ "locked": false, "note": "could not resolve path" }).to_string();
    };
    let key = format!("{:016x}", fnv1a(path.to_string_lossy().as_bytes()));
    let lock_file = ctx.locks_dir.join(&key);
    match read_field(&lock_file, "instance").and_then(|s| s.parse::<usize>().ok()) {
        Some(holder) => json!({
            "locked": true,
            "holder": holder,
            "holder_is_me": holder == ctx.instance,
            "holder_task": task_of(ctx, holder),
            "path": path.display().to_string(),
        })
        .to_string(),
        None => json!({ "locked": false, "path": path.display().to_string() }).to_string(),
    }
}

fn hub_send(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let message = args
        .get("message")
        .and_then(|v| v.as_str())
        .ok_or("missing 'message'")?;
    // `to` may arrive as a number or a string ("2" / "claude#2" / "all" /
    // "central-one#3"), or as an array of those to reach a few instances at once.
    let to_raw = match args.get("to") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Array(arr)) => return send_many(ctx, arr, message),
        _ => {
            return Err("missing 'to' — an instance in this project (\"3\" or \"claude#3\"), one \
                        in another open project (\"central-one#3\"), a list of those \
                        ([\"3\", \"5\"]), or \"all\" to broadcast to this project."
                .into())
        }
    };

    let reg = Registry::read_for(&ctx.state_dir);
    match parse_target(ctx, &reg, &to_raw)? {
        Address::LocalAll => send_local(ctx, peer_ids(ctx), "all", message),
        Address::Local(id) => {
            // Refuse to "deliver" to an instance that isn't running: it has closed,
            // so the message would rot in an inbox no live instance reads (Mulpex
            // reaps a dead recipient's inbox). Tell the sender plainly instead of
            // faking success — this is what stops instances messaging a peer
            // that's gone.
            if id == ctx.instance && registry::parse_address(&to_raw).is_err() {
                return Err(format!(
                    "\"{to_raw}\" is your own sidebar name ({}) — nothing was sent.",
                    crate::addr(&ctx.state_dir, id)
                ));
            }
            if !can_receive(ctx, id) {
                return Err(format!(
                    "{} is not a running instance — it has closed, so it can't receive \
                     messages and nothing was sent. Call mcp__mulpex__hub_instances to see who is \
                     still active.",
                    crate::addr(&ctx.state_dir, id)
                ));
            }
            send_local(ctx, vec![id], &crate::addr(&ctx.state_dir, id), message)
        }
        Address::Foreign { qualifier, id } => send_foreign(ctx, &qualifier, id, message),
    }
}

/// Whether mail to `id` of my project will ever be read: it is running, or it is
/// a role that keeps its mail for its next holder.
fn can_receive(ctx: &Ctx, id: usize) -> bool {
    live_ids(ctx).contains(&id) || crate::roles::empty_with_id(&ctx.state_dir, id).is_some()
}

/// Deliver to instances in MY OWN project — the original path, unchanged: a JSON
/// file per recipient under `inbox/<id>/`, which their hub-listener Monitor sees.
fn send_local(
    ctx: &Ctx,
    recipients: Vec<usize>,
    to_label: &str,
    message: &str,
) -> Result<String, String> {
    if recipients.is_empty() {
        return Ok(json!({
            "ok": false,
            "note": "no other instances are running in this project right now",
        })
        .to_string());
    }
    let mut delivered = Vec::new();
    for to in recipients {
        let dir = ctx.inbox_dir.join(to.to_string());
        if std::fs::create_dir_all(&dir).is_err() {
            continue;
        }
        let body = json!({ "from": ctx.instance, "ts": now(), "body": message });
        if std::fs::write(dir.join(format!("{}.json", new_uuid())), body.to_string()).is_ok() {
            delivered.push(to);
        }
    }
    if !delivered.is_empty() {
        log_message(
            &ctx.state_dir.join("messages.log"),
            &crate::addr(&ctx.state_dir, ctx.instance),
            to_label,
            message,
        );
    }
    let deaf: Vec<String> = delivered
        .iter()
        .filter(|&&id| crate::is_deaf(&ctx.state_dir, id))
        .map(|&id| crate::addr(&ctx.state_dir, id))
        .collect();
    let waiting: Vec<String> = delivered
        .iter()
        .filter_map(|&id| crate::roles::empty_with_id(&ctx.state_dir, id))
        .map(|r| role_label(&r, &crate::addr(&ctx.state_dir, r.id)))
        .collect();
    let mut out = json!({ "ok": !delivered.is_empty(), "delivered_to": delivered });
    add_deaf_note(&mut out, deaf);
    add_waits_note(&mut out, waiting);
    Ok(out.to_string())
}

/// Tell a sender which recipients will NOT be woken by this message: their hub
/// listener has been down for a while (`crate::DEAF_DIR`, set by the app), so the
/// mail sits in the inbox until that instance's next turn — which, for an idle
/// one, means until the user next types to it. The message itself was delivered;
/// this is so an orchestrator does not wait on a reply that is not coming.
fn add_deaf_note(out: &mut Value, deaf: Vec<String>) {
    if deaf.is_empty() {
        return;
    }
    out["not_woken"] = json!(deaf);
    out["not_woken_note"] = json!(format!(
        "Delivered, but {} will NOT be woken by it: its hub listener is down, so it sees this \
         only on its next turn (if it is idle, that is when the user next types to it). Don't \
         wait on a reply from it; the user can see it marked 'deaf' in the sidebar.",
        deaf.join(", ")
    ));
}

/// One recipient of a list send, already resolved and known to be live.
struct ListTarget {
    /// The recipient's project directory. It decides how every OTHER recipient's
    /// address reads from where this one sits: `claude#3` to a neighbour,
    /// `warweb#3` to anyone else.
    dir: String,
    project: String,
    id: usize,
    local: bool,
    inbox: PathBuf,
    log: PathBuf,
}

impl ListTarget {
    /// This recipient's address as an instance in `from_dir` would write it.
    fn label_from(&self, from_dir: &str) -> String {
        if registry::same_dir(Path::new(&self.dir), Path::new(from_dir)) {
            // `<state_dir>/inbox/<id>` → the state dir, where `agents/` lives.
            match self.inbox.parent().and_then(Path::parent) {
                Some(sd) => crate::addr(sd, self.id),
                None => format!("claude#{}", self.id),
            }
        } else {
            format!("{}#{}", self.project, self.id)
        }
    }
}

/// `hub_send` with `to` as a list: reach a few instances without broadcasting
/// to everyone.
///
/// A malformed entry or an `"all"` aborts the whole call before anything is
/// written — those are mistakes, not news. A recipient that has closed is
/// different: the rest still get the message, and the reply's `skipped` names
/// who didn't and why. Each inbox file carries a `cc` list (the other
/// recipients, addressed from that recipient's side) so a receiver knows who
/// else is on it, and each project's `messages.log` gets ONE line naming them
/// all — `mark_unread` in the app treats a comma in `to` like `"all"`.
fn send_many(ctx: &Ctx, entries: &[Value], message: &str) -> Result<String, String> {
    const HELP: &str = "Give a list of instances, e.g. [\"3\", \"claude#5\", \"central-one#2\"].";
    if entries.is_empty() {
        return Err(format!("'to' is an empty list — name at least one instance. {HELP}"));
    }
    let reg = Registry::read_for(&ctx.state_dir);
    let live = live_ids(ctx);
    let my_name = my_project_name(ctx, &reg);
    let my_dir = ctx.project_dir.to_string_lossy().into_owned();

    let mut targets: Vec<ListTarget> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();
    for v in entries {
        let word = address_word(v)
            .ok_or_else(|| format!("'to' contains an entry that is not an address. {HELP}"))?;
        let (id, foreign) = match parse_target(ctx, &reg, &word)? {
            Address::LocalAll => {
                return Err(format!(
                    "\"all\" cannot go inside a list — nothing was sent. Pass to: \"all\" on its \
                     own to broadcast, or name only the instances it concerns. {HELP}"
                ))
            }
            Address::Local(id) => (id, None),
            Address::Foreign { qualifier, id } => match reg.resolve(&qualifier) {
                // My own project by name is a local send, as in `send_foreign`.
                Ok(t) if t.is_dir(&ctx.project_dir) => (id, None),
                Ok(t) => (id, Some(t)),
                Err(e) => {
                    skipped.push(json!({ "to": word, "reason": e }));
                    continue;
                }
            },
        };
        match foreign {
            None => {
                let reason = if id == ctx.instance {
                    Some("that is you".to_string())
                } else if !live.contains(&id)
                    && crate::roles::empty_with_id(&ctx.state_dir, id).is_none()
                {
                    Some(format!("{} is not a running instance — it has closed", crate::addr(&ctx.state_dir, id)))
                } else {
                    None
                };
                if let Some(reason) = reason {
                    skipped.push(json!({ "to": word, "reason": reason }));
                    continue;
                }
                if targets.iter().any(|t| t.local && t.id == id) {
                    continue;
                }
                targets.push(ListTarget {
                    dir: my_dir.clone(),
                    project: my_name.clone(),
                    id,
                    local: true,
                    inbox: ctx.inbox_dir.join(id.to_string()),
                    log: ctx.state_dir.join("messages.log"),
                });
            }
            Some(t) => {
                if !t.has_instance(id)
                    && crate::roles::empty_with_id(Path::new(&t.state_dir), id).is_none()
                {
                    skipped.push(json!({
                        "to": word,
                        "reason": format!("{} is not a running instance", t.address(id)),
                    }));
                    continue;
                }
                if targets.iter().any(|x| !x.local && x.dir == t.dir && x.id == id) {
                    continue;
                }
                targets.push(ListTarget {
                    dir: t.dir.clone(),
                    project: t.name.clone(),
                    id,
                    local: false,
                    inbox: t.inbox_dir(id),
                    log: t.messages_log(),
                });
            }
        }
    }

    if targets.is_empty() {
        let reasons: Vec<String> = skipped
            .iter()
            .filter_map(|s| s.get("reason").and_then(|r| r.as_str()).map(String::from))
            .collect();
        return Err(format!(
            "nothing was sent — no one in the list can receive it ({}). Call \
             mcp__mulpex__hub_instances to see who is still active.",
            reasons.join("; ")
        ));
    }

    let mut delivered: Vec<&ListTarget> = Vec::new();
    for (i, r) in targets.iter().enumerate() {
        let cc: Vec<String> = targets
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .map(|(_, t)| t.label_from(&r.dir))
            .collect();
        let mut payload = json!({ "from": ctx.instance, "ts": now(), "body": message });
        if !cc.is_empty() {
            payload["cc"] = json!(cc);
        }
        if !r.local {
            payload["from_project"] = json!(my_name);
            payload["from_project_dir"] = json!(my_dir);
        }
        let written = std::fs::create_dir_all(&r.inbox).is_ok()
            && std::fs::write(r.inbox.join(format!("{}.json", new_uuid())), payload.to_string())
                .is_ok();
        if written {
            delivered.push(r);
        } else {
            skipped.push(json!({
                "to": r.label_from(&my_dir),
                "reason": "could not write to its inbox",
            }));
        }
    }
    if delivered.is_empty() {
        return Err("nothing was sent — no recipient's inbox could be written.".into());
    }

    // One line per project's feed, each naming the recipients as that project
    // reads them.
    let me_here = crate::addr(&ctx.state_dir, ctx.instance);
    let me_there = format!("{my_name}#{}", ctx.instance);
    let to_from = |dir: &str| {
        delivered.iter().map(|t| t.label_from(dir)).collect::<Vec<_>>().join(", ")
    };
    log_message(&ctx.state_dir.join("messages.log"), &me_here, &to_from(&my_dir), message);
    let mut logged: Vec<&str> = Vec::new();
    for t in delivered.iter().filter(|t| !t.local) {
        if !logged.contains(&t.dir.as_str()) {
            logged.push(&t.dir);
            log_message(&t.log, &me_there, &to_from(&t.dir), message);
        }
    }

    let mut out = json!({
        "ok": true,
        "delivered_to": delivered.iter().map(|t| t.label_from(&my_dir)).collect::<Vec<_>>(),
    });
    if !skipped.is_empty() {
        out["skipped"] = json!(skipped);
    }
    let deaf: Vec<String> = delivered
        .iter()
        .filter(|t| {
            // `<state_dir>/inbox/<id>` → that project's state dir.
            t.inbox.parent().and_then(Path::parent).is_some_and(|sd| crate::is_deaf(sd, t.id))
        })
        .map(|t| t.label_from(&my_dir))
        .collect();
    add_deaf_note(&mut out, deaf);
    let waiting: Vec<String> = delivered
        .iter()
        .filter_map(|t| {
            let sd = t.inbox.parent().and_then(Path::parent)?;
            let role = crate::roles::empty_with_id(sd, t.id)?;
            Some(role_label(&role, &t.label_from(&my_dir)))
        })
        .collect();
    add_waits_note(&mut out, waiting);
    if delivered.iter().any(|t| !t.local) {
        out["note"] = json!(format!(
            "Some recipients are in another PROJECT — a different repository and working tree — \
             so they cannot see your files. Reply address for them: {me_there}."
        ));
    }
    Ok(out.to_string())
}

/// Deliver to an instance in ANOTHER open project.
///
/// The write goes straight into the target's own `inbox/<id>/`, which is what
/// makes this cheap: nothing downstream changes. Their 1 Hz listener Monitor sees
/// the new file and wakes them, the `PostToolUse` nudge and the blocking `Stop`
/// hook count it, and their project's amber tab badge picks it up — all paths
/// that already existed, because the message lands where a local one would.
///
/// The extra `from_project` / `from_project_dir` keys are what tell the recipient
/// (and `bounce_dead_inbox`) that the sender lives elsewhere. `take_inbox` reads
/// only `ts`/`body` and whatever `sender_label` decides, so the format tolerated
/// this without a reader change — the same way the remote-claude wake already
/// rides on a `from_terminal` key.
fn send_foreign(ctx: &Ctx, qualifier: &str, id: usize, message: &str) -> Result<String, String> {
    let reg = Registry::read_for(&ctx.state_dir);
    let target = reg.resolve(qualifier)?;

    // Naming my own project by name is simply a local send. Cheaper to honour
    // than to explain.
    if target.is_dir(&ctx.project_dir) {
        if !can_receive(ctx, id) {
            return Err(format!(
                "{} is not a running instance in this project ({}). Call \
                 mcp__mulpex__hub_instances to see who is still active.",
                crate::addr(&ctx.state_dir, id),
                target.name
            ));
        }
        return send_local(ctx, vec![id], &crate::addr(&ctx.state_dir, id), message);
    }

    let empty_role = crate::roles::empty_with_id(Path::new(&target.state_dir), id);
    if !target.has_instance(id) && empty_role.is_none() {
        let live: Vec<String> = target
            .instances
            .iter()
            .map(|i| target.address(i.id))
            .collect();
        return Err(format!(
            "{} is not a running instance — nothing was sent. {}",
            target.address(id),
            if live.is_empty() {
                format!("Project \"{}\" has no claude instances running.", target.name)
            } else {
                format!("Running there right now: {}.", live.join(", "))
            }
        ));
    }

    let dir = target.inbox_dir(id);
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("could not reach {}'s inbox: {e}", target.name))?;
    let me = my_address(ctx, &reg);
    let payload = json!({
        "from": ctx.instance,
        "from_project": my_project_name(ctx, &reg),
        "from_project_dir": ctx.project_dir.to_string_lossy(),
        "ts": now(),
        "body": message,
    });
    std::fs::write(
        dir.join(format!("{}.json", new_uuid())),
        payload.to_string(),
    )
    .map_err(|e| format!("could not deliver to {}: {e}", target.address(id)))?;

    // Both sides' feeds. Logging only where `hub_send` ran would leave the
    // recipient's unread badge climbing with nothing in its reader to explain it.
    let to_addr = target.address(id);
    log_message(&ctx.state_dir.join("messages.log"), &me, &to_addr, message);
    log_message(&target.messages_log(), &me, &to_addr, message);

    let mut out = json!({
        "ok": true,
        "delivered_to": [to_addr],
        "project": target.name,
        "note": format!(
            "Delivered to another PROJECT. They work in a different repository and working tree \
             ({}), so they cannot see your files. Reply address for them: {me}.",
            target.dir,
        ),
    });
    // `<state_dir>/inbox/<id>` → that project's state dir.
    let deaf = dir.parent().and_then(Path::parent).is_some_and(|sd| crate::is_deaf(sd, id));
    let waiting: Vec<String> = empty_role.iter().map(|r| role_label(r, &to_addr)).collect();
    add_deaf_note(&mut out, if deaf { vec![to_addr] } else { vec![] });
    add_waits_note(&mut out, waiting);
    Ok(out.to_string())
}

/// This project's name, as another project must qualify it. Falls back to the
/// directory basename so a send still works in the window before the poll loop
/// has published its first registry.
fn my_project_name(ctx: &Ctx, reg: &Registry) -> String {
    reg.project_for_dir(&ctx.project_dir)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| {
            ctx.project_dir
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| ctx.project_dir.display().to_string())
        })
}

/// How an instance in another project must address me.
fn my_address(ctx: &Ctx, reg: &Registry) -> String {
    format!("{}#{}", my_project_name(ctx, reg), ctx.instance)
}

/// Append a sent message to the persistent conversation log, TSV
/// `ts\tfrom\tto\tbody`, where `from` and `to` are *addresses* (`claude#2`,
/// `all`, `central-one#3`). The body's backslashes, tabs and newlines are escaped
/// so each message stays on one line (the UI decodes them). Unlike the inbox
/// files (deleted when the recipient reads them) this log persists, so Mulpex can
/// show the full conversation. One `write_all` under `O_APPEND` is atomic across
/// instances — and across projects, since a cross-project send appends to two
/// different logs.
/// How a message the app sends as itself (`"from_app": true`) is labelled, in
/// `hub_inbox` and in `messages.log`. `HUB_RULES` names it too.
pub const APP_SENDER: &str = "Mulpex";

pub fn log_message(log: &Path, from: &str, to: &str, body: &str) {
    let esc = body.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n");
    let line = format!("{}\t{}\t{}\t{}\n", now(), from, to, esc);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
    {
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
}

/// Answer an "Ask All Claudes" round: `broadcast/<bid>/<my id>.json`, which the
/// app's progress poll reads. Refused unless the app opened that round (its
/// `open` marker), so a guessed or stale id can't plant a reply. Written to a
/// temp name and renamed, so the app never reads half an answer.
fn hub_reply_broadcast(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let bid = args.get("id").and_then(|v| v.as_str()).ok_or("missing 'id'")?;
    let answer = args
        .get("answer")
        .and_then(|v| v.as_str())
        .ok_or("missing 'answer'")?;
    if answer.trim().is_empty() {
        return Err("'answer' is empty.".to_string());
    }
    let dir = crate::broadcast_dir(&ctx.state_dir, bid)
        .filter(|d| d.join("open").exists())
        .ok_or_else(|| {
            format!("No open broadcast '{bid}' — it was closed, replaced, or the id is wrong. Nothing to do.")
        })?;
    let me = ctx.instance;
    let body = json!({ "from": me, "ts": crate::hook::now(), "answer": answer }).to_string();
    let tmp = dir.join(format!(".{me}.json.tmp"));
    std::fs::write(&tmp, body)
        .and_then(|_| std::fs::rename(&tmp, dir.join(format!("{me}.json"))))
        .map_err(|e| format!("could not save the answer: {e}"))?;
    log_message(
        &ctx.state_dir.join("messages.log"),
        &crate::addr(&ctx.state_dir, me),
        APP_SENDER,
        answer,
    );
    Ok(json!({ "ok": true, "note": "Answer delivered to the user." }).to_string())
}

fn hub_inbox(ctx: &Ctx) -> String {
    let mut msgs = take_inbox(ctx, ctx.instance);
    msgs.sort_by_key(|m| m.0); // by ts
    let out: Vec<Value> = msgs
        .into_iter()
        .map(|(ts, from, body)| json!({ "from": from, "ts": ts, "message": body }))
        .collect();
    json!({ "messages": out }).to_string()
}

/// Queue new task-seeded instances for Mulpex to spawn. The MCP helper can't
/// create sessions itself (Mulpex owns the PTYs), so it drops a request file in
/// `state_dir/spawn/` and waits briefly for the poll loop to spawn them and write
/// back the assigned ids. If the response doesn't arrive in time the spawn is
/// still queued — the caller is told to discover the new instances via
/// `hub_instances`.
fn hub_spawn(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let tasks: Vec<String> = match args.get("tasks") {
        // Normal shape: an array of task strings, one per new instance.
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|t| t.as_str())
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect(),
        // Be forgiving if a single task arrives as a bare string.
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_string()],
        _ => {
            return Err("missing 'tasks' — provide an array of task strings, one per new \
                        instance to create."
                .into())
        }
    };
    if tasks.is_empty() {
        return Err("'tasks' is empty — provide at least one non-empty task string.".into());
    }
    if tasks.len() > MAX_SPAWN_PER_CALL {
        return Err(format!(
            "too many instances requested at once: {} (max {MAX_SPAWN_PER_CALL} per call). \
             Spawn in smaller batches — call hub_spawn again for the rest once these are under way.",
            tasks.len()
        ));
    }

    // Which agent the new instances run: as asked, else what the user set for the
    // workers of the role the spawner holds, else the spawner's own — its ROW's
    // kind (`agents/<id>`), not this helper's dialect, which is Claude for a
    // local coder too.
    let agent = match args.get("agent").and_then(|a| a.as_str()) {
        None => crate::roles::held_by(&ctx.state_dir, ctx.instance)
            .and_then(|r| crate::agent::Agent::parse(r.worker_agent.as_deref()?))
            .unwrap_or_else(|| crate::agent_of(&ctx.state_dir, ctx.instance)),
        Some(word) => crate::agent::Agent::parse(word).ok_or_else(|| {
            format!("unknown agent \"{word}\" — use \"claude\", \"codex\" or \"local\".")
        })?,
    };

    let spawn_dir = ctx.state_dir.join("spawn");
    std::fs::create_dir_all(&spawn_dir).map_err(|e| format!("could not queue spawn: {e}"))?;
    let token = new_uuid();
    let body = json!({ "from": ctx.instance, "ts": now(), "tasks": tasks, "agent": agent.word() });
    std::fs::write(spawn_dir.join(format!("{token}.json")), body.to_string())
        .map_err(|e| format!("could not queue spawn: {e}"))?;

    // Poll for the poll-loop's response (assigned ids). ~6s cap; the loop ticks
    // every 200ms and writes the `.done` file in the tick it processes the request.
    let done = spawn_dir.join(format!("{token}.done"));
    for _ in 0..60 {
        if let Ok(content) = std::fs::read_to_string(&done) {
            let _ = std::fs::remove_file(&done);
            // Children the app could not launch at all, and why (a local coder
            // with no connection or a down server).
            let errors: Vec<String> = serde_json::from_str::<Value>(&content)
                .ok()
                .and_then(|v| Some(v.get("errors")?.as_array()?.iter().filter_map(|e| e.as_str().map(str::to_string)).collect()))
                .unwrap_or_default();
            let ids: Vec<u64> = serde_json::from_str::<Value>(&content)
                .ok()
                .and_then(|v| {
                    Some(
                        v.get("ids")?
                            .as_array()?
                            .iter()
                            .filter_map(|n| n.as_u64())
                            .collect(),
                    )
                })
                .unwrap_or_default();
            // Creating the PROCESS is not delivering the TASK. The task is typed
            // into the child's TUI by a background thread once that TUI is ready,
            // which is seconds later on a good day and was measured at 90 s in the
            // field. Answering `ok: true` here — as this used to — told the caller
            // the assignment had landed at a moment when it provably had not, and
            // every signal it could check said the same thing a LOST task says.
            // So wait for the injector's own verdict before answering.
            if ids.is_empty() && !errors.is_empty() {
                return Err(format!("no instance was started: {}", errors.join("; ")));
            }
            let d = await_delivery(ctx, &ids);
            let (delivered, pending, failed, mangled) = (d.done, d.pending, d.failed, d.mangled);
            let ok = !ids.is_empty()
                && errors.is_empty()
                && failed.is_empty()
                && pending.is_empty()
                && mangled.is_empty();
            let note = if !errors.is_empty() {
                format!(
                    "WARNING — only some instances started ({ids:?}); the rest could not be \
                     launched: {}. Their tasks were not assigned to anyone.",
                    errors.join("; ")
                )
            } else if ok {
                "Their tasks have been delivered — each instance was verified to have received \
                 the exact task you wrote — and they are working on them. They will hub_send \
                 their results back to you when done."
                    .to_string()
            } else if !mangled.is_empty() {
                format!(
                    "WARNING — these instances ARE working, but NOT on the task you wrote: \
                     {mangled:?}. The prompt each one received does not match what Mulpex sent, \
                     so the brief was truncated or altered in transit. Do not wait for their \
                     results: send each the full task with hub_send, and tell the user Mulpex \
                     mangled a spawn task — that is a bug worth reporting, not a normal outcome."
                )
            } else if !failed.is_empty() {
                format!(
                    "WARNING — these instances exist but NEVER received their task: {failed:?}. \
                     Delivery was attempted and could not be confirmed. Send each of them its \
                     task yourself with hub_send; do NOT assume they are working."
                )
            } else {
                format!(
                    "These instances exist but their tasks have not been typed into them yet \
                     (still starting): {pending:?}. This is not a failure — check \
                     hub_instances, whose `task_delivery` field says which of `pending` / \
                     `failed` each one is in. Do not re-send unless it reports `failed`."
                )
            };
            return Ok(json!({
                "ok": ok,
                "spawned_instances": ids,
                "tasks_delivered": delivered,
                "tasks_not_delivered_yet": pending,
                "tasks_never_delivered": failed,
                "tasks_delivered_mangled": mangled,
                "note": note,
            })
            .to_string());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // The poll loop never answered. The instances may well be coming, but nothing
    // here has seen one — so this cannot claim success.
    Ok(json!({
        "ok": false,
        "note": "Spawn requested, but Mulpex did not confirm it within the wait window, so \
                 neither the instance ids nor their tasks are confirmed. Call hub_instances in a \
                 moment: any instance that appeared carries a `task_delivery` field saying \
                 whether its task actually reached it."
    })
    .to_string())
}

/// How long `hub_spawn` will wait for the tasks it queued to actually be typed
/// into the new instances. Delivery normally takes a couple of seconds; the
/// injector's own worst case is longer than this (`pty::READY_TIMEOUT` plus its
/// retries), which is exactly why an unresolved wait is reported as `pending`
/// rather than being silently rounded up to success.
const SPAWN_DELIVERY_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Poll the injector's on-disk verdict for each new instance until every one has
/// resolved or the wait runs out. Returns (delivered, still-pending, failed).
fn await_delivery(ctx: &Ctx, ids: &[u64]) -> Delivery {
    let deadline = std::time::Instant::now() + SPAWN_DELIVERY_WAIT;
    loop {
        let mut d = Delivery::default();
        for &id in ids {
            match delivery_of(ctx, id as usize) {
                None => d.done.push(id),
                Some(("failed", _)) => d.failed.push(id),
                // A mangled brief is a TERMINAL verdict, not a slow one. Rolling it
                // into `pending` would make the worst case — an instance confidently
                // working on the wrong task — read as the most benign one.
                Some(("partial", _)) => d.mangled.push(id),
                Some(_) => d.pending.push(id),
            }
        }
        if d.pending.is_empty() || std::time::Instant::now() >= deadline {
            return d;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// How each spawned instance's task actually landed. Four outcomes, because
/// "started" and "started on what we sent" are different questions and collapsing
/// them is the whole history of this bug.
#[derive(Default, Debug, PartialEq, Eq)]
struct Delivery {
    done: Vec<u64>,
    pending: Vec<u64>,
    failed: Vec<u64>,
    mangled: Vec<u64>,
}

/// Close instances in this project — the inverse of `hub_spawn`. Mulpex owns the
/// PTYs, so this rides the same request queue `hub_terminal_close` uses and the
/// app decides who may actually be closed.
///
/// **The two halves of the refusal live on different sides on purpose.** Whether
/// a target is open, is a claude rather than a terminal, and is mid-turn are all
/// questions about Mulpex's own session list, so they are answered there against
/// live state and come back as a per-id `refused` entry. What is answered *here*
/// is only what this process alone knows or what is a caller error — a malformed
/// address, a cross-project one, `"all"`, and closing yourself. Those abort the
/// whole call rather than being reported per id: nothing was closed, and the fix
/// is to write a different argument.
///
/// **Self-close is deferred, never immediate.** Killing the caller inside the
/// call means it never returns — the instance is gone before it can say what it
/// did. So naming yourself only writes `closeself/<id>` = `pending`; `hook::stop`
/// turns it `ready` when this turn really ends idle, and the app's poll loop then
/// closes the row (`Core::process_self_closes`). Written here, not by the app,
/// because no live state can refuse it: the caller is by definition alive and
/// mid-turn, which is exactly what the busy check would reject.
fn hub_close(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let CloseTargets { ids, close_self } = close_targets(ctx, args)?;
    let force = args
        .get("force")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    // Scheduled only once the rest of the call has succeeded (below), so a call
    // that returns an error never leaves a close pending behind it.
    let schedule_self = || -> Result<(), String> {
        let path = crate::closeself_path(&ctx.state_dir, ctx.instance);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(&path, "pending").map_err(|e| format!("could not schedule closing yourself: {e}"))
    };
    const SELF_NOTE: &str = "You will be closed when this turn ends — your row goes away, \
        your locks release and unread mail bounces back to its senders. Nothing else happens \
        mid-turn, so finish what you are doing: hub_send any report first, then end your reply. \
        Mulpex keeps your pane on screen for 5 seconds after the turn ends, with a countdown, \
        so the user can read your last reply (and may press Keep open to stop the close) — \
        so make that reply short and to the point.";
    if ids.is_empty() {
        schedule_self()?;
        return Ok(json!({
            "ok": true,
            "closed": [],
            "closing_self": true,
            "note": SELF_NOTE,
        })
        .to_string());
    }
    let reply = app_request(
        ctx,
        json!({ "op": "close_instance", "from": ctx.instance, "ids": ids, "force": force }),
    )?;

    let closed: Vec<u64> = reply
        .get("closed")
        .and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|n| n.as_u64()).collect())
        .unwrap_or_default();
    // Busy claudes the app did not close but will once their turn ends. The app
    // also lists them in `refused` (with a reason that says so), so a helper
    // older than this field still tells the caller the truth; filtered out here.
    let scheduled: Vec<u64> = reply
        .get("scheduled")
        .and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|n| n.as_u64()).collect())
        .unwrap_or_default();
    let refused: Vec<Value> = reply
        .get("refused")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| !r.get("id").and_then(|x| x.as_u64()).is_some_and(|id| scheduled.contains(&id)))
        .collect();

    // Nothing closed is a failed call, not a partial success — the caller asked
    // for rows to go away and none did. (Unless one of them was itself, or a
    // busy row, both now scheduled.)
    if closed.is_empty() && scheduled.is_empty() && !close_self {
        let why = refused
            .iter()
            .filter_map(|r| r.get("reason").and_then(|x| x.as_str()))
            .collect::<Vec<_>>()
            .join(" ");
        return Err(if why.is_empty() {
            "nothing was closed.".to_string()
        } else {
            format!("nothing was closed. {why}")
        });
    }

    let mut note = if closed.is_empty() {
        String::new()
    } else if refused.is_empty() {
        "Closed. Their rows are gone, their file locks are released, and any mail they had not \
         read has been bounced back to whoever sent it."
            .to_string()
    } else {
        format!(
            "Closed {} of {}. The rest are listed in `refused` with the reason for each.",
            closed.len(),
            closed.len() + scheduled.len() + refused.len()
        )
    };
    if !scheduled.is_empty() {
        let who = scheduled.iter().map(|&id| crate::addr(&ctx.state_dir, id as usize)).collect::<Vec<_>>().join(", ");
        note = format!(
            "{note} {who} {} mid-turn, so {} scheduled instead: Mulpex closes {} by itself once \
             {} current turn ends, after a 5-second countdown (the user may keep it open). \
             Nothing more to do — don't poll for it or call hub_close again.",
            if scheduled.len() == 1 { "is" } else { "are" },
            if scheduled.len() == 1 { "its close is" } else { "their closes are" },
            if scheduled.len() == 1 { "it" } else { "them" },
            if scheduled.len() == 1 { "its" } else { "their" },
        )
        .trim_start()
        .to_string();
        if closed.is_empty() && !refused.is_empty() {
            note.push_str(" The rest are listed in `refused` with the reason for each.");
        }
    }
    if close_self {
        schedule_self()?;
    }
    let note = if close_self { format!("{note} {SELF_NOTE}").trim_start().to_string() } else { note };
    let mut out = json!({
        "ok": refused.is_empty(),
        "closed": closed,
        "refused": refused,
        "note": note,
    });
    if !scheduled.is_empty() {
        out["scheduled"] = json!(scheduled);
    }
    if close_self {
        out["closing_self"] = json!(true);
    }
    Ok(out.to_string())
}

/// `hub_board` — forwarded whole to the app, which owns the board (`board.rs`
/// in the app) and validates the call; `from` is always this instance, so
/// every change is stamped with who made it.
/// `hub_question_edit`: the helper rewrites the card itself (`questions.rs`);
/// the app's poll loop sees the bumped `rev`.
fn hub_question_edit(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let id = question_id(args)?;
    let questions = args.get("questions").cloned().ok_or("missing `questions`")?;
    let card = crate::questions::edit(&ctx.state_dir, ctx.instance, &id, questions)?;
    Ok(json!({ "ok": true, "id": card.qid, "rev": card.rev }).to_string())
}

fn hub_question_cancel(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let id = question_id(args)?;
    crate::questions::cancel(&ctx.state_dir, ctx.instance, &id)?;
    Ok(json!({ "ok": true, "id": id, "cancelled": true }).to_string())
}

fn question_id(args: &Value) -> Result<String, String> {
    let id = args.get("id").and_then(Value::as_str).map(str::trim).unwrap_or("");
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("missing or bad `id` (e.g. \"q7\")".into());
    }
    Ok(id.to_string())
}

fn hub_board(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let action = args.get("action").and_then(|x| x.as_str()).unwrap_or("");
    if action.is_empty() {
        return Err("missing `action` (list, add, update, move, comment, archive, columns, watch, unwatch)".into());
    }
    let mut body = args.clone();
    let obj = body.as_object_mut().ok_or("arguments must be an object")?;
    obj.insert("op".into(), json!("board"));
    obj.insert("from".into(), json!(ctx.instance));
    let reply = app_request(ctx, body)?;
    // `list` answers a board, every other action only what it did.
    let mut out = json!({});
    if let Some(board) = reply.get("board") {
        out["board"] = board.clone();
    }
    if let Some(note) = reply.get("note").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
        out["done"] = json!(note);
    }
    Ok(out.to_string())
}

/// `hub_role`: the app owns the roles; this only forwards as the caller.
fn hub_role(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let action = args.get("action").and_then(|x| x.as_str()).unwrap_or("");
    if !matches!(action, "list" | "draft" | "submit" | "handover_ready") {
        return Err("`action` must be list, draft, submit or handover_ready".into());
    }
    let mut body = args.clone();
    let obj = body.as_object_mut().ok_or("arguments must be an object")?;
    obj.insert("op".into(), json!("role"));
    obj.insert("from".into(), json!(ctx.instance));
    let mut reply = app_request(ctx, body)?;
    if let Some(o) = reply.as_object_mut() {
        o.remove("ok");
    }
    Ok(reply.to_string())
}

/// `hub_docs`: the app keeps the list and talks to the service, so a page an
/// instance makes is on the user's list before the instance has its link.
fn hub_docs(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let action = args.get("action").and_then(|x| x.as_str()).unwrap_or("");
    let timeout = match action {
        "list" => TERM_REQ_TIMEOUT_MS,
        "create" | "add" => DOCS_REQ_TIMEOUT_MS,
        _ => return Err("`action` must be list, create or add".into()),
    };
    let mut body = args.clone();
    let obj = body.as_object_mut().ok_or("arguments must be an object")?;
    obj.insert("op".into(), json!("docs"));
    obj.insert("from".into(), json!(ctx.instance));
    let mut reply = app_request_within(ctx, body, timeout)?;
    if let Some(o) = reply.as_object_mut() {
        o.remove("ok");
    }
    Ok(reply.to_string())
}

/// Resolve `hub_close`'s `to` into the local ids to ask Mulpex about, or the one
/// error that aborts the whole call.
///
/// Pure, so the refusals above can be tested without a Mulpex on the other end —
/// which matters, because every one of them exists to make sure nothing is queued
/// at all. A request file written on the way to a refusal would be applied later
/// by a poll loop that never sees any of this reasoning.
fn close_targets(ctx: &Ctx, args: &Value) -> Result<CloseTargets, String> {
    const HELP: &str = "Give an instance in THIS project: \"40\", \"claude#40\", or an array of \
                        either.";
    let raw: Vec<String> = match args.get("to") {
        Some(Value::Array(arr)) => {
            let mut out = Vec::new();
            for v in arr {
                out.push(address_word(v).ok_or_else(|| {
                    format!("'to' contains an entry that is not an address. {HELP}")
                })?);
            }
            out
        }
        Some(v) => vec![
            address_word(v).ok_or_else(|| format!("'to' is not an address. {HELP}"))?
        ],
        None => return Err(format!("missing 'to' — who to close. {HELP}")),
    };
    if raw.is_empty() {
        return Err(format!("'to' is empty — name at least one instance. {HELP}"));
    }

    let mut ids: Vec<usize> = Vec::new();
    let mut close_self = false;
    for one in &raw {
        if matches!(one.to_ascii_lowercase().as_str(), "self" | "me" | "myself") {
            close_self = true;
            continue;
        }
        match registry::parse_address(one)? {
            Address::LocalAll => {
                return Err(
                    "\"all\" is not accepted by hub_close — closing every instance at once is not \
                     something to spell in one word. Name the instances you mean, e.g. \
                     to: [\"40\", \"41\"]."
                        .into(),
                )
            }
            Address::Foreign { qualifier, id } => {
                return Err(format!(
                    "{qualifier}#{id} is in ANOTHER project, and hub_close is project-local — an \
                     instance must not be able to close rows in a project it cannot see. Ask an \
                     instance over there to close it, with hub_send."
                ))
            }
            // Yourself: not asked of the app now — `hub_close` defers it to the
            // end of this turn (`CLOSESELF_DIR`).
            Address::Local(id) if id == ctx.instance => close_self = true,
            // Dedup: "40" and "claude#40" are one row, and asking Mulpex to close
            // it twice would report the second attempt as "no claude#40 is open".
            Address::Local(id) => {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
    }
    Ok(CloseTargets { ids, close_self })
}

/// What `hub_close`'s `to` resolved to: other rows to ask Mulpex about now, and
/// whether the caller named itself (closed when its turn ends).
#[derive(Debug, PartialEq)]
struct CloseTargets {
    ids: Vec<usize>,
    close_self: bool,
}

/// One `to` entry as text. A model writes an instance number as a JSON number as
/// often as a string, and both mean the same row.
fn address_word(v: &Value) -> Option<String> {
    match v {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    }
}

// ---- terminals ------------------------------------------------------------
//
// Mulpex owns the PTYs, so creating a terminal or typing into one is a file
// handshake through the poll loop, exactly like `hub_spawn`. *Reading* one is
// not: the app writes each terminal's transcript to a file, which this process
// reads directly. That asymmetry is deliberate — it's what makes "read its
// output at any time" cheap enough to poll.

/// How long to wait for the poll loop to acknowledge a terminal request. The
/// loop ticks every 200 ms and these ops are all O(1) for it, so this is a
/// generous ceiling rather than an expected wait.
const TERM_REQ_TIMEOUT_MS: u64 = 5_000;

/// `hub_docs` `create`/`add` wait on a web request the app makes (it gives up
/// after 20 s, `docs.rs`).
const DOCS_REQ_TIMEOUT_MS: u64 = 30_000;

/// Ceiling on `hub_terminal_read`'s blocking wait. Claude Code's own per-tool
/// MCP timeout is on the order of a minute, so staying well inside it keeps a
/// long wait from surfacing as a tool failure.
const MAX_WAIT_MS: u64 = 30_000;

/// Default cap on how many lines one read returns.
const DEFAULT_READ_LINES: usize = 200;

/// Cap on a sidebar label derived from a command — a seeded script is sent to
/// the shell in full, but only its first line's worth belongs on a row.
const LABEL_MAX_CHARS: usize = 48;

/// Marks the end of a tracked command. `hub_terminal_send` appends a `printf` of
/// this form so a read can report completion and the exit code, instead of the
/// model having to guess from a lull in output — a linking build can be silent
/// for a minute mid-run.
const DONE_PREFIX: &str = "__MPX_DONE_";

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn terminals_dir(ctx: &Ctx) -> PathBuf {
    ctx.state_dir.join("terminals")
}

fn cursor_path(ctx: &Ctx, id: usize) -> PathBuf {
    terminals_dir(ctx)
        .join("cursors")
        .join(format!("{}.{}", id, ctx.instance))
}

fn mark_path(ctx: &Ctx, id: usize) -> PathBuf {
    terminals_dir(ctx).join(format!("{id}.mark"))
}

/// This instance's saved read position in terminal `id`, if it has read before.
/// A reader's cursor file is three lines: the log offset it has consumed, a
/// fingerprint of the screen it last saw (see `screen_mark_of`), and the
/// timestamp of the newest frame it has been shown (see `frame_mark_of`). Later
/// lines are absent for a reader last written by an older build.
fn cursor_of(ctx: &Ctx, id: usize) -> Option<u64> {
    std::fs::read_to_string(cursor_path(ctx, id))
        .ok()?
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
}

/// The fingerprint of the screen this reader saw last time. `None` means it has
/// never read this terminal — which is NOT the same as "the screen was empty",
/// and the two produce different answers for `screen_changed`.
fn screen_mark_of(ctx: &Ctx, id: usize) -> Option<u64> {
    std::fs::read_to_string(cursor_path(ctx, id))
        .ok()?
        .lines()
        .nth(1)?
        .trim()
        .parse()
        .ok()
}

/// `screen_mark: None` writes the offset alone, leaving this reader with no
/// remembered screen — which is what "you have never looked at this terminal"
/// means, and what the two seeding call sites want.
/// The newest frame timestamp this reader has been shown, so a later read can
/// hand it only what has happened since. Frames have no byte offsets to key off
/// — they are whole snapshots — so time is the cursor.
fn frame_mark_of(ctx: &Ctx, id: usize) -> Option<u64> {
    std::fs::read_to_string(cursor_path(ctx, id))
        .ok()?
        .lines()
        .nth(2)?
        .trim()
        .parse()
        .ok()
}

fn set_cursor(ctx: &Ctx, id: usize, at: u64, screen_mark: Option<u64>, frame_mark: Option<u64>) {
    let path = cursor_path(ctx, id);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut body = at.to_string();
    if let Some(m) = screen_mark {
        body.push_str(&format!("\n{m}"));
        if let Some(f) = frame_mark {
            body.push_str(&format!("\n{f}"));
        }
    }
    let _ = std::fs::write(path, body);
}

/// One stored snapshot of a full-screen program's screen.
struct Frame {
    at_ms: u64,
    text: String,
}

/// Default number of frames handed back unasked, when the log is blind and they
/// are the only history there is. Small on purpose: an ordinary read should not
/// turn into a wall of screens.
const AUTO_FRAMES: usize = 3;
/// Default for an explicit `full: true`, where the caller has asked for the
/// whole retained history.
const FULL_FRAMES: usize = 20;

/// Parse the frame log. Records are length-prefixed (`--- MPXF <ms> <len>\n` then
/// exactly `<len>` bytes), and are walked from the start rather than found by
/// searching for the marker — the marker is plain text and a full-screen program
/// can draw it. A malformed tail ends the walk instead of poisoning the read.
fn read_frames(ctx: &Ctx, id: usize) -> Vec<Frame> {
    let Ok(raw) = std::fs::read_to_string(terminals_dir(ctx).join(format!("{id}.frames"))) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut rest = raw.as_str();
    while let Some(nl) = rest.find('\n') {
        let header = &rest[..nl];
        let mut parts = header.rsplit(' ');
        let (Some(len), Some(at)) = (parts.next(), parts.next()) else {
            break;
        };
        let (Ok(len), Ok(at_ms)) = (len.parse::<usize>(), at.parse::<u64>()) else {
            break;
        };
        let body = &rest[nl + 1..];
        if body.len() < len || !body.is_char_boundary(len) {
            break;
        }
        out.push(Frame { at_ms, text: body[..len].to_string() });
        rest = &body[len..];
    }
    out
}

/// FNV-1a over the screen text. Hand-rolled rather than `DefaultHasher` because
/// this value is written to disk by one process and compared by another: it has
/// to mean the same thing in both, and `DefaultHasher`'s algorithm is explicitly
/// not guaranteed stable. Collisions cost a missed `screen_changed`, never a
/// wrong read.
fn screen_fingerprint(screen: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in screen.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// A consistent view of one terminal's transcript.
struct LogView {
    /// Logical offset of the first byte of `data`.
    base: u64,
    /// Logical offset one past the last byte — i.e. everything ever written.
    total: u64,
    data: String,
    idle_ms: u64,
    running: bool,
}

impl LogView {
    /// Read the log, retrying if a trim moved the data mid-read.
    ///
    /// The writer rewrites the header last, so a `base` that is the same before
    /// and after means the bytes in between belong to the offsets we think they
    /// do. Without this check a trim landing mid-read would silently return the
    /// wrong window of text — not an error, just a wrong answer.
    fn open(ctx: &Ctx, id: usize) -> Option<Self> {
        let path = terminals_dir(ctx).join(format!("{id}.log"));
        for _ in 0..4 {
            let before = termlog::parse_header(&read_prefix(&path, termlog::HEADER_LEN)?)?;
            let raw = std::fs::read(&path).ok()?;
            let after = termlog::parse_header(&read_prefix(&path, termlog::HEADER_LEN)?)?;
            if before.base != after.base || raw.len() < termlog::HEADER_LEN {
                continue;
            }
            let data = String::from_utf8_lossy(&raw[termlog::HEADER_LEN..]).into_owned();
            let total = before.base + (raw.len() - termlog::HEADER_LEN) as u64;
            return Some(Self {
                base: before.base,
                total,
                data,
                idle_ms: now_ms().saturating_sub(after.last_out_ms),
                running: !after.exited,
            });
        }
        None
    }
}

fn read_prefix(path: &Path, n: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; n];
    f.read_exact(&mut buf).ok()?;
    Some(buf)
}

/// Post a request to Mulpex's poll loop and wait for its reply.
///
/// The directory is still called `termreq` because terminals were the first thing
/// to need it; it is the general "ask the app to do something to a row" channel,
/// and `hub_close` rides it too. The name is a wire format shared with a second
/// process (and a third — the `mpx` daemon reads the same dir), so it is left
/// alone rather than renamed for tidiness.
fn app_request(ctx: &Ctx, body: Value) -> Result<Value, String> {
    app_request_within(ctx, body, TERM_REQ_TIMEOUT_MS)
}

fn app_request_within(ctx: &Ctx, body: Value, timeout_ms: u64) -> Result<Value, String> {
    let dir = ctx.state_dir.join("termreq");
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not reach Mulpex: {e}"))?;
    // The stamp leads the name so the poll loop's plain filename sort is time
    // order — two sends from one instance must arrive in the order they were
    // made (`cd somewhere` then `make` is not the same as the reverse).
    let token = format!(
        "{:020}-{}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_micros())
            .unwrap_or(0),
        ctx.instance,
        new_uuid()
    );
    std::fs::write(dir.join(format!("{token}.json")), body.to_string())
        .map_err(|e| format!("could not reach Mulpex: {e}"))?;

    let done = dir.join(format!("{token}.done"));
    let deadline = now_ms() + timeout_ms;
    while now_ms() < deadline {
        if let Ok(content) = std::fs::read_to_string(&done) {
            let _ = std::fs::remove_file(&done);
            let v: Value = serde_json::from_str(&content)
                .map_err(|_| "Mulpex sent an unreadable reply".to_string())?;
            if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
                return Ok(v);
            }
            return Err(v
                .get("error")
                .and_then(|x| x.as_str())
                .unwrap_or("the request failed")
                .to_string());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Err("Mulpex did not respond — it may be shutting down.".to_string())
}

/// How long `hub_remote_open` will wait for the remote's TUI to appear before
/// handing the caller back an un-seeded terminal.
///
/// A cold `claude` over ssh took ~5 s in the reference capture; 30 s is the same
/// ceiling `hub_terminal_read`'s wait uses, chosen for the same reason (Claude
/// Code's own per-tool timeout). Timing out is not a failure — the terminal is
/// open and the caller is told to send the task itself.
const REMOTE_READY_TIMEOUT_MS: u64 = 30_000;

/// Open a terminal, ssh somewhere, and start a `claude` there that knows how to
/// call back.
///
/// The launch is the *only* moment the peer rules can be attached — they ride in
/// on `--append-system-prompt`, which is re-sent with every request and so
/// survives both a long conversation and compaction. There is deliberately no
/// way to adopt a remote claude someone started by hand: rules delivered as a
/// typed message would drift out of context, which is the failure this design
/// exists to avoid.
fn hub_remote_open(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let ssh_target = args
        .get("ssh_target")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cwd = args
        .get("cwd")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let task = args
        .get("task")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let existing = args
        .get("terminal_id")
        .and_then(|x| x.as_u64())
        .map(|n| n as usize);
    if existing.is_none() && ssh_target.is_none() {
        return Err("missing 'ssh_target' — e.g. \"root@10.0.0.5\" or an ~/.ssh/config alias. \
                    (It is only optional when you pass 'terminal_id' for a terminal that is \
                    already logged in to the remote machine.)"
            .into());
    }

    if let Some(t) = task {
        if t.chars().count() > remote::MAX_REMOTE_TASK_CHARS {
            return Err(format!(
                "task is too long for a remote launch: {} characters (max {}). It goes on the \
                 remote `claude`'s command line, and past this it stops fitting reliably. \
                 Refusing rather than sending part of it. Open the remote with a SHORT task \
                 (e.g. \"await your brief before starting\") and send the full text with \
                 hub_terminal_send once it is up.",
                t.chars().count(),
                remote::MAX_REMOTE_TASK_CHARS,
            ));
        }
    }

    // The remote's agent: Claude unless asked — the far box is someone else's,
    // and claude is what every remote had before Codex existed.
    let agent = match args.get("agent").and_then(|a| a.as_str()) {
        None => crate::agent::Agent::Claude,
        Some(word) => match crate::agent::Agent::parse(word) {
            Some(crate::agent::Agent::Local) | None => {
                return Err(format!("unknown agent \"{word}\" — use \"claude\" or \"codex\"."))
            }
            Some(a) => a,
        },
    };
    let token = remote::new_token(ctx.instance, now_ms());
    let rules_b64 = remote::rules_b64_for(agent, &token);
    // The task goes on the remote claude's command line, not into its TUI. See
    // `remote::remote_launch_command` for the measurement that forced this.
    let task_b64 = task.map(|t| remote::b64(t.as_bytes()));
    let task_b64 = task_b64.as_deref();
    // With an ssh target, this terminal is on THIS machine and has to travel;
    // without one, the caller is telling us the terminal is already on the far
    // side, so only the `claude` half is launched. Both attach the rules at
    // launch, which is the only thing that actually matters.
    let command = match ssh_target {
        Some(target) => remote::ssh_command_for(agent, target, cwd, &rules_b64, task_b64),
        // No ssh hop means this terminal is the user's own remote session, so
        // the launch must NOT exec: their shell has to survive the claude.
        None => remote::remote_launch_command_for(agent, cwd, &rules_b64, false, task_b64),
    };

    // The command carries NO completion marker. `; printf …` marks the end of a
    // shell command, and this "command" is an interactive session that ends only
    // when the remote claude quits — tracking it would report completion at
    // exactly the wrong moment.
    let id = match existing {
        Some(id) => {
            launch_into_existing(ctx, id, &command)?;
            id
        }
        None => {
            let reply = app_request(
                ctx,
                json!({
                    "op": "open",
                    "from": ctx.instance,
                    "seed": command,
                    "label": format!("ssh {}", ssh_target.unwrap_or_default()),
                }),
            )?;
            let id = reply
                .get("id")
                .and_then(|x| x.as_u64())
                .ok_or("Mulpex did not report the new terminal's id")? as usize;
            // A terminal you opened is one whose entire life you should see.
            // A terminal the USER opened already has a history that is theirs,
            // so its cursor is left where it is.
            set_cursor(ctx, id, 0, None, None);
            id
        }
    };

    remote::RemoteMeta {
        token: token.clone(),
        ssh_target: ssh_target.unwrap_or_default().to_string(),
        opener: ctx.instance,
    }
    .write(&ctx.state_dir, id)
    .and_then(|()| remote::write_agent(&ctx.state_dir, id, agent))
    .map_err(|e| format!("could not record the remote terminal: {e}"))?;

    clear_mark(ctx, id);

    // Nothing has to be typed: the task is already on the remote claude's command
    // line, so it is submitted the moment that process starts. What is left to
    // find out is whether it started AT ALL — ssh can be asking for a password, a
    // host key or a passphrase, the directory can be wrong, `claude` can be
    // missing. So wait for evidence of a running claude and report that, no more.
    //
    // Note the honest ceiling on what can be claimed here. A locally spawned child
    // verifies its own delivery through Mulpex's `UserPromptSubmit` hook, which
    // compares the prompt received against the one sent. A remote has no Mulpex
    // hook, so nothing on this side can read what the far side got. This is
    // "started", not "verified" — and the field is named accordingly.
    let mut started = false;
    if task.is_some() {
        let deadline = now_ms() + REMOTE_READY_TIMEOUT_MS;
        while now_ms() < deadline {
            let screen = std::fs::read_to_string(terminals_dir(ctx).join(format!("{id}.screen")))
                .unwrap_or_default();
            // Any of three: its TUI is up, it is visibly working, or it already
            // finished and signalled — a very short turn can beat the first poll.
            let signalled = remote::RemoteMeta::read(&ctx.state_dir, id)
                .is_some_and(|m| !remote::find_signals(&screen, &m.token).is_empty());
            if remote::looks_like_tui(agent, &screen) || remote::has_spinner_for(agent, &screen) || signalled {
                started = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }

    Ok(json!({
        "ok": true,
        "terminal_id": id,
        "ssh_target": ssh_target,
        "task_started": task.is_some() && started,
        "note": match (task.is_some(), started) {
            (true, true) =>
                "Remote claude started on your task, which was passed on its command line — so it \
                 cannot have been truncated in transit, however long it was. It will signal when \
                 it is done, blocked, or has a question, and you will be woken with a hub \
                 message, so you do NOT need to poll. To watch it anyway, use hub_terminal_read \
                 with wait_ms. One thing this cannot tell you: a remote has no Mulpex hook, so \
                 nothing here read back what it actually received — 'started' is what was \
                 observed, not 'verified'.",
            (true, false) =>
                "Terminal opened and the task went out on the launch command line, but no running \
                 claude was seen in time — ssh may be asking for a password or a host key, the \
                 directory may not exist, or claude may not be installed there. Call \
                 hub_terminal_read(id) to see what state it is in. Do NOT re-send the task by \
                 typing: if a claude did come up, it already has it.",
            _ =>
                "Remote claude is starting. Give it a task with hub_terminal_send; it will signal \
                 when done, blocked, or asking, and you will be woken by a hub message.",
        },
    })
    .to_string())
}

/// Launch into a terminal that already exists, refusing if it is not free.
///
/// Typing into a busy terminal is the same class of mistake as appending
/// `; printf …` to a heredoc terminator: the text is not a command line, it is
/// input to whatever is running, and it will be consumed as such. Three ways it
/// can be unfree, and each gets its own message because the fix differs:
/// something is running, a claude is already there, or the shell exited.
///
/// Prompt detection is a heuristic — no shell announces its prompt — so it is
/// paired with a genuine idleness check rather than trusted on its own.
fn launch_into_existing(ctx: &Ctx, id: usize, command: &str) -> Result<(), String> {
    let view = LogView::open(ctx, id)
        .ok_or_else(|| format!("no term#{id} — call hub_instances to see the live ones."))?;
    if !view.running {
        return Err(format!(
            "term#{id} has exited. Open a new one, or call hub_remote_open without \
             'terminal_id' and it will make its own."
        ));
    }
    let screen = std::fs::read_to_string(terminals_dir(ctx).join(format!("{id}.screen")))
        .unwrap_or_default();
    if remote::looks_like_claude_tui(&screen) {
        return Err(format!(
            "term#{id} already has a Claude Code session running in it. Starting another \
             inside it would type into that one's prompt. Use hub_terminal_send to talk to it, or \
             call hub_remote_open without 'terminal_id' for a fresh terminal."
        ));
    }
    // Two independent ways to be sure it is free, because prompt detection is a
    // heuristic and prompt themes are endless: it is producing no output, AND it
    // either looks like a prompt or has been quiet long enough that whatever ran
    // is plainly over. Without the second clause an unrecognised prompt theme
    // makes the tool permanently refuse a terminal that is perfectly idle.
    const SETTLED_MS: u64 = 750;
    const UNRECOGNISED_GRACE_MS: u64 = 3_000;
    let quiet = view.idle_ms >= SETTLED_MS;
    let ready = remote::at_shell_prompt(&screen) || view.idle_ms >= UNRECOGNISED_GRACE_MS;
    if !quiet || !ready {
        let last = screen
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("(blank)")
            .trim()
            .chars()
            .take(80)
            .collect::<String>();
        return Err(format!(
            "term#{id} does not look like it is sitting at a shell prompt — something may \
             still be running in it, and the launch command would be typed into that instead of \
             into a shell. Its last line is: {last:?}. Wait for it to finish (hub_terminal_read \
             with wait_ms), or call hub_remote_open without 'terminal_id'."
        ));
    }
    app_request(
        ctx,
        json!({ "op": "send", "from": ctx.instance, "id": id,
                "data": format!("{command}\r") }),
    )?;
    Ok(())
}

fn hub_terminal_open(ctx: &Ctx, args: &Value) -> Result<String, String> {
    // The command goes to the shell **verbatim** — collapsing its whitespace
    // silently rewrites a script before it ever runs. Only the sidebar *label*
    // gets flattened, because that is the one place a newline is wrong.
    let command = args
        .get("command")
        .and_then(|x| x.as_str())
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty());
    let label = args
        .get("name")
        .and_then(|x| x.as_str())
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| command.clone())
        .map(|s| flatten_label(&s));

    let (seed, mark) = match command.as_deref() {
        Some(c) => {
            let (seed, mark) = seed_and_mark(c, now_ms());
            (Some(seed), mark)
        }
        None => (None, None),
    };

    let reply = app_request(
        ctx,
        json!({ "op": "open", "from": ctx.instance, "seed": seed, "label": label }),
    )?;
    let id = reply
        .get("id")
        .and_then(|x| x.as_u64())
        .ok_or("Mulpex did not report the new terminal's id")? as usize;

    // Start this instance's cursor at the very beginning: a terminal you opened
    // yourself is one whose entire life you should see on your first read.
    set_cursor(ctx, id, 0, None, None);
    match mark {
        Some(mark) => {
            let _ = std::fs::write(mark_path(ctx, id), mark.to_string());
        }
        // Nothing to report completion for; make sure no earlier mark can be
        // mistaken for this terminal's command.
        None => clear_mark(ctx, id),
    }
    Ok(json!({
        "ok": true,
        "terminal_id": id,
        "note": if command.is_some() {
            "Terminal opened and the command is starting. Use hub_terminal_read (with wait_ms to \
             block until there is output) to follow it; the shell stays open when it finishes."
        } else {
            "Terminal opened at a shell prompt. Use hub_terminal_send to run something in it."
        },
    })
    .to_string())
}

/// What to type into a new terminal, and the token to track it by (if any).
///
/// The command itself is passed through **verbatim** — its whitespace is the
/// caller's, and collapsing it silently rewrites a script before it ever runs.
/// Tracking is skipped for multi-line input for the same reason as in
/// `hub_terminal_send`: the marker would land on a heredoc's terminator.
fn seed_and_mark(command: &str, now: u64) -> (String, Option<u64>) {
    if command.contains('\n') {
        (command.to_string(), None)
    } else {
        (with_completion_marker(command, now), Some(now))
    }
}

/// One line, for a sidebar row. The *command* is never put through this — see
/// `hub_terminal_open`.
fn flatten_label(s: &str) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    match one.char_indices().nth(LABEL_MAX_CHARS) {
        Some((cut, _)) => format!("{}…", &one[..cut]),
        None => one,
    }
}

/// Wrap a command so the shell announces its exit status on a line of its own.
fn with_completion_marker(command: &str, token: u64) -> String {
    format!("{command}; printf '\\n{DONE_PREFIX}{token}_%s__\\n' \"$?\"")
}

fn hub_terminal_send(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let id = args
        .get("id")
        .and_then(|x| x.as_u64())
        .ok_or("missing 'id' — the terminal to type into.")? as usize;
    let input = args.get("input").and_then(|x| x.as_str()).unwrap_or("");
    let submit = args
        .get("submit")
        .and_then(|x| x.as_bool())
        .unwrap_or(true);
    let control = args.get("control").and_then(|x| x.as_str()).unwrap_or("");
    if input.is_empty() && control.is_empty() {
        return Err("nothing to send — provide 'input' (text) or 'control' (a control key).".into());
    }

    // Only wrap the input in a completion marker when the terminal is genuinely
    // sitting at a shell prompt. If a command we're tracking is still running,
    // this text is an *answer* to that command, not a new command line, and
    // appending `; printf …` to it would feed the running program nonsense.
    let idle = LogView::open(ctx, id).map(|v| {
        let tracked = tracked_token(ctx, id);
        match tracked {
            Some(t) => find_completion(&v.data, t).is_some(),
            None => true,
        }
    });
    let is_remote = remote::RemoteMeta::read(&ctx.state_dir, id).is_some();
    let action = mark_action(submit, input, control, idle, is_remote);
    let track = action == Mark::Track;

    let mut data = String::new();
    let mark = now_ms();
    if !input.is_empty() {
        if track {
            data.push_str(&with_completion_marker(input, mark));
        } else {
            data.push_str(input);
        }
        if submit {
            data.push('\r');
        }
    }
    if !control.is_empty() {
        data.push_str(&control_bytes(control)?);
    }
    match action {
        Mark::Track => {
            let _ = std::fs::write(mark_path(ctx, id), mark.to_string());
        }
        Mark::Clear => clear_mark(ctx, id),
        Mark::Keep => {}
    }

    app_request(
        ctx,
        json!({ "op": "send", "from": ctx.instance, "id": id, "data": data }),
    )?;
    Ok(json!({
        "ok": true,
        "terminal_id": id,
        "tracking_completion": track,
        "note": if track {
            "Sent. Call hub_terminal_read (wait_ms is useful here) to see the output; it will tell \
             you when this command finishes and its exit code."
        } else {
            "Sent. Call hub_terminal_read to see what happened."
        },
    })
    .to_string())
}

/// Translate a named control key into the bytes a terminal expects.
fn control_bytes(name: &str) -> Result<String, String> {
    let n = name.trim().to_ascii_lowercase();
    Ok(match n.as_str() {
        "enter" | "return" | "cr" => "\r".to_string(),
        "escape" | "esc" => "\x1b".to_string(),
        "tab" => "\t".to_string(),
        "up" => "\x1b[A".to_string(),
        "down" => "\x1b[B".to_string(),
        "right" => "\x1b[C".to_string(),
        "left" => "\x1b[D".to_string(),
        _ => {
            let mut chars = n.chars();
            match (chars.next(), chars.next()) {
                // Ctrl-<letter> is the letter's position in the alphabet.
                (Some(c), None) if c.is_ascii_alphabetic() => {
                    ((c.to_ascii_uppercase() as u8 - b'A' + 1) as char).to_string()
                }
                _ => {
                    return Err(format!(
                        "unknown control key {name:?} — use a single letter for Ctrl-<letter> \
                         (e.g. \"c\"), or one of enter/escape/tab/up/down/left/right."
                    ))
                }
            }
        }
    })
}

/// What a send does about the terminal's tracked-command mark.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Mark {
    /// Wrap this command and record it: a read may report its exit code.
    Track,
    /// Leave the existing mark: it names a command that is still running, and
    /// this input is an answer to *it*.
    Keep,
    /// Forget the mark, so no read can report a completion for it.
    Clear,
}

/// The rule, given whether the terminal is sitting at a prompt (`idle`).
///
/// Two of the three arms are bug fixes:
///
/// - **Multi-line is never tracked.** The marker is appended to the end of the
///   whole string, so on multi-line input it lands on the last line — and when
///   that line is a heredoc's terminator, `PY` becomes `PY; printf …`, which no
///   longer terminates it and leaves the shell stuck in `>` continuation until
///   someone sends Ctrl-C. The cost is no exit code for heredocs.
/// - **An untracked send at a prompt clears the mark.** Otherwise the mark still
///   names an *earlier*, already-completed command, and the next read answers
///   `command_finished: true` with that old exit code about the thing we just
///   sent — a wrong answer rather than an error, which a model will branch on.
///   Observed reporting exit 0 while a `cd … && ls && cat` was mid-flight.
///
/// An interrupt clears too: it aborts the command *and* the `; printf …` after
/// it, so the marker will never be printed, and a dangling mark would leave the
/// terminal reading as permanently not-idle — nothing sent afterwards could ever
/// be tracked again.
fn mark_action(submit: bool, input: &str, control: &str, idle: Option<bool>, remote: bool) -> Mark {
    // There is no shell on the other end of a remote terminal — there is a
    // claude. Wrapping input in `; printf …` would not measure anything; it
    // would append shell plumbing to the END OF THE PROMPT the remote claude
    // reads, so it receives the task plus a line of gibberish. Found in the
    // field: a driver's message arrived with the completion sentinel glued to
    // it. Nothing about a claude TUI distinguishes it from a shell prompt in
    // the transcript, so the terminal's own kind has to say so.
    if remote {
        return Mark::Clear;
    }
    if aborts_running_command(control) {
        return Mark::Clear;
    }
    let trackable = submit && !input.is_empty() && !input.contains('\n');
    match (trackable, idle) {
        (true, Some(true)) => Mark::Track,
        // Not idle, or unknown: a mark that exists belongs to something still
        // running, and is still worth reporting.
        (_, Some(true)) => Mark::Clear,
        _ => Mark::Keep,
    }
}

/// Ctrl-C / Ctrl-\ / Ctrl-Z / Ctrl-D: the running command goes away without
/// reaching the `printf` that would announce its exit status.
fn aborts_running_command(control: &str) -> bool {
    matches!(
        control.trim().to_ascii_lowercase().as_str(),
        "c" | "d" | "z" | "\\"
    )
}

/// Forget any tracked command, so no read can report a completion for it.
fn clear_mark(ctx: &Ctx, id: usize) {
    let _ = std::fs::remove_file(mark_path(ctx, id));
}

/// The token of the most recently tracked command in this terminal.
fn tracked_token(ctx: &Ctx, id: usize) -> Option<u64> {
    std::fs::read_to_string(mark_path(ctx, id))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Find `token`'s completion marker in `text`, returning its exit code.
fn find_completion(text: &str, token: u64) -> Option<i64> {
    let needle = format!("{DONE_PREFIX}{token}_");
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix(&needle) {
            if let Some(code) = rest.strip_suffix("__") {
                return code.trim().parse().ok();
            }
        }
    }
    None
}

/// Remove the completion-marker plumbing from text shown to the model: both the
/// marker line the shell printed and the `; printf …` tail on the echoed command
/// line. It's bookkeeping, not output.
fn strip_markers(text: &str) -> String {
    let without_tails = strip_echoed_tails(text);
    let mut out = String::with_capacity(without_tails.len());
    for line in without_tails.lines() {
        // The marker the shell *printed*. Always on a line of its own and only
        // ~25 characters, so it never wraps.
        if line.trim().starts_with(DONE_PREFIX) {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Remove the `; printf '\n__MPX_DONE_…' "$?"` tail the shell echoes back after
/// the command.
///
/// Newline-tolerant on purpose: the tail is ~47 characters, so any command
/// longer than about half the terminal width makes the echoed line **wrap**, and
/// the grid turns that wrap into a real newline — landing anywhere inside the
/// tail, including in the middle of `__MPX_DONE_` itself. A plain per-line
/// `find` therefore misses it entirely on long commands and leaves half of it
/// behind on medium ones. Swallowing the wrap newline along with the span also
/// rejoins the echoed command into the single line it was before wrapping.
fn strip_echoed_tails(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == ';' {
            if let Some(end) = echoed_tail_end(&chars, i) {
                i = end;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// If a (possibly wrapped) marker tail starts at `i`, the index just past it.
fn echoed_tail_end(chars: &[char], i: usize) -> Option<usize> {
    /// Cap the search so a stray `; printf '` in real output can't run away.
    const MAX_TAIL: usize = 200;

    let mut j = match_ignoring_newlines(chars, i, "; printf '")?;
    let mut payload = String::new();
    while j < chars.len() && payload.len() < MAX_TAIL {
        if let Some(end) = match_ignoring_newlines(chars, j, "\"$?\"") {
            // Only ours: a command that genuinely contains `; printf '…"$?"` is
            // left exactly as the user wrote it.
            return payload.contains(DONE_PREFIX).then_some(end);
        }
        if chars[j] != '\n' {
            payload.push(chars[j]);
        }
        j += 1;
    }
    None
}

/// Match `pat` at `i`, tolerating newlines the terminal inserted mid-sequence.
fn match_ignoring_newlines(chars: &[char], mut i: usize, pat: &str) -> Option<usize> {
    for (n, pc) in pat.chars().enumerate() {
        // Only *inside* the pattern — a leading newline means this isn't a match
        // starting here, it's the next line.
        if n > 0 {
            while chars.get(i) == Some(&'\n') {
                i += 1;
            }
        }
        if chars.get(i) != Some(&pc) {
            return None;
        }
        i += 1;
    }
    Some(i)
}

/// Keep at most `max` lines, the most recent ones. Returns whether it cut.
fn tail_lines(text: &str, max: usize) -> (String, bool) {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= max {
        return (text.to_string(), false);
    }
    let kept = lines[lines.len() - max..].join("\n");
    (format!("{kept}\n"), true)
}

fn hub_terminal_read(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let id = args
        .get("id")
        .and_then(|x| x.as_u64())
        .ok_or("missing 'id' — the terminal to read.")? as usize;
    let full = args.get("full").and_then(|x| x.as_bool()).unwrap_or(false);
    let max_lines = args
        .get("lines")
        .and_then(|x| x.as_u64())
        .map(|n| (n as usize).clamp(1, 5_000))
        .unwrap_or(DEFAULT_READ_LINES);
    let wait_ms = args
        .get("wait_ms")
        .and_then(|x| x.as_u64())
        .unwrap_or(0)
        .min(MAX_WAIT_MS);

    let mut view = LogView::open(ctx, id)
        .ok_or_else(|| format!("no term#{id} — call hub_instances to see the live ones."))?;
    let cursor = cursor_of(ctx, id);
    let first_read = cursor.is_none();
    let token = tracked_token(ctx, id);
    // A remote claude is watched differently from a shell command: there is no
    // exit code to wait for, and "finished" is something the remote says (or,
    // when it forgets to, something its silence implies).
    let remote_meta = remote::RemoteMeta::read(&ctx.state_dir, id);
    let screen_path = terminals_dir(ctx).join(format!("{id}.screen"));
    let read_screen = || std::fs::read_to_string(&screen_path).unwrap_or_default();

    // Blocking wait. What it waits *for* depends on whether a command of yours
    // is in flight: with one running, "something new" means that command
    // finishing — returning on its first byte of output is what made nearly
    // every wait in real use come back mid-command. With nothing tracked there
    // is no completion to wait for, so any new output ends the wait. `waited_for`
    // reports which, so a caller is never guessing. `full` no longer disables
    // this: what you read and how long you block are unrelated questions.
    // Where this read will start from. Recomputed as we wait, because a trim can
    // move `base` out from under a cursor.
    let effective_start = |v: &LogView| -> u64 {
        if full || first_read {
            v.base
        } else {
            cursor.unwrap_or(v.base).max(v.base)
        }
    };

    let mut timed_out = false;
    let mut waited_for = None;
    if wait_ms > 0 {
        let pending = token.filter(|&t| find_completion(&view.data, t).is_none());
        waited_for = Some(match (&remote_meta, pending.is_some()) {
            (Some(_), _) => "remote_signal",
            (None, true) => "completion",
            (None, false) => "output",
        });
        let deadline = now_ms() + wait_ms;
        while view.running {
            let satisfied = match (&remote_meta, pending) {
                // Wait for the remote to hand the turn back: either it signals,
                // or it falls silent, which for a claude means its spinner
                // stopped animating and the turn is over. Waiting merely for
                // *output* here would return on the first frame of its thinking
                // animation, which is never what the caller meant.
                (Some(m), _) => {
                    let start = effective_start(&view);
                    let slice = &view.data
                        [((start - view.base) as usize).min(view.data.len())..];
                    !remote::find_signals(slice, &m.token).is_empty()
                        || !remote::find_signals(&read_screen(), &m.token).is_empty()
                        || (view.total > start && view.idle_ms >= remote::IDLE_TURN_END_MS)
                }
                (None, Some(t)) => find_completion(&view.data, t).is_some(),
                // Anything this reader has not seen counts — including output
                // that arrived before the call. Waiting only for *further*
                // growth would sit on output already in hand.
                (None, None) => view.total > effective_start(&view),
            };
            if satisfied {
                break;
            }
            if now_ms() >= deadline {
                timed_out = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            // A vanished log means the terminal was closed while we waited.
            let Some(next) = LogView::open(ctx, id) else {
                return Err(format!("term#{id} was closed while you were waiting."));
            };
            view = next;
        }
    }

    let start = effective_start(&view);
    let dropped = match cursor {
        Some(c) if c < view.base => view.base - c,
        _ => 0,
    };
    let slice = &view.data[((start - view.base) as usize).min(view.data.len())..];
    let text = strip_markers(slice);
    // Take the signal from the log slice if it is there, else from the screen: a
    // remote whose output has not yet scrolled has its marker on screen and
    // nowhere else, and that is the common case for a short reply.
    let signal = remote_meta.as_ref().and_then(|m| {
        remote::find_signals(&text, &m.token)
            .into_iter()
            .last()
            .or_else(|| remote::find_signals(&read_screen(), &m.token).into_iter().last())
    });
    // The marker is Mulpex's wire protocol. Showing it to the reader invites it
    // to imitate it, and imitating it would let a local instance forge a wake.
    let text = match &remote_meta {
        Some(m) => remote::strip_signals(&text, &m.token),
        None => text,
    };
    // A first read of someone else's terminal returns the tail, not the whole
    // retained megabyte — but it says so, so the model knows it's mid-story.
    let (text, truncated) = tail_lines(&text, max_lines);

    // A remote terminal has no shell command to finish; `remote_signal` is how
    // its turn ends. Reporting `command_finished` there would be a wrong answer,
    // not a missing one.
    let finished = token
        .filter(|_| remote_meta.is_none())
        .and_then(|t| find_completion(&view.data, t));
    // The screen gets the same treatment as `new_output`: it is read straight
    // off disk, so without this every screen read carries the visible
    // `; printf '…__MPX_DONE_…' "$?"` plumbing. That matters more than it looks
    // — a caller working around history lag by prefixing `clear;` makes the
    // screen its primary channel.
    let screen = strip_markers(&read_screen());
    let screen = match &remote_meta {
        Some(m) => remote::strip_signals(&screen, &m.token),
        None => screen,
    };

    // An empty `new_output` is ambiguous and used to be unanswerable. A row
    // reaches the history log only when it SCROLLS OFF the top (see
    // `vtgrid.rs`), so a short command whose output is still on screen produces
    // no history at all — `new_output: ""` then reads exactly like "nothing
    // happened". Reported from the field on the very first read of a terminal
    // that had just run `echo test`, with `test` plainly visible on
    // `current_screen`. Silence and success must not look the same, so the two
    // are now named: `screen_changed` says the screen moved since YOUR last read
    // (per reader, like the cursor), and `nothing_new` says nothing did.
    let mark = screen_fingerprint(&screen);
    let screen_changed = match screen_mark_of(ctx, id) {
        Some(seen) => seen != mark,
        // Never read this terminal: whatever is on screen is new to you.
        None => !screen.trim().is_empty(),
    };
    // A finished command and a remote's signal are news in their own right, even
    // when the text they arrived with is empty — never call those "nothing".
    // Frames: the only history a full-screen program has. It repaints in place,
    // so nothing it draws ever scrolls into the log — `new_output` is empty for
    // it BY DESIGN, and before this the reader had no way to know that history
    // existed at all. `full: true` asks for the whole retained set; otherwise
    // whatever this reader has not been shown comes back unasked, capped small.
    let want_frames = args
        .get("frames")
        .and_then(|x| x.as_u64())
        .map(|n| (n as usize).clamp(1, 100));
    let seen_frame = frame_mark_of(ctx, id);
    let stored = read_frames(ctx, id);
    let chosen: Vec<&Frame> = if full {
        let take = want_frames.unwrap_or(FULL_FRAMES);
        stored.iter().rev().take(take).rev().collect()
    } else {
        let take = want_frames.unwrap_or(AUTO_FRAMES);
        let fresh: Vec<&Frame> = stored
            .iter()
            .filter(|f| seen_frame.is_none_or(|seen| f.at_ms > seen))
            .collect();
        fresh[fresh.len().saturating_sub(take)..].to_vec()
    };
    let frame_mark = chosen.last().map(|f| f.at_ms).or(seen_frame);

    let nothing_new = text.trim().is_empty()
        && !screen_changed
        && finished.is_none()
        && signal.is_none()
        && chosen.is_empty();

    // A wait that timed out with nothing new must not consume anything: the
    // caller should be able to retry and still see it — the screen mark included,
    // or the retry would report an unchanged screen it never showed anyone.
    if !(timed_out && text.trim().is_empty()) {
        set_cursor(ctx, id, view.total, Some(mark), frame_mark);
    }

    let mut out = json!({
        "ok": true,
        "terminal_id": id,
        "new_output": text,
        "current_screen": screen,
        "idle_ms": view.idle_ms,
        "running": view.running,
        "screen_changed": screen_changed,
    });
    let map = out.as_object_mut().unwrap();
    // `running` says the SHELL is alive; `command_running` says something is
    // actually executing in it. Both are absent-if-unknown rather than guessed.
    add_terminal_meta(ctx, id, map);
    if !chosen.is_empty() {
        map.insert(
            "frames".into(),
            json!(chosen
                .iter()
                .map(|f| json!({ "at_ms": f.at_ms, "screen": f.text }))
                .collect::<Vec<_>>()),
        );
        map.insert(
            "frames_note".into(),
            json!("Earlier snapshots of this terminal's screen, oldest first. A full-screen \
                   program repaints in place instead of scrolling, so this is the only history \
                   it has — `new_output` cannot carry it. Only what you have not been shown is \
                   here; pass full:true for the whole retained set, or `frames` for a different \
                   number."),
        );
        if stored.len() > chosen.len() && !full {
            map.insert("more_frames".into(), json!(stored.len() - chosen.len()));
        }
    }
    if nothing_new {
        map.insert("nothing_new".into(), json!(true));
    }
    if let Some(code) = finished {
        map.insert("command_finished".into(), json!(true));
        map.insert("exit_code".into(), json!(code));
    }
    if let Some(m) = &remote_meta {
        map.insert("remote_claude".into(), json!(true));
        map.insert("ssh_target".into(), json!(m.ssh_target));
        // A remote claude draws full-screen, repainting by absolute cursor
        // position rather than scrolling (measured: zero newlines, 22 CUPs in a
        // 3 KB startup). Nothing ever passes through the terminal's scrollback,
        // so `new_output` cannot carry its history however it is recorded —
        // `current_screen` is the entire channel. Saying so is the fix: without
        // it a reply that overflowed the screen silently loses its top, and the
        // reader has no way to tell that from the remote never having said it.
        map.insert("screen_only".into(), json!(true));
        map.insert(
            "screen_only_note".into(),
            json!("This is a full-screen Claude session: you can see ONLY the visible screen.                    Anything that scrolled above it is in the remote's own scrollback and is not                    retrievable here — new_output stays empty by design. If a reply looks like it                    is missing its beginning, ask the remote to re-print that part compactly (it                    still has it in context, so it does not need to redo the work), and prefer                    asking for answers in screen-sized chunks."),
        );
        match &signal {
            Some(sig) => {
                map.insert("remote_signal".into(), json!(sig.kind.as_str()));
                map.insert("remote_summary".into(), json!(sig.summary));
                remote::take_if_new(&ctx.state_dir, id, &ctx.instance.to_string(), sig);
            }
            // Silence is the other half of the answer: a claude that has stopped
            // producing output has ended its turn, whether or not it remembered
            // to say so.
            None if view.idle_ms >= remote::IDLE_TURN_END_MS => {
                map.insert("remote_idle".into(), json!(true));
            }
            None => {
                map.insert("remote_working".into(), json!(true));
            }
        }
    }
    if first_read && !full {
        map.insert("first_read".into(), json!(true));
    }
    if truncated {
        map.insert("truncated".into(), json!(true));
        map.insert(
            "note".into(),
            json!(format!(
                "Only the last {max_lines} lines are shown. Raise 'lines' for more."
            )),
        );
    }
    if dropped > 0 {
        map.insert("dropped_bytes".into(), json!(dropped));
        map.insert(
            "dropped_note".into(),
            json!("Output produced before this scrolled out of the retained history."),
        );
    }
    if let Some(what) = waited_for {
        map.insert("waited_for".into(), json!(what));
    }
    if timed_out {
        map.insert("timed_out".into(), json!(true));
        if waited_for == Some("completion") {
            map.insert(
                "timed_out_note".into(),
                json!("The command you submitted is still running. Anything it printed is in \
                       new_output; call again to keep waiting."),
            );
        }
    }
    Ok(out.to_string())
}

/// Label a terminal this instance did not open. Refused when it already has a
/// name — and the refusal SAYS the name, so the caller learns what the row is
/// instead of just being told no.
fn hub_terminal_name(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let id = args
        .get("id")
        .and_then(|x| x.as_u64())
        .ok_or("missing 'id' — the terminal to name.")? as usize;
    let name = args
        .get("name")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("missing 'name' — a short label for the sidebar row.")?;
    let name = summarize(name);
    app_request(
        ctx,
        json!({ "op": "name", "from": ctx.instance, "id": id, "label": name }),
    )?;
    Ok(json!({
        "ok": true,
        "terminal_id": id,
        "name": name,
        "note": format!("term#{id} is now labelled {name:?} in the sidebar."),
    })
    .to_string())
}

fn hub_terminal_close(ctx: &Ctx, args: &Value) -> Result<String, String> {
    let id = args
        .get("id")
        .and_then(|x| x.as_u64())
        .ok_or("missing 'id' — the terminal to close.")? as usize;
    app_request(ctx, json!({ "op": "close", "from": ctx.instance, "id": id }))?;
    Ok(json!({ "ok": true, "terminal_id": id, "note": "Terminal closed." }).to_string())
}

// ---- shared readers (also used by the UserPromptSubmit hook) --------------

/// A compact, human-readable snapshot of the OTHER instances + my unread count,
/// injected into each turn by the `userpromptsubmit` hook. `None` when there's
/// nothing worth saying (no peers and no unread messages).
#[cfg(test)]
pub(crate) fn peers_context(ctx: &Ctx) -> Option<String> {
    peers_context_within(ctx, usize::MAX)
}

/// A peer's task in the per-turn block: one line, at most this many chars.
/// The full task is one `hub_instances` away; here it is paid for every turn.
const PEER_TASK_CHARS: usize = 150;

/// `peers_context`, at most `budget` chars: past it the peer list stops with
/// how many were left out. The hook's whole output must stay under Claude
/// Code's 10,000-char limit (`hook::CONTEXT_LIMIT`), or the model sees only a
/// 2 KB preview of it.
pub(crate) fn peers_context_within(ctx: &Ctx, budget: usize) -> Option<String> {
    let holds = locks_by_holder(ctx);
    let peers: Vec<usize> = live_ids(ctx).into_iter().filter(|&id| id != ctx.instance).collect();
    let unread = unread_for(ctx, ctx.instance);
    let reg = Registry::read_for(&ctx.state_dir);
    // Only projects that actually have someone to talk to. A project open with no
    // instances is not worth a line in every turn's context.
    let elsewhere: Vec<&ProjectEntry> = reg
        .projects
        .iter()
        .filter(|p| !p.is_dir(&ctx.project_dir) && !p.instances.is_empty())
        .collect();
    if peers.is_empty() && unread == 0 && elsewhere.is_empty() {
        return None;
    }

    let mut s = String::from(
        match ctx.agent {
            crate::agent::Agent::Claude | crate::agent::Agent::Local => {
                "[Mulpex hub] You are one of several parallel Claude instances in this project."
            }
            crate::agent::Agent::Codex => {
                "[Mulpex hub] You are one of several parallel agent instances in this project."
            }
        },
    );
    let mut lines = Vec::new();
    for &id in &peers {
        let task = task_of(ctx, id).split_whitespace().collect::<Vec<_>>().join(" ");
        let held = holds.get(&id).cloned().unwrap_or_default();
        let mut l = format!("\n  - {}", crate::addr(&ctx.state_dir, id));
        if let Some(name) = local_name(reg.project_for_dir(&ctx.project_dir), id)
            .and_then(|i| i.name.as_deref())
        {
            l.push_str(&format!(" \"{name}\""));
        }
        l.push_str(&format!(" [{}]", status_of(ctx, id)));
        if !task.is_empty() {
            let short: String = task.chars().take(PEER_TASK_CHARS).collect();
            let more = if short.len() < task.len() { "…" } else { "" };
            l.push_str(&format!(" task: \"{short}{more}\""));
        }
        if !held.is_empty() {
            l.push_str(&format!(" holds: {}", held.join(", ")));
        }
        lines.push(l);
    }
    // Everything after the peer list, built first so its length is known.
    let mut tail = String::new();
    if !elsewhere.is_empty() {
        tail.push_str("\nOTHER PROJECTS are open in Mulpex and their instances are reachable too:");
        for p in elsewhere {
            let who: Vec<String> = p.instances.iter().map(|i| p.address(i.id)).collect();
            tail.push_str(&format!("\n  - {} — {}", p.name, who.join(", ")));
        }
        tail.push_str(
            "\n  Message them with mcp__mulpex__hub_send at those addresses. They are a DIFFERENT \
             repository and working tree, so they cannot see your files — anything you send must \
             be self-contained.",
        );
    }
    if unread > 0 {
        tail.push_str(&format!(
            "\nYou have {unread} unread hub message(s) — call mcp__mulpex__hub_inbox to read them."
        ));
    }
    if !lines.is_empty() {
        s.push_str(" Other instances here right now:");
        let room = budget.saturating_sub(s.chars().count() + tail.chars().count() + 120);
        let mut used = 0;
        for (i, l) in lines.iter().enumerate() {
            let n = l.chars().count();
            if used + n > room {
                s.push_str(&format!(
                    "\n  - …and {} more — call mcp__mulpex__hub_instances for the full list.",
                    lines.len() - i
                ));
                break;
            }
            used += n;
            s.push_str(l);
        }
    }
    s.push_str(&tail);
    Some(s)
}

/// Live *peer* ids — every live instance except this one. Used by `hub_send`
/// (the `all` fan-out and recipient validation) and by the hook's departed-peer
/// detection (`hook::departed_peers`).
pub(crate) fn peer_ids(ctx: &Ctx) -> Vec<usize> {
    live_ids(ctx).into_iter().filter(|&id| id != ctx.instance).collect()
}

/// Live instance ids. Authoritative source is `state_dir/instances` (written by
/// `App` as the instance set changes); falls back to scanning the integer-named
/// status files if that's missing.
fn live_ids(ctx: &Ctx) -> Vec<usize> {
    if let Ok(content) = std::fs::read_to_string(ctx.state_dir.join("instances")) {
        let mut ids: Vec<usize> = content.lines().filter_map(|l| l.trim().parse().ok()).collect();
        ids.sort_unstable();
        if !ids.is_empty() {
            return ids;
        }
    }
    let mut ids = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&ctx.state_dir) {
        for e in entries.flatten() {
            if let Some(id) = e.file_name().to_str().and_then(|n| n.parse::<usize>().ok()) {
                ids.push(id);
            }
        }
    }
    ids.sort_unstable();
    ids
}

fn status_of(ctx: &Ctx, id: usize) -> String {
    std::fs::read_to_string(ctx.state_dir.join(id.to_string()))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "waiting".to_string())
}

/// Whether a spawned instance has actually received the task it was created
/// with. `None` once it has landed (and for every instance nobody spawned).
///
/// `pending` is written by the app at spawn time; the terminal verdict comes from
/// whichever side can prove it — the child's own `UserPromptSubmit` hook, which is
/// the only place the received prompt can be compared with the sent one, or the
/// app's watchdog for a child that never reached a first turn to be compared.
/// See `crate::spawn_expected_path`.
fn delivery_of(ctx: &Ctx, id: usize) -> Option<(&'static str, &'static str)> {
    let raw = std::fs::read_to_string(crate::spawn_delivery_path(&ctx.state_dir, id)).ok()?;
    match raw.trim() {
        "pending" => Some((
            "pending",
            "This instance was spawned with a task and has not begun its first turn yet — it is \
             still starting up. It is not idle and it is not stuck; wait and re-check rather \
             than re-sending the task.",
        )),
        "failed" => Some((
            "failed",
            "This instance NEVER began work on the task it was spawned with. Send it the task \
             yourself with hub_send; do NOT assume it is working.",
        )),
        "partial" => Some((
            "partial",
            "This instance IS working, but NOT on the task it was sent — the prompt it received \
             does not match what Mulpex put on its command line, so its brief was truncated or \
             altered in transit. Treat whatever it produces as untrustworthy: interrupt it, send \
             it the full task with hub_send, and report the mismatch — this is a Mulpex bug, not \
             a normal outcome.",
        )),
        _ => None,
    }
}

fn task_of(ctx: &Ctx, id: usize) -> String {
    std::fs::read_to_string(ctx.tasks_dir.join(id.to_string()))
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub(crate) fn unread_for(ctx: &Ctx, id: usize) -> usize {
    std::fs::read_dir(ctx.inbox_dir.join(id.to_string()))
        .map(|d| d.flatten().count())
        .unwrap_or(0)
}

/// `holder id → basenames of the files it currently locks`.
fn locks_by_holder(ctx: &Ctx) -> HashMap<usize, Vec<String>> {
    let mut map: HashMap<usize, Vec<String>> = HashMap::new();
    if let Ok(entries) = std::fs::read_dir(&ctx.locks_dir) {
        for e in entries.flatten() {
            let file = e.path();
            let (Some(holder), Some(path)) = (
                read_field(&file, "instance").and_then(|s| s.parse::<usize>().ok()),
                read_field(&file, "path"),
            ) else {
                continue;
            };
            let name = Path::new(&path)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or(path);
            map.entry(holder).or_default().push(name);
        }
    }
    for v in map.values_mut() {
        v.sort();
    }
    map
}

/// Read and remove every message addressed to `id`. Returns `(ts, from, body)`.
/// A message's sender, as the recipient should see it.
///
/// Whatever it returns is a valid `hub_send` `to`, which is the point: the reply
/// address never has to be assembled or guessed.
///
/// Three senders. A peer in my own project (`claude#2`). An instance in another
/// open project (`cloud#2`) — tagged with `from_project` by `send_foreign`. And a
/// **remote claude**, which has no instance id at all: the app writes its wake on
/// its behalf and tags it with the terminal it came from, so the recipient is
/// never told to reply to a peer number that does not exist.
#[cfg(test)]
fn sender_label(v: &Value) -> String {
    sender_label_in(None, v)
}

/// [`sender_label`], with the local sender written by its agent word
/// (`codex#2`), read from `agents/` in this project's state dir.
fn sender_label_in(state_dir: Option<&Path>, v: &Value) -> String {
    // The app itself (⌘⇧Q Checkpoint & Quit, and the wake after relaunch).
    // `from` is 0, so without this it would read as a "claude#0" to reply to.
    if v.get("from_app").and_then(|x| x.as_bool()) == Some(true) {
        return APP_SENDER.to_string();
    }
    if let Some(t) = v.get("from_terminal").and_then(|x| x.as_u64()) {
        return format!("term#{t} (remote claude)");
    }
    // A plain script (`mulpex-helper send`). `from` is 0 there too.
    if let Some(s) = v.get("from_script").and_then(|x| x.as_str()) {
        return format!("{s}{}", crate::send::SCRIPT_SUFFIX);
    }
    let id = v.get("from").and_then(|x| x.as_u64()).unwrap_or(0);
    match v.get("from_project").and_then(|x| x.as_str()) {
        Some(p) if !p.is_empty() => format!("{p}#{id}"),
        _ => match state_dir {
            Some(sd) => crate::addr(sd, id as usize),
            None => format!("claude#{id}"),
        },
    }
}

fn take_inbox(ctx: &Ctx, id: usize) -> Vec<(u64, String, String)> {
    let dir = ctx.inbox_dir.join(id.to_string());
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let file = e.path();
            if let Ok(content) = std::fs::read_to_string(&file) {
                if let Ok(v) = serde_json::from_str::<Value>(&content) {
                    let ts = v.get("ts").and_then(|x| x.as_u64()).unwrap_or(0);
                    let from = sender_label_in(Some(&ctx.state_dir), &v);
                    let mut body =
                        v.get("body").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    // A list send names the other recipients, so no two of them
                    // pick up the same work thinking they were the only one told.
                    let cc: Vec<&str> = v
                        .get("cc")
                        .and_then(|x| x.as_array())
                        .map(|a| a.iter().filter_map(|c| c.as_str()).collect())
                        .unwrap_or_default();
                    if !cc.is_empty() {
                        body = format!("[also sent to: {}]\n{body}", cc.join(", "));
                    }
                    out.push((ts, from, body));
                }
            }
            let _ = std::fs::remove_file(&file);
        }
    }
    out
}

/// One-line task summary: collapse whitespace and cap the length.
pub(crate) fn summarize(prompt: &str) -> String {
    let one_line = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut s: String = one_line.chars().take(140).collect();
    if one_line.chars().count() > 140 {
        s.push('…');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_marker_round_trips() {
        let cmd = with_completion_marker("cargo build", 1764000000123);
        assert!(cmd.starts_with("cargo build; printf "));
        // What the shell actually prints once the command exits.
        let output = "Compiling…\n__MPX_DONE_1764000000123_101__\n";
        assert_eq!(find_completion(output, 1764000000123), Some(101));
        // A marker from an earlier command must not be mistaken for this one's.
        assert_eq!(find_completion(output, 1764000000999), None);
    }

    #[test]
    fn markers_are_stripped_from_what_the_model_sees() {
        let raw = concat!(
            "$ cargo build; printf '\\n__MPX_DONE_7_%s__\\n' \"$?\"\n",
            "   Compiling mulpex v0.5.0\n",
            "__MPX_DONE_7_0__\n",
        );
        assert_eq!(strip_markers(raw), "$ cargo build\n   Compiling mulpex v0.5.0\n");
    }

    #[test]
    fn strip_markers_leaves_ordinary_output_alone() {
        let raw = "one\ntwo\nthree\n";
        assert_eq!(strip_markers(raw), raw);
    }

    /// The echoed tail is ~47 chars, so a command longer than about half the
    /// terminal width wraps — and the grid turns that wrap into a real newline,
    /// which can land anywhere inside the tail, `__MPX_DONE_` included.
    #[test]
    fn a_wrapped_echoed_tail_is_still_stripped_whole() {
        let cmd = "npm run build -- --mode production --outDir dist/deep/output/path";
        let tail = with_completion_marker(cmd, 7);
        let full = format!("{tail}\nsome output\n__MPX_DONE_7_0__\n");

        // Wrap at every possible position inside the tail, which is what a
        // narrower or wider terminal each amount to.
        for at in cmd.len()..tail.len() {
            let mut wrapped: String = full.clone();
            wrapped.insert(at, '\n');
            let got = strip_markers(&wrapped);
            assert!(
                !got.contains("printf") && !got.contains("$?") && !got.contains(DONE_PREFIX),
                "wrap at {at} left plumbing behind: {got:?}"
            );
            assert!(got.contains("some output"), "wrap at {at} ate real output: {got:?}");
        }
    }

    #[test]
    fn a_command_that_genuinely_uses_printf_is_left_alone() {
        let raw = "$ true; printf 'exit=%s\\n' \"$?\"\nexit=0\n";
        assert_eq!(strip_markers(raw), raw);
    }

    #[test]
    fn tail_lines_keeps_the_most_recent() {
        let text = "a\nb\nc\nd\n";
        assert_eq!(tail_lines(text, 10), (text.to_string(), false));
        assert_eq!(tail_lines(text, 2), ("c\nd\n".to_string(), true));
    }

    #[test]
    fn control_keys_map_to_the_expected_bytes() {
        assert_eq!(control_bytes("c").unwrap(), "\u{3}"); // Ctrl-C
        assert_eq!(control_bytes("D").unwrap(), "\u{4}"); // Ctrl-D, case-insensitive
        assert_eq!(control_bytes("enter").unwrap(), "\r");
        assert_eq!(control_bytes("escape").unwrap(), "\u{1b}");
        assert_eq!(control_bytes("up").unwrap(), "\u{1b}[A");
        assert!(control_bytes("f13").is_err());
    }

    // -- the tracked-command mark ------------------------------------------

    /// The wrong-exit-code bug: an untracked send at a prompt must retire the
    /// previous command's mark, or the next read reports *its* completion as if
    /// it were this send's.
    #[test]
    fn an_untracked_send_at_a_prompt_retires_the_old_mark() {
        let idle = Some(true);
        // Text left sitting at the prompt (submit=false).
        assert_eq!(mark_action(false, "ls", "", idle, false), Mark::Clear);
        // A control key on its own.
        assert_eq!(mark_action(true, "", "enter", idle, false), Mark::Clear);
        // Multi-line, which is never tracked.
        assert_eq!(mark_action(true, "cat <<'PY'\nx\nPY", "", idle, false), Mark::Clear);
        // The ordinary case still tracks.
        assert_eq!(mark_action(true, "ls -la", "", idle, false), Mark::Track);
    }

    /// A mark for a command that is still *running* stays: the input is an
    /// answer to that command, and its completion is still worth reporting.
    #[test]
    fn answering_a_running_command_keeps_its_mark() {
        assert_eq!(mark_action(true, "y", "", Some(false), false), Mark::Keep);
        assert_eq!(mark_action(true, "y", "", None, false), Mark::Keep);
    }

    /// An interrupt kills the `; printf …` too, so the marker never arrives.
    /// Left in place, the mark would make the terminal read as permanently
    /// not-idle and nothing could ever be tracked again.
    #[test]
    fn an_interrupt_retires_the_mark() {
        assert_eq!(mark_action(true, "", "c", Some(false), false), Mark::Clear);
        assert_eq!(mark_action(true, "", "d", Some(false), false), Mark::Clear);
        // A cursor key is not an abort.
        assert_eq!(mark_action(true, "", "up", Some(false), false), Mark::Keep);
    }

    /// Multi-line input is passed through untouched: appending the marker to a
    /// heredoc turns its terminator into `PY; printf …`, which no longer
    /// terminates it and hangs the shell in `>` continuation.
    #[test]
    fn a_multi_line_seed_is_never_wrapped() {
        let script = "cat <<'PY'\nprint('hi')\nPY";
        let (seed, mark) = seed_and_mark(script, 7);
        assert_eq!(seed, script);
        assert_eq!(mark, None);
    }

    /// A seeded command reaches the shell exactly as written — collapsing its
    /// whitespace silently rewrites it before it ever runs.
    #[test]
    fn a_seeded_command_keeps_its_whitespace() {
        let cmd = "awk '{ print $1,   $3 }' file.txt";
        let (seed, mark) = seed_and_mark(cmd, 7);
        assert!(seed.starts_with(cmd), "command was rewritten: {seed:?}");
        assert_eq!(mark, Some(7));
    }

    /// `hub_set_name` leaves the two files Mulpex and the hook read: the rename
    /// request, and the flag that stops the naming nudge. The flag is written
    /// here rather than when the rename lands, because it must also stop the
    /// nudge for a request Mulpex *refuses* (the user renamed the row already).
    #[test]
    fn naming_myself_leaves_a_request_and_stops_the_nudge() {
        let dir = std::env::temp_dir().join(format!("mulpex-setname-{}", new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir, 4);

        let reply = hub_set_name(&ctx, &json!({ "name": "  תיקון גלישת שורות\nב-vtgrid  " }))
            .expect("a valid name should be accepted");
        assert!(reply.contains("\"ok\":true"), "{reply}");

        // Whatever the model passed reaches the sidebar as one short line — the
        // user writes in Hebrew, so the label does too.
        let requested = std::fs::read_to_string(dir.join("namereq").join("4")).unwrap();
        assert_eq!(requested, "תיקון גלישת שורות ב-vtgrid");
        assert!(dir.join("named").join("4").exists(), "nudge flag not written");

        // A second call supersedes a still-pending first one rather than
        // queueing a rename the model has thought better of.
        hub_set_name(&ctx, &json!({ "name": "second thoughts" })).unwrap();
        assert_eq!(std::fs::read_dir(dir.join("namereq")).unwrap().count(), 1);

        assert!(hub_set_name(&ctx, &json!({ "name": "   " })).is_err());
        assert!(hub_set_name(&ctx, &json!({})).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A rename the app will refuse (the user named the row) is reported as
    /// refused, not as done — and still stops the nudge. Any other source,
    /// including the instance's own earlier name, is renameable.
    #[test]
    fn naming_a_row_the_user_named_is_reported_as_refused() {
        let (root, ctx, b_state) = two_projects("setname-refused");
        name_project_a(&root, &ctx, &b_state, &[(1, Some("x"), "instance"), (2, Some("Deployer"), "user"), (3, None, "")]);

        let v: Value = serde_json::from_str(&hub_set_name(&ctx, &json!({ "name": "my own idea" })).unwrap()).unwrap();
        assert_eq!(v["ok"], false, "{v}");
        assert_eq!(v["name"], "Deployer");
        assert!(!ctx.state_dir.join("namereq").join("2").exists(), "a refused rename was still requested");
        assert!(ctx.state_dir.join("named").join("2").exists(), "a refusal must still stop the nudge");

        name_project_a(&root, &ctx, &b_state, &[(1, None, ""), (2, Some("old label"), "instance"), (3, None, "")]);
        let v: Value = serde_json::from_str(&hub_set_name(&ctx, &json!({ "name": "new label" })).unwrap()).unwrap();
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(std::fs::read_to_string(ctx.state_dir.join("namereq").join("2")).unwrap(), "new label");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// A spawned instance that has not been typed into yet is INDISTINGUISHABLE
    /// from an idle one by every other signal: `status_of` answers `waiting` for
    /// a missing status file, and a spawn child's task is never captured by the
    /// `UserPromptSubmit` hook (the injected prompt carries the sentinel that
    /// hook skips). That is the whole reason a merely-slow spawn read as a lost
    /// task in the field. `hub_instances` must say which it is.
    #[test]
    fn hub_instances_says_whether_a_spawned_task_actually_arrived() {
        let dir = std::env::temp_dir().join(format!("mulpex-deliv-{}", new_uuid()));
        std::fs::create_dir_all(dir.join("spawning")).unwrap();
        std::fs::create_dir_all(dir.join("tasks")).unwrap();
        let ctx = test_ctx(&dir, 1);
        // Three instances, none of which has ever written a status file — so all
        // three look identical without the delivery marker.
        std::fs::write(dir.join("instances"), "1\n2\n3\n").unwrap();
        std::fs::write(dir.join("spawning").join("2"), "pending").unwrap();
        std::fs::write(dir.join("spawning").join("3"), "failed").unwrap();

        let v: Value = serde_json::from_str(&hub_instances(&ctx)).unwrap();
        let of = |i: usize| v["instances"][i].clone();
        assert_eq!(of(0)["status"], "waiting");
        assert_eq!(of(1)["status"], "waiting");
        assert_eq!(of(2)["status"], "waiting");

        // An instance nobody spawned carries no delivery claim at all.
        assert!(of(0)["task_delivery"].is_null());
        assert_eq!(of(1)["task_delivery"], "pending");
        assert_eq!(of(2)["task_delivery"], "failed");
        assert!(
            of(2)["task_delivery_note"]
                .as_str()
                .unwrap()
                .contains("hub_send"),
            "a lost task must say how to recover it: {}",
            of(2)["task_delivery_note"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The defect that hid this for months: `hub_spawn` answered `ok: true` the
    /// moment the child PROCESS existed, which is before its task has reached it
    /// and says nothing about whether it ever will. `ok` must track the task, not
    /// the process — and, since a task can arrive MANGLED, not merely the fact
    /// that some turn started.
    #[test]
    fn hub_spawn_never_claims_ok_for_a_task_that_did_not_arrive() {
        let dir = std::env::temp_dir().join(format!("mulpex-deliv2-{}", new_uuid()));
        std::fs::create_dir_all(dir.join("spawning")).unwrap();
        let ctx = test_ctx(&dir, 1);

        // Delivered: the marker is gone, which is what the child's own hook does
        // once it has checked the prompt it received against the one Mulpex sent.
        assert_eq!(
            await_delivery(&ctx, &[7]),
            Delivery { done: vec![7], ..Default::default() }
        );

        // Lost: never began a turn at all. Reported, not rounded up.
        std::fs::write(dir.join("spawning").join("8"), "failed").unwrap();
        // Mangled: began a turn, but on text that is not what was sent. This is
        // the case that used to be invisible — the instance looks healthy and
        // busy, and every signal short of comparing the prompt says success.
        std::fs::write(dir.join("spawning").join("9"), "partial").unwrap();
        assert_eq!(
            await_delivery(&ctx, &[7, 8, 9]),
            Delivery {
                done: vec![7],
                failed: vec![8],
                mangled: vec![9],
                pending: vec![],
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An over-long remote task must be REFUSED, not trimmed to fit.
    ///
    /// This is the one place a length limit is unavoidable — the task rides the
    /// remote `claude`'s command line, and `MAX_ARG_STRLEN` caps a single argument
    /// at 128 KiB on a Linux remote. Given that the bug being fixed here was a
    /// silent truncation, quietly clipping to the cap would reproduce it with a
    /// different number. It has to say no, and say what to do instead.
    #[test]
    fn an_oversized_remote_task_is_refused_rather_than_trimmed() {
        let dir = std::env::temp_dir().join(format!("mulpex-remotecap-{}", new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir, 1);

        let too_long = "x".repeat(remote::MAX_REMOTE_TASK_CHARS + 1);
        let err = hub_remote_open(
            &ctx,
            &json!({ "ssh_target": "root@10.0.0.5", "task": too_long }),
        )
        .expect_err("an oversized task must not be accepted");

        assert!(err.contains("too long"), "the refusal must say why: {err}");
        assert!(
            err.contains("hub_terminal_send"),
            "a refusal has to name the way through: {err}"
        );
        // Nothing may have been queued on the way to refusing.
        assert!(
            !dir.join("termreq").exists()
                || std::fs::read_dir(dir.join("termreq")).unwrap().next().is_none(),
            "a refused launch still asked Mulpex to open a terminal"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- hub_close -----------------------------------------------------------

    /// The refusals `hub_close` decides for itself, before Mulpex is asked
    /// anything — and the fact that each one aborts the WHOLE call. A partial
    /// close would be the worse answer: the caller wrote one argument and would
    /// get back some rows gone and some not, with no way to tell which attempt
    /// the error belonged to.
    #[test]
    fn hub_close_refuses_all_and_other_projects() {
        let dir = std::env::temp_dir().join(format!("mulpex-close-{}", new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir, 3);
        let err = |to: Value| close_targets(&ctx, &json!({ "to": to })).unwrap_err();

        assert!(err(json!("all")).contains("not accepted"));
        assert!(err(json!("central-one#3")).contains("ANOTHER project"));
        assert!(err(json!("term#4")).contains("terminal"));
        assert!(err(json!({})).contains("not an address"));
        assert!(close_targets(&ctx, &json!({})).unwrap_err().contains("missing 'to'"));
        // One bad entry fails the batch rather than closing the good ones —
        // including scheduling yourself.
        assert!(err(json!(["self", "central-one#4"])).contains("ANOTHER project"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Naming yourself — by "self", the address, or a bare number — is a
    /// deferred self-close, kept apart from the rows Mulpex is asked about now.
    #[test]
    fn hub_close_names_yourself_every_way() {
        let dir = std::env::temp_dir().join(format!("mulpex-close-self-{}", new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir, 3);
        let t = |to: Value| close_targets(&ctx, &json!({ "to": to })).unwrap();
        let me = CloseTargets { ids: vec![], close_self: true };
        assert_eq!(t(json!("self")), me);
        assert_eq!(t(json!("Self")), me);
        assert_eq!(t(json!("claude#3")), me);
        assert_eq!(t(json!(3)), me);
        assert_eq!(t(json!(["5", "self", 6, "3"])), CloseTargets { ids: vec![5, 6], close_self: true });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole helper side of a self-close: it never asks the app (so no
    /// request file waits for a poll loop), it writes `closeself/<id>` =
    /// `pending`, and it answers at once.
    /// A busy row the app SCHEDULED (`scheduled`, and also in `refused` for
    /// older helpers) is reported as scheduled, not as a refusal, and alone it
    /// is a success rather than "nothing was closed".
    #[test]
    fn hub_close_reports_a_scheduled_close_as_success() {
        let dir = std::env::temp_dir().join(format!("mulpex-close-sched-{}", new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir, 3);
        let answer = |reply: Value| {
            let req = dir.join("termreq");
            std::thread::spawn(move || loop {
                if let Some(e) = std::fs::read_dir(&req).ok().and_then(|mut r| {
                    r.find(|e| e.as_ref().is_ok_and(|e| e.path().extension().is_some_and(|x| x == "json")))
                }) {
                    let p = e.unwrap().path();
                    let _ = std::fs::remove_file(&p);
                    std::fs::write(p.with_extension("done"), reply.to_string()).unwrap();
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            })
        };
        let busy = json!({ "id": 8, "reason": "claude#8 is mid-turn, so it was not closed now" });
        let t = answer(json!({ "ok": true, "closed": [], "scheduled": [8], "refused": [busy] }));
        let out: Value = serde_json::from_str(&hub_close(&ctx, &json!({ "to": "8" })).unwrap()).unwrap();
        t.join().unwrap();
        assert_eq!(out["ok"], json!(true), "{out}");
        assert_eq!(out["scheduled"], json!([8]));
        assert_eq!(out["refused"], json!([]));
        let note = out["note"].as_str().unwrap();
        assert!(note.starts_with("claude#8 is mid-turn, so its close is scheduled"), "{note}");

        // Mixed: one closed, one scheduled, one really refused.
        let t = answer(json!({ "ok": true, "closed": [5], "scheduled": [8],
            "refused": [busy, { "id": 9, "reason": "no claude#9 is open" }] }));
        let out: Value =
            serde_json::from_str(&hub_close(&ctx, &json!({ "to": ["5", "8", "9"] })).unwrap()).unwrap();
        t.join().unwrap();
        assert_eq!(out["ok"], json!(false));
        assert_eq!(out["refused"].as_array().unwrap().len(), 1);
        let note = out["note"].as_str().unwrap();
        assert!(note.contains("Closed 1 of 3") && note.contains("claude#8 is mid-turn"), "{note}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hub_close_self_schedules_without_asking_the_app() {
        let dir = std::env::temp_dir().join(format!("mulpex-close-self2-{}", new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir, 3);
        let out: Value = serde_json::from_str(&hub_close(&ctx, &json!({ "to": "self" })).unwrap()).unwrap();
        assert_eq!(out["closing_self"], json!(true));
        assert_eq!(out["ok"], json!(true));
        assert_eq!(
            std::fs::read_to_string(crate::closeself_path(&dir, 3)).unwrap(),
            "pending"
        );
        assert!(!dir.join("termreq").exists(), "a self-close must not queue an app request");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `"40"` and `"claude#40"` are one row. Left undeduped, Mulpex would be
    /// asked to close it twice and would answer the second attempt with
    /// "no claude#40 is open" — a refusal reported for a close that worked.
    #[test]
    fn hub_close_dedups_the_same_instance_written_two_ways() {
        let dir = std::env::temp_dir().join(format!("mulpex-close-dedup-{}", new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir, 1);
        let ids = close_targets(&ctx, &json!({ "to": ["40", "claude#40", 41] })).unwrap().ids;
        assert_eq!(ids, vec![40, 41]);
        assert_eq!(close_targets(&ctx, &json!({ "to": 40 })).unwrap().ids, vec![40]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only the sidebar label is flattened, and it stays short.
    #[test]
    fn labels_are_one_short_line() {
        assert_eq!(flatten_label("npm run   dev\n--host"), "npm run dev --host");
        let long = flatten_label(&"x".repeat(200));
        assert_eq!(long.chars().count(), LABEL_MAX_CHARS + 1); // + the ellipsis
        assert!(long.ends_with('…'));
    }

    // -- reading ------------------------------------------------------------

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
            agent: crate::agent::Agent::Claude,
        }
    }

    // -- hub_reply_broadcast --------------------------------------------------

    #[test]
    fn reply_broadcast_needs_an_open_round() {
        let dir = std::env::temp_dir().join(format!("mulpex-bcast-{}", new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir, 4);
        let args = json!({ "id": "abc123", "answer": "I did X.\nLine two — עברית" });
        // No round opened: refused, nothing written.
        assert!(hub_reply_broadcast(&ctx, &args).is_err());
        assert!(!dir.join("broadcast/abc123/4.json").exists());
        // A path in the id is refused outright.
        let bad = json!({ "id": "../x", "answer": "a" });
        assert!(hub_reply_broadcast(&ctx, &bad).is_err());

        let round = crate::broadcast_dir(&dir, "abc123").unwrap();
        std::fs::create_dir_all(&round).unwrap();
        std::fs::write(round.join("open"), "").unwrap();
        hub_reply_broadcast(&ctx, &args).expect("accepted");
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(round.join("4.json")).unwrap()).unwrap();
        assert_eq!(saved["answer"], "I did X.\nLine two — עברית");
        assert_eq!(saved["from"], 4);
        let log = std::fs::read_to_string(dir.join("messages.log")).unwrap();
        assert!(log.contains("claude#4\tMulpex\tI did X.\\nLine two"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- cross-project messaging ---------------------------------------------

    /// Two open projects under one state root, laid out exactly as the app does
    /// it: `<root>/<handle>` per project, `registry.json` alongside them.
    /// Returns (root, ctx for A's claude#2, B's state dir).
    fn two_projects(tag: &str) -> (PathBuf, Ctx, PathBuf) {
        let root = std::env::temp_dir().join(format!("mulpex-xproj-{tag}-{}", new_uuid()));
        let (a_state, b_state) = (root.join("1"), root.join("2"));
        let (a_dir, b_dir) = (root.join("proj-a"), root.join("proj-b"));
        for d in [&a_state, &b_state, &a_dir, &b_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::create_dir_all(a_state.join("inbox")).unwrap();
        std::fs::create_dir_all(b_state.join("inbox")).unwrap();
        // A has claude#1 and claude#2 (me); B has claude#1.
        std::fs::write(a_state.join("instances"), "1\n2\n").unwrap();

        let entry = |name: &str, dir: &PathBuf, state: &PathBuf, ids: &[usize]| ProjectEntry {
            handle: 1,
            name: name.into(),
            dir: dir.to_string_lossy().into_owned(),
            state_dir: state.to_string_lossy().into_owned(),
            instances: ids
                .iter()
                .map(|&id| registry::InstanceEntry {
                    id,
                    status: "waiting".into(),
                    task: String::new(),
                    name: None,
                    name_by: None,
                })
                .collect(),
        };
        let reg = Registry {
            projects: vec![
                entry("proj-a", &a_dir, &a_state, &[1, 2]),
                entry("proj-b", &b_dir, &b_state, &[1]),
            ],
        };
        assert!(Registry::write_if_changed(&root, &reg));

        let ctx = Ctx {
            instance: 2,
            project_dir: a_dir,
            locks_dir: a_state.join("locks"),
            history_dir: a_state.join("history"),
            tasks_dir: a_state.join("tasks"),
            inbox_dir: a_state.join("inbox"),
            waiting_dir: a_state.join("waiting"),
            bg_dir: a_state.join("bg"),
            compacting_dir: a_state.join("compacting"),
            state_dir: a_state,
            agent: crate::agent::Agent::Claude,
        };
        (root, ctx, b_state)
    }

    fn only_file(dir: &Path) -> Value {
        let path = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
            .flatten()
            .next()
            .unwrap_or_else(|| panic!("nothing in {}", dir.display()))
            .path();
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    /// Project A from `two_projects`, rewritten with three live instances and
    /// the given sidebar names — `(id, name, set_by)`.
    fn name_project_a(root: &Path, ctx: &Ctx, b_state: &Path, rows: &[(usize, Option<&str>, &str)]) {
        std::fs::write(ctx.state_dir.join("instances"), "1\n2\n3\n").unwrap();
        let mut reg = Registry::read(root);
        reg.projects[0].instances = rows
            .iter()
            .map(|&(id, name, by)| registry::InstanceEntry {
                id,
                status: "waiting".into(),
                task: String::new(),
                name: name.map(str::to_string),
                name_by: name.map(|_| by.to_string()),
            })
            .collect();
        reg.projects[1].instances[0].name = Some("Reviewer".into());
        reg.projects[1].instances[0].name_by = Some("instance".into());
        assert_eq!(reg.projects[1].state_dir, b_state.to_string_lossy());
        assert!(Registry::write_if_changed(root, &reg));
    }

    /// Peers agree on roles by sidebar name ("only Deployer deploys"); an
    /// instance that cannot see names concludes the role is unfilled and takes
    /// it — which is how warweb shipped to production from the wrong row.
    #[test]
    fn hub_instances_reports_each_rows_sidebar_name_and_who_set_it() {
        let (root, ctx, b_state) = two_projects("names");
        name_project_a(&root, &ctx, &b_state, &[(1, Some("Deployer"), "user"), (2, None, ""), (3, Some("auth fix"), "spawn")]);

        let v: Value = serde_json::from_str(&hub_instances(&ctx)).unwrap();
        let row = |id: u64| v["instances"].as_array().unwrap().iter().find(|r| r["id"] == id).unwrap().clone();
        assert_eq!(row(1)["name"], "Deployer");
        assert_eq!(row(1)["name_set_by"], "user");
        assert_eq!(row(2)["name"], Value::Null);
        assert_eq!(row(2)["name_set_by"], Value::Null);
        assert_eq!(row(3)["name_set_by"], "spawn");
        let other = &v["other_projects"][0]["instances"][0];
        assert_eq!(other["name"], "Reviewer");
        assert_eq!(other["name_set_by"], "instance");

        let block = peers_context(&ctx).unwrap();
        assert!(block.contains("claude#1 \"Deployer\" [waiting]"), "{block}");
        assert!(block.contains("claude#3 \"auth fix\" [waiting]"), "{block}");
        // The source stays out of the per-turn block: it is paid for every prompt.
        assert!(!block.contains("user"), "{block}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An orchestrator with many workers must not push the hook past Claude
    /// Code's limit: tasks are cut to one short line, and the list stops at the
    /// budget with how many were left out.
    #[test]
    fn the_peer_block_stays_within_its_budget() {
        let (root, ctx, _b) = two_projects("budget");
        let ids: Vec<String> = (1..=40).map(|i| i.to_string()).collect();
        std::fs::write(ctx.state_dir.join("instances"), ids.join("\n")).unwrap();
        std::fs::create_dir_all(&ctx.tasks_dir).unwrap();
        for i in 2..=40 {
            std::fs::write(ctx.tasks_dir.join(i.to_string()), format!("step {i}\n{}", "x".repeat(900))).unwrap();
        }
        let full = peers_context(&ctx).unwrap();
        assert!(full.contains("task: \"step 3 xxx"), "{full}");
        assert!(!full.contains(&"x".repeat(200)), "a task is cut short");
        assert!(full.contains("…\""));
        let cut = peers_context_within(&ctx, 2_000).unwrap();
        assert!(cut.chars().count() <= 2_000, "{}", cut.chars().count());
        assert!(cut.contains("more — call mcp__mulpex__hub_instances"), "{cut}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hub_send_reaches_a_row_by_its_sidebar_name() {
        let (root, ctx, b_state) = two_projects("sendname");
        name_project_a(&root, &ctx, &b_state, &[(1, Some("Deployer"), "user"), (2, Some("me"), "instance"), (3, None, "")]);

        let reply: Value =
            serde_json::from_str(&hub_send(&ctx, &json!({ "to": " deployer ", "message": "ship?" })).unwrap()).unwrap();
        assert_eq!(reply["delivered_to"], json!([1]));
        assert_eq!(only_file(&ctx.inbox_dir.join("1"))["body"], "ship?");

        // In a list too, beside a plain number.
        let reply: Value = serde_json::from_str(
            &hub_send(&ctx, &json!({ "to": ["Deployer", "3"], "message": "both" })).unwrap(),
        )
        .unwrap();
        assert_eq!(reply["ok"], true, "{reply}");

        // My own name is not a recipient.
        assert!(hub_send(&ctx, &json!({ "to": "me", "message": "x" })).unwrap_err().contains("your own"));
        // No such name: the address error, plus that no name matched either.
        let e = hub_send(&ctx, &json!({ "to": "Nobody", "message": "x" })).unwrap_err();
        assert!(e.contains("not a valid address") && e.contains("sidebar name"), "{e}");
        // A name in ANOTHER project is not resolved — names are project-local.
        assert!(hub_send(&ctx, &json!({ "to": "Reviewer", "message": "x" })).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A recipient the app has marked deaf still gets the message, and the
    /// sender is told it will not be woken — single, list and hub_instances.
    #[test]
    fn a_deaf_recipient_is_reported_to_the_sender() {
        let (root, ctx, b_state) = two_projects("deaf");
        name_project_a(&root, &ctx, &b_state, &[(1, None, ""), (2, None, ""), (3, None, "")]);
        let mark = crate::deaf_path(&ctx.state_dir, 3);
        std::fs::create_dir_all(mark.parent().unwrap()).unwrap();
        std::fs::write(&mark, "0").unwrap();

        let reply: Value =
            serde_json::from_str(&hub_send(&ctx, &json!({ "to": "3", "message": "hi" })).unwrap()).unwrap();
        assert_eq!(reply["delivered_to"], json!([3]), "still delivered");
        assert_eq!(reply["not_woken"], json!(["claude#3"]), "{reply}");
        assert!(reply["not_woken_note"].as_str().unwrap().contains("NOT be woken"));

        let reply: Value =
            serde_json::from_str(&hub_send(&ctx, &json!({ "to": "1", "message": "hi" })).unwrap()).unwrap();
        assert!(reply.get("not_woken").is_none(), "a listening one is not flagged: {reply}");

        let reply: Value =
            serde_json::from_str(&hub_send(&ctx, &json!({ "to": ["1", "3"], "message": "hi" })).unwrap()).unwrap();
        assert_eq!(reply["not_woken"], json!(["claude#3"]), "{reply}");

        let list: Value = serde_json::from_str(&hub_instances(&ctx)).unwrap();
        let of = |id: u64| list["instances"].as_array().unwrap().iter().find(|e| e["id"] == id).unwrap().clone();
        assert_eq!(of(3)["listener"], "down");
        assert!(of(1).get("listener").is_none(), "unknown is not reported as up");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_sidebar_name_two_rows_share_is_refused_and_lists_them() {
        let (root, ctx, b_state) = two_projects("dupname");
        name_project_a(&root, &ctx, &b_state, &[(1, Some("Deployer"), "user"), (2, None, ""), (3, Some("deployer"), "instance")]);

        let e = hub_send(&ctx, &json!({ "to": "Deployer", "message": "x" })).unwrap_err();
        assert!(e.contains("claude#1") && e.contains("claude#3") && e.contains("nothing was sent"), "{e}");
        assert!(!ctx.inbox_dir.join("1").exists() && !ctx.inbox_dir.join("3").exists());
        // A list aborts whole, like any other malformed entry.
        assert!(hub_send(&ctx, &json!({ "to": ["Deployer", "1"], "message": "x" })).is_err());
        assert!(!ctx.inbox_dir.join("1").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The delivery lands in the OTHER project's own inbox — which is the whole
    /// design: their listener Monitor, their Stop-hook gate and their tab badge
    /// all key off that directory, so nothing downstream needed changing.
    #[test]
    fn a_cross_project_send_lands_in_their_inbox_and_logs_on_both_sides() {
        let (root, ctx, b_state) = two_projects("send");

        let reply = hub_send(
            &ctx,
            &json!({ "to": "proj-b#1", "message": "the shared endpoint is /v2/tokens" }),
        )
        .unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["delivered_to"][0], "proj-b#1");

        // Delivered into B's own inbox, tagged with where it came from.
        let msg = only_file(&b_state.join("inbox").join("1"));
        assert_eq!(msg["from"], 2);
        assert_eq!(msg["from_project"], "proj-a");
        assert_eq!(msg["body"], "the shared endpoint is /v2/tokens");
        // Nothing was written locally — this is not a copy, it is a delivery.
        assert!(!ctx.inbox_dir.join("1").exists());

        // Both feeds carry it, with the same route on each. Logging only where
        // hub_send ran would leave B's unread badge climbing with nothing in its
        // reader to explain it.
        for log in [
            ctx.state_dir.join("messages.log"),
            b_state.join("messages.log"),
        ] {
            let line = std::fs::read_to_string(&log).unwrap();
            let cols: Vec<&str> = line.trim_end().split('\t').collect();
            assert_eq!(cols.len(), 4, "{line}");
            assert_eq!(cols[1], "proj-a#2");
            assert_eq!(cols[2], "proj-b#1");
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    /// The sender label IS the reply address, for all three kinds of sender.
    #[test]
    fn a_senders_label_is_an_address_you_can_reply_to() {
        assert_eq!(sender_label(&json!({ "from": 2 })), "claude#2");
        assert_eq!(
            sender_label(&json!({ "from": 2, "from_project": "cloud" })),
            "cloud#2"
        );
        // A remote claude has no instance id; it must not be given a peer number
        // that does not exist.
        assert_eq!(
            sender_label(&json!({ "from": 0, "from_terminal": 4 })),
            "term#4 (remote claude)"
        );
        // The app itself is "Mulpex", never a "claude#0" to reply to.
        assert_eq!(sender_label(&json!({ "from": 0, "from_app": true })), "Mulpex");
        assert_eq!(
            sender_label(&json!({ "from": 0, "from_script": "slack-bridge" })),
            "slack-bridge (script)"
        );
        // And the two local forms both parse back as addresses.
        assert_eq!(registry::parse_address("claude#2").unwrap(), Address::Local(2));
        assert!(matches!(
            registry::parse_address("cloud#2").unwrap(),
            Address::Foreign { id: 2, .. }
        ));
    }

    #[test]
    fn a_local_send_still_writes_a_bare_id_and_one_log_line() {
        let (root, ctx, b_state) = two_projects("local");
        hub_send(&ctx, &json!({ "to": "claude#1", "message": "hi" })).unwrap();

        let msg = only_file(&ctx.inbox_dir.join("1"));
        assert_eq!(msg["from"], 2);
        assert!(msg.get("from_project").is_none(), "a local send stays local");
        let line = std::fs::read_to_string(ctx.state_dir.join("messages.log")).unwrap();
        let cols: Vec<&str> = line.trim_end().split('\t').collect();
        assert_eq!((cols[1], cols[2]), ("claude#2", "claude#1"));
        assert!(!b_state.join("messages.log").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Every refusal names what to do instead — a send that silently went nowhere
    /// would be a wrong answer, and a model branches on these.
    #[test]
    fn cross_project_refusals_say_what_to_do_instead() {
        let (root, ctx, _b) = two_projects("refuse");
        let err = |to: &str| hub_send(&ctx, &json!({ "to": to, "message": "x" })).unwrap_err();

        assert!(err("nope#1").contains("proj-b"), "unknown project lists what is open");
        let gone = err("proj-b#9");
        assert!(gone.contains("proj-b#9"), "{gone}");
        assert!(gone.contains("proj-b#1"), "names who IS running there: {gone}");
        assert!(err("term#3").contains("hub_terminal_send"));
        assert!(err("proj-b#all").contains("project-local"));
        assert!(err("claude#9").contains("not a running instance"));

        let _ = std::fs::remove_dir_all(&root);
    }

    fn log_lines(path: &Path) -> Vec<Vec<String>> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(|l| l.split('\t').map(String::from).collect())
            .collect()
    }

    /// A list reaches exactly the instances named — each told who else got it,
    /// addressed from its own side — and each project's feed gets ONE line.
    #[test]
    fn a_list_send_reaches_only_those_named_and_tells_each_who_else() {
        let (root, ctx, b_state) = two_projects("list-send");
        // A: claude#1, #2 (me), #3, #4.
        std::fs::write(ctx.state_dir.join("instances"), "1\n2\n3\n4\n").unwrap();

        let reply = hub_send(
            &ctx,
            &json!({ "to": ["1", "claude#3", 1, "proj-b#1"], "message": "auth moved" }),
        )
        .unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["delivered_to"], json!(["claude#1", "claude#3", "proj-b#1"]));
        assert!(reply.get("skipped").is_none(), "{reply}");
        assert!(reply["note"].as_str().unwrap().contains("proj-a#2"));

        // claude#4 was not named, so it hears nothing.
        assert!(!ctx.inbox_dir.join("4").exists());
        // "1" twice is one delivery.
        assert_eq!(std::fs::read_dir(ctx.inbox_dir.join("1")).unwrap().count(), 1);

        let one = only_file(&ctx.inbox_dir.join("1"));
        assert_eq!(one["body"], "auth moved", "the body stays raw for mark_unread");
        assert_eq!(one["cc"], json!(["claude#3", "proj-b#1"]));
        let theirs = only_file(&b_state.join("inbox").join("1"));
        assert_eq!(theirs["from_project"], "proj-a");
        assert_eq!(theirs["cc"], json!(["proj-a#1", "proj-a#3"]));

        let mine = log_lines(&ctx.state_dir.join("messages.log"));
        assert_eq!(mine.len(), 1);
        assert_eq!((mine[0][1].as_str(), mine[0][2].as_str()), ("claude#2", "claude#1, claude#3, proj-b#1"));
        let b_log = log_lines(&b_state.join("messages.log"));
        assert_eq!(b_log.len(), 1);
        assert_eq!((b_log[0][1].as_str(), b_log[0][2].as_str()), ("proj-a#2", "proj-a#1, proj-a#3, claude#1"));

        // The receiver reads who else got it.
        let got = take_inbox(&ctx, 3);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1, "claude#2");
        assert_eq!(got[0].2, "[also sent to: claude#1, proj-b#1]\nauth moved");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// A closed instance in the list doesn't sink the send: the rest get it and
    /// the reply says who didn't. Mistakes in the list do abort it.
    #[test]
    fn a_list_send_skips_the_closed_and_refuses_mistakes() {
        let (root, ctx, _b) = two_projects("list-skip");

        let reply = hub_send(&ctx, &json!({ "to": ["1", "9", "2", "proj-b#7"], "message": "x" }))
            .unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["delivered_to"], json!(["claude#1"]));
        let skipped = reply["skipped"].as_array().unwrap();
        assert_eq!(skipped.len(), 3, "{reply}");
        assert!(skipped[0]["reason"].as_str().unwrap().contains("not a running instance"));
        assert!(skipped[1]["reason"].as_str().unwrap().contains("you"));
        // A single recipient left: no cc to show.
        assert!(only_file(&ctx.inbox_dir.join("1")).get("cc").is_none());
        assert_eq!(take_inbox(&ctx, 1)[0].2, "x");

        let err = |to: Value| hub_send(&ctx, &json!({ "to": to, "message": "x" })).unwrap_err();
        assert!(err(json!(["1", "all"])).contains("cannot go inside a list"));
        assert!(err(json!([])).contains("empty"));
        assert!(err(json!(["1", true])).contains("not an address"));
        assert!(err(json!(["9", "proj-b#7"])).contains("nothing was sent"));
        // None of the refusals wrote anything.
        assert_eq!(std::fs::read_dir(ctx.inbox_dir.join("1")).unwrap().count(), 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Discovery: the only way an instance learns a cross-project address exists.
    #[test]
    fn hub_instances_reports_the_other_projects_with_usable_addresses() {
        let (root, ctx, _b) = two_projects("list");
        let v: Value = serde_json::from_str(&hub_instances(&ctx)).unwrap();

        assert_eq!(v["project"], "proj-a");
        assert_eq!(v["your_address"], "proj-a#2");
        assert_eq!(v["instances"][0]["address"], "claude#1");
        let others = v["other_projects"].as_array().unwrap();
        assert_eq!(others.len(), 1, "my own project must not be listed");
        assert_eq!(others[0]["project"], "proj-b");
        assert_eq!(others[0]["instances"][0]["address"], "proj-b#1");
        // Terminals never cross the boundary.
        assert!(others[0].get("terminals").is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// With one project open, nothing about this feature shows up.
    #[test]
    fn a_single_project_sees_no_cross_project_noise() {
        // Own state ROOT, so the registry we read is definitely the one we didn't
        // write — `read_for` climbs to the parent, which for `tmpdir` would be the
        // shared temp dir.
        let root = tmpdir("xproj-solo");
        let dir = root.join("1");
        std::fs::create_dir_all(dir.join("inbox")).unwrap();
        let ctx = test_ctx(&dir, 1);
        std::fs::write(dir.join("instances"), "1\n").unwrap();

        let v: Value = serde_json::from_str(&hub_instances(&ctx)).unwrap();
        assert_eq!(v["other_projects"].as_array().unwrap().len(), 0);
        assert!(peers_context(&ctx).is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Write a terminal log + screen the way `vtgrid::Recorder` would.
    fn fake_terminal(ctx: &Ctx, id: usize, log: &str, screen: &str) {
        let dir = terminals_dir(ctx);
        std::fs::create_dir_all(&dir).unwrap();
        let header = crate::termlog::format_header(&crate::termlog::Header {
            base: 0,
            last_out_ms: now_ms(),
            exited: false,
        });
        std::fs::write(dir.join(format!("{id}.log")), format!("{header}{log}")).unwrap();
        std::fs::write(dir.join(format!("{id}.screen")), screen).unwrap();
    }

    fn tmpdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mulpex-mcp-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    // -- remote peers -------------------------------------------------------

    /// A remote terminal hosts a claude, not a shell, so input must never be
    /// wrapped in the completion sentinel. In the field this appended
    /// `; printf '\n__MPX_DONE_…' "$?"` to the end of the task text the remote
    /// claude read as its prompt.
    #[test]
    fn input_to_a_remote_claude_is_never_wrapped_in_shell_plumbing() {
        // Exactly the shape that gets tracked for a shell: submitted, one line,
        // at an idle prompt.
        assert_eq!(
            mark_action(true, "fix the bug in auth.ts", "", Some(true), false),
            Mark::Track,
            "a shell command should still be tracked"
        );
        assert_eq!(
            mark_action(true, "fix the bug in auth.ts", "", Some(true), true),
            Mark::Clear,
            "a remote claude must never get the sentinel"
        );
        // And no combination brings it back.
        for submit in [true, false] {
            for idle in [Some(true), Some(false), None] {
                assert_eq!(
                    mark_action(submit, "anything", "", idle, true),
                    Mark::Clear,
                    "submit={submit} idle={idle:?}"
                );
            }
        }
    }


    /// Typing a launch command into a terminal that is mid-command feeds it to
    /// whatever is running, not to a shell — the same mistake as appending
    /// `; printf …` to a heredoc terminator.
    #[test]
    fn launching_into_a_busy_terminal_is_refused() {
        let dir = tmpdir("remote-busy");
        let ctx = test_ctx(&dir, 1);
        fake_terminal(&ctx, 3, "", "   Compiling mulpex v0.6.0\n   Compiling serde v1.0");

        let err = launch_into_existing(&ctx, 3, "ssh somewhere").unwrap_err();
        assert!(err.contains("shell prompt"), "unhelpful refusal: {err}");
        assert!(err.contains("Compiling"), "the refusal does not show what it saw: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Launching into a terminal that already holds a claude would type the
    /// command into *its* prompt — a whole conversation's worth of confusion.
    #[test]
    fn launching_into_a_terminal_that_already_runs_claude_is_refused() {
        let dir = tmpdir("remote-occupied");
        let ctx = test_ctx(&dir, 1);
        let tui = format!("{}\n❯ \n{}", "─".repeat(40), "─".repeat(40));
        fake_terminal(&ctx, 4, "", &tui);

        let err = launch_into_existing(&ctx, 4, "ssh somewhere").unwrap_err();
        assert!(
            err.contains("already has a Claude Code session"),
            "wrong refusal: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unknown_or_exited_terminal_is_refused_by_name() {
        let dir = tmpdir("remote-gone");
        let ctx = test_ctx(&dir, 1);
        assert!(launch_into_existing(&ctx, 9, "x").unwrap_err().contains("no term#9"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A read of a remote terminal reports the signal and hides the marker: the
    /// wire protocol is Mulpex's, and a model that saw it could forge a wake.
    #[test]
    fn reading_a_remote_reports_its_signal_and_hides_the_marker() {
        let dir = tmpdir("remote-read");
        let ctx = test_ctx(&dir, 1);
        let token = "beefcafe";
        crate::remote::RemoteMeta {
            token: token.into(),
            ssh_target: "root@vm".into(),
            opener: 1,
        }
        .write(&ctx.state_dir, 5)
        .unwrap();
        let marker = format!(
            "{} {token} question Which database should staging use?{}",
            crate::remote::SIG_OPEN,
            crate::remote::SIG_CLOSE
        );
        fake_terminal(&ctx, 5, &format!("I need a decision.\n{marker}\n"), &marker);

        let reply: Value =
            serde_json::from_str(&hub_terminal_read(&ctx, &json!({"id": 5})).unwrap()).unwrap();
        assert_eq!(reply["remote_claude"], json!(true));
        assert_eq!(reply["remote_signal"], json!("question"));
        assert_eq!(
            reply["remote_summary"],
            json!("Which database should staging use?")
        );
        assert_eq!(reply["ssh_target"], json!("root@vm"));
        for channel in ["new_output", "current_screen"] {
            let shown = reply[channel].as_str().unwrap();
            assert!(!shown.contains(token), "the token leaked into {channel}: {shown:?}");
            assert!(
                !shown.contains(crate::remote::SIG_OPEN),
                "the marker leaked into {channel}: {shown:?}"
            );
        }
        assert!(reply["new_output"].as_str().unwrap().contains("I need a decision."));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The bug the field hit on its FIRST read of a terminal: `echo test` had
    /// run, `test` was plainly on `current_screen`, and `new_output` was `""`.
    /// A row reaches the history only when it scrolls off the top, so a short
    /// command produces no history at all — and silence then looks exactly like
    /// success. `screen_changed` / `nothing_new` are what tell the two apart.
    #[test]
    fn an_empty_new_output_says_whether_anything_actually_happened() {
        let dir = tmpdir("screen-changed");
        let ctx = test_ctx(&dir, 1);
        // Nothing has scrolled; the whole story is on screen.
        fake_terminal(&ctx, 1, "", "$ echo test\ntest\n$ ");

        let reply: Value =
            serde_json::from_str(&hub_terminal_read(&ctx, &json!({"id": 1})).unwrap()).unwrap();
        assert_eq!(reply["new_output"], json!(""));
        assert_eq!(
            reply["screen_changed"],
            json!(true),
            "the first read of a terminal with something on screen must say so"
        );
        assert!(reply.get("nothing_new").is_none(), "{reply}");

        // Read again with nothing at all having happened.
        let reply: Value =
            serde_json::from_str(&hub_terminal_read(&ctx, &json!({"id": 1})).unwrap()).unwrap();
        assert_eq!(reply["screen_changed"], json!(false));
        assert_eq!(reply["nothing_new"], json!(true));

        // The screen moves: no new history, but this is emphatically not nothing.
        fake_terminal(&ctx, 1, "", "$ echo test\ntest\n$ date\nMon\n$ ");
        let reply: Value =
            serde_json::from_str(&hub_terminal_read(&ctx, &json!({"id": 1})).unwrap()).unwrap();
        assert_eq!(reply["new_output"], json!(""));
        assert_eq!(reply["screen_changed"], json!(true));
        assert!(reply.get("nothing_new").is_none(), "{reply}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn fake_frames(ctx: &Ctx, id: usize, frames: &[(u64, &str)]) {
        let mut out = String::new();
        for (at, text) in frames {
            out.push_str(&format!("--- MPXF {at} {}\n{text}", text.len()));
        }
        std::fs::write(terminals_dir(ctx).join(format!("{id}.frames")), out).unwrap();
    }

    /// A full-screen program repaints in place, so nothing it draws ever scrolls
    /// and `new_output` is empty BY DESIGN — the reader had no way to know a
    /// history existed at all. The frames ARE that history, so they come back
    /// unasked (only what this reader has not seen), and `full: true` asks for
    /// the whole retained set.
    #[test]
    fn a_full_screen_program_hands_back_the_screens_you_have_not_seen() {
        let dir = tmpdir("frames-read");
        let ctx = test_ctx(&dir, 1);
        fake_terminal(&ctx, 6, "", "third screen");
        fake_frames(
            &ctx,
            6,
            &[(1000, "first screen"), (2000, "second screen"), (3000, "third screen")],
        );

        // Never read it before: everything retained is unseen, capped at the
        // small automatic number.
        let reply: Value =
            serde_json::from_str(&hub_terminal_read(&ctx, &json!({"id": 6})).unwrap()).unwrap();
        let frames = reply["frames"].as_array().unwrap();
        assert_eq!(frames.len(), 3, "{reply}");
        assert_eq!(frames[0]["screen"], json!("first screen"), "oldest first");
        assert_eq!(frames[2]["screen"], json!("third screen"));
        assert!(reply.get("nothing_new").is_none(), "frames are news: {reply}");

        // Read again with nothing added: no frames, and now genuinely nothing.
        let reply: Value =
            serde_json::from_str(&hub_terminal_read(&ctx, &json!({"id": 6})).unwrap()).unwrap();
        assert!(reply.get("frames").is_none(), "{reply}");
        assert_eq!(reply["nothing_new"], json!(true));

        // The program draws something new: only that comes back.
        fake_frames(
            &ctx,
            6,
            &[
                (1000, "first screen"),
                (2000, "second screen"),
                (3000, "third screen"),
                (4000, "fourth screen"),
            ],
        );
        let reply: Value =
            serde_json::from_str(&hub_terminal_read(&ctx, &json!({"id": 6})).unwrap()).unwrap();
        let frames = reply["frames"].as_array().unwrap();
        assert_eq!(frames.len(), 1, "{reply}");
        assert_eq!(frames[0]["screen"], json!("fourth screen"));

        // `full: true` re-reads everything, cursor or no cursor.
        let reply: Value =
            serde_json::from_str(&hub_terminal_read(&ctx, &json!({"id": 6, "full": true})).unwrap())
                .unwrap();
        assert_eq!(reply["frames"].as_array().unwrap().len(), 4, "{reply}");

        // …and `frames` caps it.
        let reply: Value = serde_json::from_str(
            &hub_terminal_read(&ctx, &json!({"id": 6, "full": true, "frames": 2})).unwrap(),
        )
        .unwrap();
        let frames = reply["frames"].as_array().unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1]["screen"], json!("fourth screen"), "kept the newest");

        // The frame cursor is per reader, like the others.
        let other = test_ctx(&dir, 2);
        let reply: Value =
            serde_json::from_str(&hub_terminal_read(&other, &json!({"id": 6})).unwrap()).unwrap();
        assert_eq!(
            reply["frames"].as_array().unwrap().len(),
            3,
            "instance 2 has seen none of them: {reply}"
        );
        assert_eq!(reply["more_frames"], json!(1), "and it is told so: {reply}");

        // An ordinary shell has no frames at all and says nothing about them.
        fake_terminal(&ctx, 7, "some output\n", "$ ");
        let reply: Value =
            serde_json::from_str(&hub_terminal_read(&ctx, &json!({"id": 7})).unwrap()).unwrap();
        assert!(reply.get("frames").is_none(), "{reply}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The frame log is length-prefixed rather than delimiter-separated, because
    /// the payload is arbitrary screen content: a full-screen program can draw
    /// the marker itself, and a format that searches for it would split a frame
    /// in half at the program's whim.
    #[test]
    fn a_frame_containing_the_marker_is_still_read_as_one_frame() {
        let dir = tmpdir("frames-marker");
        let ctx = test_ctx(&dir, 1);
        std::fs::create_dir_all(terminals_dir(&ctx)).unwrap();
        let hostile = "--- MPXF 999 5\nnot a real frame at all";
        fake_frames(&ctx, 1, &[(1000, hostile), (2000, "after")]);
        let frames = read_frames(&ctx, 1);
        assert_eq!(frames.len(), 2, "the drawn marker split a frame");
        assert_eq!(frames[0].text, hostile);
        assert_eq!(frames[1].text, "after");

        // A truncated tail (a trim caught mid-write) ends the walk instead of
        // poisoning the whole read.
        std::fs::write(
            terminals_dir(&ctx).join("1.frames"),
            "--- MPXF 1000 5\nhello--- MPXF 2000 99\nshort",
        )
        .unwrap();
        let frames = read_frames(&ctx, 1);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].text, "hello");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The naming tool validates before it ever reaches Mulpex — an empty label
    /// would otherwise cost a whole request round-trip to be told no, and
    /// `hub_terminal_name` is offered as the fix for `name: null`, not as a way
    /// to set one.
    #[test]
    fn naming_a_terminal_needs_an_id_and_a_real_label() {
        let dir = tmpdir("term-name-args");
        let ctx = test_ctx(&dir, 1);
        assert!(hub_terminal_name(&ctx, &json!({"name": "x"}))
            .unwrap_err()
            .contains("missing 'id'"));
        assert!(hub_terminal_name(&ctx, &json!({"id": 4}))
            .unwrap_err()
            .contains("missing 'name'"));
        assert!(hub_terminal_name(&ctx, &json!({"id": 4, "name": "   "}))
            .unwrap_err()
            .contains("missing 'name'"));
        // The tool is actually reachable — a name only in the dispatch match or
        // only in the tool list is the classic half-wired case here.
        let listed: Vec<String> = tool_defs()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_owned))
            .collect();
        assert!(listed.contains(&"hub_terminal_name".to_string()), "{listed:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `hub_board` forwards the call with the CALLER's identity stamped on it,
    /// and is both listed and dispatched.
    #[test]
    fn board_forwards_as_the_caller() {
        let dir = tmpdir("board");
        let ctx = test_ctx(&dir, 3);
        assert!(hub_board(&ctx, &json!({})).unwrap_err().contains("action"));

        // Play the app: answer the one request that appears.
        let req_dir = dir.join("termreq");
        let app = std::thread::spawn(move || {
            for _ in 0..100 {
                if let Some(req) = std::fs::read_dir(&req_dir).ok().and_then(|mut d| {
                    d.find_map(|e| e.ok().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")))
                }) {
                    let body: Value = serde_json::from_str(&std::fs::read_to_string(&req).unwrap()).unwrap();
                    std::fs::remove_file(&req).unwrap();
                    std::fs::write(
                        req.with_extension("done"),
                        json!({"ok": true, "note": "moved #1"}).to_string(),
                    )
                    .unwrap();
                    return body;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            panic!("no request");
        });
        let out = hub_board(&ctx, &json!({"action": "move", "id": 1, "column": "Done", "from": 9})).unwrap();
        let sent = app.join().unwrap();
        assert_eq!(sent["op"], "board");
        assert_eq!(sent["from"], 3, "the caller's identity, never its own claim");
        assert_eq!(out, r#"{"done":"moved #1"}"#);

        let listed: Vec<String> = tool_defs()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_owned))
            .collect();
        assert!(listed.contains(&"hub_board".to_string()), "{listed:?}");
        assert!(!listed.contains(&"hub_todo".to_string()), "{listed:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `running` only ever meant "the shell process is alive", which is not the
    /// question — a shell at its prompt and a shell three minutes into a build
    /// both report it. `command_running` and `cwd` answer the real one, and an
    /// unreadable terminal omits them rather than guessing: "not known" must
    /// never arrive disguised as "no".
    #[test]
    fn a_read_says_whether_a_command_is_running_and_where() {
        let dir = tmpdir("term-meta");
        let ctx = test_ctx(&dir, 1);
        fake_terminal(&ctx, 1, "", "$ ");
        fake_terminal(&ctx, 2, "", "$ ");

        // No manifest at all: nothing is invented.
        let reply: Value =
            serde_json::from_str(&hub_terminal_read(&ctx, &json!({"id": 1})).unwrap()).unwrap();
        assert_eq!(reply["running"], json!(true), "the shell is still alive");
        assert!(reply.get("command_running").is_none(), "{reply}");
        assert!(reply.get("cwd").is_none(), "{reply}");

        std::fs::write(
            terminals_dir(&ctx).join("meta"),
            r#"{"1":{"command_running":true,"cwd":"/Users/x/cloud"}}"#,
        )
        .unwrap();
        let reply: Value =
            serde_json::from_str(&hub_terminal_read(&ctx, &json!({"id": 1})).unwrap()).unwrap();
        assert_eq!(reply["command_running"], json!(true));
        assert_eq!(reply["cwd"], json!("/Users/x/cloud"));
        assert_eq!(reply["running"], json!(true), "`running` keeps its meaning");

        // A terminal missing from the manifest still says nothing about itself.
        let reply: Value =
            serde_json::from_str(&hub_terminal_read(&ctx, &json!({"id": 2})).unwrap()).unwrap();
        assert!(reply.get("command_running").is_none(), "{reply}");

        // hub_instances carries the same facts, so an instance does not have to
        // read every terminal to see which one is busy.
        std::fs::write(
            terminals_dir(&ctx).join("index"),
            "1\trunning\tdev server\n2\trunning\t\n",
        )
        .unwrap();
        let list = terminal_list(&ctx);
        let first = list.iter().find(|t| t["id"] == json!(1)).unwrap();
        assert_eq!(first["command_running"], json!(true));
        assert_eq!(first["cwd"], json!("/Users/x/cloud"));
        let second = list.iter().find(|t| t["id"] == json!(2)).unwrap();
        assert!(second.get("cwd").is_none(), "{second}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The mark is per READER, exactly like the cursor — one instance reading a
    /// terminal must not make another instance's next read look unchanged.
    #[test]
    fn the_screen_mark_is_per_reader() {
        let dir = tmpdir("screen-mark-reader");
        let one = test_ctx(&dir, 1);
        let two = test_ctx(&dir, 2);
        fake_terminal(&one, 1, "", "$ echo test\ntest\n$ ");

        let a: Value =
            serde_json::from_str(&hub_terminal_read(&one, &json!({"id": 1})).unwrap()).unwrap();
        assert_eq!(a["screen_changed"], json!(true));
        let b: Value =
            serde_json::from_str(&hub_terminal_read(&two, &json!({"id": 1})).unwrap()).unwrap();
        assert_eq!(
            b["screen_changed"],
            json!(true),
            "instance 2 had never looked at this terminal"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An empty screen that stays empty is the one case where `new_output: ""`
    /// really does mean nothing happened — and a terminal nobody has ever read
    /// must not claim its blank screen is news.
    #[test]
    fn a_blank_screen_is_not_reported_as_a_change() {
        let dir = tmpdir("screen-blank");
        let ctx = test_ctx(&dir, 1);
        fake_terminal(&ctx, 1, "", "   \n\n");
        let reply: Value =
            serde_json::from_str(&hub_terminal_read(&ctx, &json!({"id": 1})).unwrap()).unwrap();
        assert_eq!(reply["screen_changed"], json!(false));
        assert_eq!(reply["nothing_new"], json!(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A timed-out wait consumes nothing, and that has to include the screen
    /// mark: recording a screen the caller was never shown would make the retry
    /// report an unchanged screen and lose the output for good.
    #[test]
    fn a_timed_out_wait_does_not_swallow_the_screen_either() {
        let dir = tmpdir("screen-timeout");
        let ctx = test_ctx(&dir, 1);
        // A tracked command that never prints its marker: the wait is for
        // completion, and it will time out.
        fake_terminal(&ctx, 1, "", "$ sleep 30\n");
        std::fs::write(mark_path(&ctx, 1), "7").unwrap();

        let reply: Value = serde_json::from_str(
            &hub_terminal_read(&ctx, &json!({"id": 1, "wait_ms": 300})).unwrap(),
        )
        .unwrap();
        assert_eq!(reply["timed_out"], json!(true));
        assert_eq!(reply["screen_changed"], json!(true));

        // The retry still sees it, because nothing was consumed.
        let reply: Value = serde_json::from_str(
            &hub_terminal_read(&ctx, &json!({"id": 1, "wait_ms": 300})).unwrap(),
        )
        .unwrap();
        assert_eq!(
            reply["screen_changed"],
            json!(true),
            "the timed-out read recorded a screen it never handed over"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The screen is the primary channel for a caller that prefixes `clear;`, so
    /// it gets the same marker-stripping as the scrolled-off history.
    #[test]
    fn the_current_screen_has_no_plumbing_in_it() {
        let dir = tmpdir("screen");
        let ctx = test_ctx(&dir, 1);
        let screen = format!(
            "$ ls{}\nfile.txt\n__MPX_DONE_7_0__\n$ ",
            "; printf '\\n__MPX_DONE_7_%s__\\n' \"$?\""
        );
        fake_terminal(&ctx, 1, "", &screen);

        let reply: Value =
            serde_json::from_str(&hub_terminal_read(&ctx, &json!({"id": 1})).unwrap()).unwrap();
        let shown = reply["current_screen"].as_str().unwrap();
        assert!(!shown.contains("printf"), "plumbing on screen: {shown:?}");
        assert!(!shown.contains(DONE_PREFIX), "marker on screen: {shown:?}");
        assert!(shown.contains("file.txt"), "real output lost: {shown:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With a command in flight, `wait_ms` waits for it to FINISH — returning on
    /// its first byte of output is what made real reads come back mid-command.
    /// With nothing tracked there is no completion to wait for, so any new
    /// output ends the wait. The reply says which, so a caller never guesses.
    #[test]
    fn wait_ms_waits_for_the_command_when_one_is_tracked() {
        let dir = tmpdir("wait");
        let ctx = test_ctx(&dir, 1);
        fake_terminal(&ctx, 1, "building…\n", "");

        // Nothing tracked: the wait is for output, and there is already output
        // this reader has not seen — so it must return now, not sit out the
        // window waiting for *more*.
        let started = now_ms();
        let reply: Value = serde_json::from_str(
            &hub_terminal_read(&ctx, &json!({"id": 1, "wait_ms": 5000})).unwrap(),
        )
        .unwrap();
        assert_eq!(reply["waited_for"], "output");
        assert!(reply.get("timed_out").is_none());
        assert!(
            now_ms() - started < 500,
            "blocked despite having unread output in hand"
        );

        // Now track a command that has not printed its marker.
        std::fs::write(mark_path(&ctx, 1), "7").unwrap();
        let reply: Value = serde_json::from_str(
            &hub_terminal_read(&ctx, &json!({"id": 1, "wait_ms": 400})).unwrap(),
        )
        .unwrap();
        assert_eq!(reply["waited_for"], "completion");
        assert_eq!(reply["timed_out"], json!(true));
        assert!(reply.get("command_finished").is_none());
        assert!(now_ms() - started >= 400, "the wait did not actually block");

        // Once the marker lands, the same call returns the exit code.
        fake_terminal(&ctx, 1, "building…\n__MPX_DONE_7_2__\n", "");
        let reply: Value = serde_json::from_str(
            &hub_terminal_read(&ctx, &json!({"id": 1, "wait_ms": 1000})).unwrap(),
        )
        .unwrap();
        assert_eq!(reply["command_finished"], json!(true));
        assert_eq!(reply["exit_code"], json!(2));
        assert!(reply.get("timed_out").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `full` used to silently disable the wait, and the schema did not say so.
    #[test]
    fn full_reads_can_wait_too() {
        let dir = tmpdir("full");
        let ctx = test_ctx(&dir, 1);
        fake_terminal(&ctx, 1, "out\n", "");
        std::fs::write(mark_path(&ctx, 1), "7").unwrap();

        let started = now_ms();
        let reply: Value = serde_json::from_str(
            &hub_terminal_read(&ctx, &json!({"id": 1, "wait_ms": 400, "full": true})).unwrap(),
        )
        .unwrap();
        assert_eq!(reply["waited_for"], "completion");
        assert!(now_ms() - started >= 400, "full read did not wait");
        assert!(reply["new_output"].as_str().unwrap().contains("out"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn role(id: usize, name: &str, held: bool, worker: Option<&str>) -> crate::roles::RoleEntry {
        crate::roles::RoleEntry {
            slug: name.to_lowercase(),
            name: name.into(),
            desc: "ships it".into(),
            id,
            held,
            dir: format!("mulpex/roles/{}", name.to_lowercase()),
            worker_agent: worker.map(str::to_string),
        }
    }

    /// Mail to a role nobody is on is kept and the reply says so; a closed row
    /// that is no role is still refused, and a broadcast skips empty roles.
    #[test]
    fn mail_to_an_empty_role_is_kept_by_name_or_number() {
        let dir = tmpdir("role-mail");
        let ctx = test_ctx(&dir, 1);
        crate::roles::write(&ctx.state_dir, &[role(7, "Deployer", false, None)]);
        for to in ["Deployer", "deployer", "7", "claude#7"] {
            let r: Value = serde_json::from_str(&hub_send(&ctx, &json!({"to": to, "message": "hi"})).unwrap()).unwrap();
            assert_eq!(r["ok"], json!(true), "{to}: {r}");
            assert!(r["waits_for_start_note"].as_str().unwrap().contains("Deployer"), "{r}");
        }
        assert_eq!(std::fs::read_dir(ctx.inbox_dir.join("7")).unwrap().count(), 4);
        let r: Value = serde_json::from_str(&hub_send(&ctx, &json!({"to": ["7"], "message": "hi"})).unwrap()).unwrap();
        assert!(r.get("waits_for_start").is_some() && r.get("skipped").is_none(), "{r}");
        assert!(hub_send(&ctx, &json!({"to": "8", "message": "hi"})).unwrap_err().contains("closed"));
        let all: Value = serde_json::from_str(&hub_send(&ctx, &json!({"to": "all", "message": "hi"})).unwrap()).unwrap();
        assert_ne!(all["delivered_to"], json!([7]), "{all}");
        let seen: Value = serde_json::from_str(&hub_instances(&ctx)).unwrap();
        assert_eq!(seen["empty_roles"][0]["name"], json!("Deployer"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_role_name_belongs_to_the_role() {
        let dir = tmpdir("role-name");
        crate::roles::write(&test_ctx(&dir, 1).state_dir, &[role(7, "Deployer", true, None)]);
        let other = test_ctx(&dir, 2);
        assert!(hub_set_name(&other, &json!({"name": "deployer"})).unwrap_err().contains("role"));
        assert!(!crate::name_request_path(&other.state_dir, 2).exists());
        let holder = test_ctx(&dir, 7);
        let r: Value = serde_json::from_str(&hub_set_name(&holder, &json!({"name": "x"})).unwrap()).unwrap();
        assert_eq!(r["refused"], json!(true));
        assert!(!crate::name_request_path(&holder.state_dir, 7).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_role_tool_forwards_known_actions_only() {
        let dir = tmpdir("role-tool");
        let ctx = test_ctx(&dir, 1);
        assert!(hub_role(&ctx, &json!({"action": "create"})).unwrap_err().contains("draft"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
