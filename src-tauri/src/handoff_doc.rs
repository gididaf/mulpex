//! The handoff doc behind ⌘⌥S Continue in Codex / Claude (`handoff.rs`): the
//! source agent's hidden fork writes a doc (`mulpex/saves/<slug>.md`, Hebrew
//! title/description + English body) that the other agent starts from, plus the
//! local `save-links.tsv` that ties a conversation to its doc. Also the
//! headless-run helpers several features share (`failure_reason`,
//! `result_text`, `transcript_path`, `repo_root`, `git`).
//!
//! Until 2026-11-30 this was ⌘S Save Session too: a three-step Opus pipeline
//! (write / check / fix) turning a conversation into such a doc. ⌘S now copies
//! the conversation itself into the repo (`saves.rs`); only the handoff still
//! writes docs.

use std::collections::HashSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use mulpex_core::agent::Agent;
use serde::Deserialize;

use crate::claude_bin;
use crate::headless::{self, Job};
use crate::snapshot::ProjectHandle;

const WRITE_PROMPT: &str = include_str!("save_prompts/write.md");

/// Appended to the write prompt when ⌘S lands on an instance that already has a
/// save (it was loaded from one, or saved before): one current doc replaces the
/// old one, so nothing still true is lost to a conversation that never saw it.
const UPDATE_NOTE: &str = "This work was saved before, and that doc is below. It may have \
been written from an earlier conversation, so it can hold things this conversation never saw. \
Produce ONE current doc that replaces it: keep everything from it that is still relevant, \
update what changed, and drop what is no longer true. Keep its `slug`.";

/// Per step. A fork re-reads the whole conversation and then explores the repo;
/// the measured steps took 30–70 s, so this only catches a hung child.
pub(crate) const STEP_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Where saves live, relative to the repo root.
pub const SAVES_DIR: &str = "mulpex/saves";

/// Instances with a save in flight, so a second ⌘S is refused instead of
/// racing the first one to the same slug.
static RUNNING: Mutex<Option<HashSet<(ProjectHandle, usize)>>> = Mutex::new(None);

/// Claim (handle, id) for a save or a handoff; false when one is under way.
pub(crate) fn claim(handle: ProjectHandle, id: usize) -> bool {
    RUNNING.lock().unwrap().get_or_insert_with(HashSet::new).insert((handle, id))
}

/// Release what [`claim`] took.
pub(crate) fn release(handle: ProjectHandle, id: usize) {
    if let Some(running) = RUNNING.lock().unwrap().as_mut() {
        running.remove(&(handle, id));
    }
}

/// What the fork returns. `body` is the English doc; the rest is the header.
#[derive(Debug, Deserialize, PartialEq)]
pub(crate) struct Draft {
    pub slug: String,
    pub title_he: String,
    pub description_he: String,
    pub body: String,
}

/// Whether a save of claude#`id` is under way right now.
pub fn is_running(handle: ProjectHandle, id: usize) -> bool {
    RUNNING.lock().unwrap().as_ref().is_some_and(|r| r.contains(&(handle, id)))
}

/// The write step's prompt: [`WRITE_PROMPT`], plus the current doc when this
/// conversation already has a save.
pub(crate) fn write_prompt(existing: Option<&Path>) -> String {
    match existing.and_then(|p| std::fs::read_to_string(p).ok()) {
        Some(doc) => format!("{WRITE_PROMPT}\n\n{UPDATE_NOTE}\n\n<current_doc>\n{doc}\n</current_doc>\n"),
        None => WRITE_PROMPT.to_string(),
    }
}

/// Write `draft` as a save of `dir`'s repo: over `existing`, or as a new file.
pub(crate) fn store(dir: &Path, draft: &Draft, existing: Option<&Path>) -> Result<PathBuf, String> {
    let root = repo_root(dir);
    // The latest saver is the author: the list shows who touched it last.
    let author = git_user_name(&root);
    match existing {
        Some(path) => update_save(path, draft, &author, &today()),
        None => write_save(&root.join(SAVES_DIR), draft, &author, &today()),
    }
}

/// The save conversation `uuid` last saved or was loaded from, if any.
pub(crate) fn existing_save(uuid: &str) -> Option<PathBuf> {
    save_for_uuid(&read_links(&links_file()), uuid)
}

/// One read-only headless `claude -p`; `model` and `timeout` are the caller's.
#[allow(dead_code)] // the Claude-only entry point; callers now pick an agent
pub(crate) fn run_claude(
    dir: &Path,
    model: &str,
    fork: Option<&str>,
    prompt: &str,
    timeout: Duration,
) -> Result<String, String> {
    headless::run(Agent::Claude, &Job { dir, model, fork, prompt, timeout })
}

/// Why a headless `claude -p` step died, for the error the user sees.
///
/// **`claude -p` reports its own failures on stdout, not stderr** — measured
/// 2026-09-03: a bad OAuth token exits 1 with "Failed to authenticate. API
/// Error: 401 OAuth access token is invalid." on stdout and an *empty* stderr.
/// Reading stderr alone is what once left a failure saying only "exit 1" — the
/// exit code with the reason thrown away. So: prefer stderr, which carries the
/// more specific message when there is one, and fall back to stdout.
pub(crate) fn failure_reason(code: Option<i32>, out: &str, err: &str) -> String {
    let code = code.map_or("killed".to_string(), |c| format!("exit {c}"));
    match reason_line(err).or_else(|| reason_line(out)) {
        Some(reason) => format!("{code}: {reason}"),
        None => code,
    }
}

/// The line that says why: the first one, except in a Python traceback, whose
/// first line is only "Traceback (most recent call last):" and whose last line
/// is the error (measured 2026-12-08 from the user's Python `claude` launcher).
fn reason_line(s: &str) -> Option<String> {
    let first = first_line(s)?;
    if !first.starts_with("Traceback (most recent call last)") {
        return Some(first);
    }
    let last = s.lines().rev().find(|l| !l.trim().is_empty())?;
    first_line(last)
}

/// First non-blank line of a child's output, trimmed and length-capped — an
/// API error can be a paragraph.
fn first_line(s: &str) -> Option<String> {
    let line = s.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(match line.char_indices().nth(200) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_string(),
    })
}

/// The `result` of `--output-format json`. A JSON body with `is_error` is a
/// failure the CLI itself reported (exit 0 is not proof of success).
pub(crate) fn result_text(out: &str) -> Result<String, String> {
    let v: serde_json::Value = serde_json::from_str(out.trim())
        .map_err(|_| format!("unreadable output: {}", first_chars(out, 200)))?;
    let text = v.get("result").and_then(|r| r.as_str()).unwrap_or("").to_string();
    if v.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false) {
        return Err(first_chars(&text, 200));
    }
    if text.trim().is_empty() {
        return Err("empty output".into());
    }
    Ok(text)
}

/// The fork is told to answer with one JSON object and nothing else, but a
/// model may still wrap it in a fence or a sentence — take the outermost braces.
pub(crate) fn parse_draft(text: &str) -> Result<Draft, String> {
    let (start, end) = match (text.find('{'), text.rfind('}')) {
        (Some(s), Some(e)) if e > s => (s, e),
        _ => return Err(format!("no JSON in the answer: {}", first_chars(text, 200))),
    };
    let d: Draft = serde_json::from_str(&text[start..=end])
        .map_err(|e| format!("bad JSON in the answer: {e}"))?;
    if d.title_he.trim().is_empty() || d.body.trim().is_empty() {
        return Err("the answer has no title or no body".into());
    }
    Ok(d)
}

/// Write the doc under `saves_dir`, never overwriting: a taken slug gets `-2`,
/// `-3`… (updating an existing save is Phase 3's link, not a name collision).
fn write_save(saves_dir: &Path, d: &Draft, author: &str, date: &str) -> Result<PathBuf, String> {
    write_save_dated(saves_dir, d, author, date, date)
}

/// [`write_save`] with its own `created` / `updated`.
fn write_save_dated(
    saves_dir: &Path,
    d: &Draft,
    author: &str,
    created: &str,
    updated: &str,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(saves_dir).map_err(|e| format!("create {}: {e}", saves_dir.display()))?;
    let slug = clean_slug(&d.slug);
    let mut n = 1;
    let path = loop {
        let name = if n == 1 { format!("{slug}.md") } else { format!("{slug}-{n}.md") };
        let p = saves_dir.join(name);
        if !p.exists() {
            break p;
        }
        n += 1;
    };
    std::fs::write(&path, render(d, author, created, updated)).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

/// Rewrite an existing save in place: same file, its `created` kept, `updated`
/// bumped. If the file vanished meanwhile (someone deleted it), it is recreated
/// at the same path rather than failing a three-minute save at the last step.
fn update_save(path: &Path, d: &Draft, author: &str, date: &str) -> Result<PathBuf, String> {
    let old = std::fs::read_to_string(path).unwrap_or_default();
    let created = entry_from(String::new(), &old).created;
    let created = if created.is_empty() { date.to_string() } else { created };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    std::fs::write(path, render(d, author, &created, date)).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path.to_path_buf())
}

/// The file: a front-matter header, then the body. Header values are JSON
/// strings — valid YAML, and unambiguous for any text a model can produce
/// (colons, quotes, newlines).
fn render(d: &Draft, author: &str, created: &str, updated: &str) -> String {
    let q = |s: &str| serde_json::to_string(s.trim()).unwrap_or_default();
    format!(
        "---\ntitle: {}\ndescription: {}\nauthor: {}\ncreated: {created}\nupdated: {updated}\n---\n\n{}\n",
        q(&d.title_he),
        q(&d.description_he),
        q(author),
        d.body.trim()
    )
}

// ---- the doc's header, and the prompt the receiving agent starts on ----

/// What a doc's header says.
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct DocHeader {
    pub title: String,
    pub created: String,
    pub updated: String,
    pub author: String,
}

fn entry_from(file: String, text: &str) -> DocHeader {
    let h = parse_header(text);
    let get = |k: &str| h.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone()).unwrap_or_default();
    let title = get("title");
    DocHeader {
        title: if title.is_empty() { file.trim_end_matches(".md").to_string() } else { title },
        created: get("created"),
        updated: get("updated"),
        author: get("author"),
    }
}

/// The `---` front-matter block as `(key, value)` pairs. Values `render` wrote
/// are JSON strings; a hand-edited plain value is taken as-is.
pub(crate) fn parse_header(text: &str) -> Vec<(String, String)> {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = v.trim();
        let v = if v.starts_with('"') {
            serde_json::from_str::<String>(v).unwrap_or_else(|_| v.trim_matches('"').to_string())
        } else {
            v.to_string()
        };
        out.push((k.trim().to_string(), v));
    }
    out
}

/// The save's title, for naming the loaded row.
pub fn title_of(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let e = entry_from(String::new(), &text);
    (!e.title.is_empty()).then_some(e.title)
}

/// What a loaded claude starts on: read the doc, check the repo, report, and
/// wait for the user's go. The path is absolute because the instance's cwd is
/// the project dir, which may be a subfolder of the repo the save lives in.
pub fn load_prompt(path: &Path) -> String {
    format!(
        "Continue the work saved in {}. It is a handoff doc that Mulpex saved from an \
         earlier session; that conversation is not available. Read the whole doc first, \
         then check the repo's current state against it (git status, git log, the files it \
         names). Then reply briefly: where things stand, anything that changed since the \
         doc was written, and the next step you propose. Do not start the work yet — wait \
         for my go.",
        path.display()
    )
}

// ---- local links: save file <-> conversation, never in the repo ----
//
// `<mulpex home>/save-links.tsv` (so a debug build uses `~/.mulpex-dev`), one
// line per event: `kind \t uuid \t project dir \t save path [\t agent]`, all
// paths canonical. The agent column is written only for codex (a missing one
// means claude), so claude lines stay what older builds wrote and read. `saved` = that conversation wrote the save; `loaded` = a fresh
// claude was started on it. A conversation id means nothing on a coworker's
// machine, which is why this is not in the doc's header. Append-only and read
// newest-last; a line whose save file is gone is simply skipped.

#[derive(Clone, Debug, PartialEq)]
struct Link {
    kind: String,
    uuid: String,
    dir: PathBuf,
    save: PathBuf,
    agent: Agent,
}

fn links_file() -> PathBuf {
    mulpex_core::mulpex_home().join("save-links.tsv")
}

fn canon(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Record that conversation `uuid` of `agent` (running in `dir`) saved or loaded `save`.
pub fn link_agent(kind: &str, agent: Agent, uuid: &str, dir: &Path, save: &Path) {
    append_link(&links_file(), kind, agent, uuid, dir, save);
}

fn append_link(file: &Path, kind: &str, agent: Agent, uuid: &str, dir: &Path, save: &Path) {
    if uuid.is_empty() {
        return;
    }
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tail = match agent {
        Agent::Claude => String::new(),
        other => format!("\t{}", other.word()),
    };
    let line = format!("{kind}\t{uuid}\t{}\t{}{tail}\n", canon(dir).display(), canon(save).display());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = f.write_all(line.as_bytes());
    }
}

fn read_links(file: &Path) -> Vec<Link> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            Some(Link {
                kind: f.next()?.to_string(),
                uuid: f.next()?.to_string(),
                dir: PathBuf::from(f.next()?),
                save: PathBuf::from(f.next()?),
                agent: f.next().and_then(Agent::parse).unwrap_or_default(),
            })
        })
        .collect()
}

/// The save conversation `uuid` last saved or was loaded from, if that file
/// still exists — what a ⌘S on it updates.
fn save_for_uuid(links: &[Link], uuid: &str) -> Option<PathBuf> {
    links.iter().rev().find(|l| l.uuid == uuid && l.save.is_file()).map(|l| l.save.clone())
}

/// Where Claude Code keeps conversation `uuid` of project `dir`
/// (`agent_transcript::claude_path`).
pub(crate) fn transcript_path(dir: &Path, uuid: &str) -> PathBuf {
    crate::agent_transcript::claude_path(dir, uuid)
}

/// Lowercase kebab-case, `[a-z0-9-]` only, ≤ 60 chars; `session` if nothing
/// survives. The slug is a file name a model chose, so it is never trusted as a
/// path (no `/`, no `..`).
pub(crate) fn clean_slug(raw: &str) -> String {
    let mut s = String::new();
    for c in raw.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else if !s.ends_with('-') {
            s.push('-');
        }
    }
    let s: String = s.trim_matches('-').chars().take(60).collect();
    let s = s.trim_end_matches('-').to_string();
    if s.is_empty() { "session".into() } else { s }
}

/// The git top-level of `dir`, so a project tab opened on a subfolder still
/// saves into the one `mulpex/saves/` of its repo. Not a repo → `dir` itself.
pub(crate) fn repo_root(dir: &Path) -> PathBuf {
    git(dir, &["rev-parse", "--show-toplevel"]).map(PathBuf::from).unwrap_or_else(|| dir.to_path_buf())
}

fn git_user_name(dir: &Path) -> String {
    git(dir, &["config", "user.name"]).unwrap_or_default()
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("PATH", claude_bin::merged_path())
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !s.is_empty()).then_some(s)
}

/// Today's local date as `YYYY-MM-DD`, from `date` (the tree has no date crate,
/// and local — not UTC — is what a person reading "created" expects).
fn today() -> String {
    Command::new("date")
        .arg("+%Y-%m-%d")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_default()
}

pub(crate) fn first_chars(s: &str, n: usize) -> String {
    let s = s.trim();
    match s.char_indices().nth(n) {
        Some((cut, _)) => format!("{}…", &s[..cut]),
        None => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The failure text is only useful if it says why: `claude -p` reports its
    /// own errors on stdout, so a bare "exit 1" is a reason thrown away.
    #[test]
    fn a_failure_reason_is_a_capped_first_nonblank_line() {
        assert_eq!(first_line("\n\n  boom  \nsecond\n").as_deref(), Some("boom"));
        assert_eq!(first_line("   \n\t\n"), None, "no reason is None, not an empty line");
        let long = first_line(&"x".repeat(400)).unwrap();
        assert_eq!(long.chars().count(), 201, "capped, with the ellipsis");
        assert!(long.ends_with('…'));
    }

    /// Strings measured 2026-09-03 from a real `claude -p` with a bad token.
    #[test]
    fn a_dead_step_reports_the_reason_not_just_the_code() {
        let real = "Failed to authenticate. API Error: 401 OAuth access token is invalid.";
        assert_eq!(
            failure_reason(Some(1), &format!("{real}\n"), ""),
            format!("exit 1: {real}"),
            "stdout carries the reason when stderr is empty"
        );
        assert_eq!(
            failure_reason(Some(1), "some output", "boom\n"),
            "exit 1: boom",
            "stderr wins when it has something to say"
        );
        assert_eq!(failure_reason(Some(1), "  \n", " \n"), "exit 1", "nothing to add, nothing said");
        assert_eq!(failure_reason(None, "", ""), "killed");
    }

    /// Measured 2026-12-08: the user's Python launcher in front of `claude`,
    /// run while a Claude Code self-update was replacing the binary.
    #[test]
    fn a_traceback_reports_its_last_line() {
        let tb = "Traceback (most recent call last):\n  File \"/home/u/.local/bin/claude\", line 67, in <module>\n    raise SystemExit(main())\n                     ^^^^^^\nPermissionError: [Errno 13] Permission denied: '/x/claude.exe'\n";
        assert_eq!(
            failure_reason(Some(1), "", tb),
            "exit 1: PermissionError: [Errno 13] Permission denied: '/x/claude.exe'"
        );
        assert_eq!(failure_reason(Some(1), "", "Traceback (most recent call last):\n"), "exit 1: Traceback (most recent call last):");
    }

    fn draft(slug: &str) -> Draft {
        Draft {
            slug: slug.into(),
            title_he: "האצת דף היומן".into(),
            description_he: "כמעט גמור: \"בדיקה\" נשארה".into(),
            body: "## Goal\nx\n".into(),
        }
    }

    #[test]
    fn slug_is_cleaned_and_never_a_path() {
        assert_eq!(clean_slug("ShowLogs Performance"), "showlogs-performance");
        assert_eq!(clean_slug("../../etc/passwd"), "etc-passwd");
        assert_eq!(clean_slug("--a__b--"), "a-b");
        assert_eq!(clean_slug("שמירה"), "session");
        assert_eq!(clean_slug(&"a".repeat(80)).len(), 60);
    }

    #[test]
    fn parse_draft_takes_the_outer_object() {
        let raw = r###"Here: ```json
{"slug":"x","title_he":"כותרת","description_he":"d","body":"## Goal\n{nested}"}
```"###;
        let d = parse_draft(raw).unwrap();
        assert_eq!(d.slug, "x");
        assert_eq!(d.body, "## Goal\n{nested}");
        assert!(parse_draft("no json").is_err());
        assert!(parse_draft(r#"{"slug":"x","title_he":"","description_he":"","body":"b"}"#).is_err());
    }

    #[test]
    fn result_text_reports_cli_errors() {
        assert_eq!(result_text(r#"{"result":"hi","is_error":false}"#).unwrap(), "hi");
        assert_eq!(
            result_text(r#"{"result":"API Error: 401","is_error":true}"#).unwrap_err(),
            "API Error: 401"
        );
        assert!(result_text("not json").is_err());
        assert!(result_text(r#"{"result":"  "}"#).is_err());
    }

    #[test]
    fn header_quotes_hebrew_and_quotes() {
        let text = render(&draft("x"), "Gidi", "2026-09-23", "2026-09-23");
        assert!(text.starts_with("---\ntitle: \"האצת דף היומן\"\n"));
        assert!(text.contains("description: \"כמעט גמור: \\\"בדיקה\\\" נשארה\"\n"));
        assert!(text.contains("author: \"Gidi\"\ncreated: 2026-09-23\nupdated: 2026-09-23\n---\n\n## Goal\nx\n"));
    }

    /// The whole pipeline against a real conversation — three Opus calls, so
    /// manual only: `SAVE_TEST_DIR=<project dir> SAVE_TEST_UUID=<uuid> cargo test
    /// live_save -- --ignored --nocapture` (`SAVE_TEST_AGENT=codex` for a codex
    /// thread id). Writes into that repo's saves dir.
    #[test]
    fn links_name_the_doc_a_conversation_last_touched() {
        let dir = std::env::temp_dir().join(format!("mulpex-handoff-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let saves = dir.join(SAVES_DIR);
        let a = write_save(&saves, &draft("a"), "x", "d").unwrap();
        let b = write_save(&saves, &draft("b"), "x", "d").unwrap();
        let file = dir.join("links.tsv");
        append_link(&file, "saved", Agent::Claude, "u1", &dir, &a);
        append_link(&file, "loaded", Agent::Codex, "u2", &dir, &a);
        append_link(&file, "saved", Agent::Claude, "u4", &dir, &b);
        append_link(&file, "saved", Agent::Claude, "", &dir, &b); // ignored
        let links = read_links(&file);
        assert_eq!(links.len(), 3);
        assert_eq!(save_for_uuid(&links, "u2"), Some(canon(&a)));
        assert_eq!(save_for_uuid(&links, "u4"), Some(canon(&b)));
        assert_eq!(save_for_uuid(&links, "nope"), None);
        // Claude lines are what older builds wrote; codex adds a column.
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text.lines().next().unwrap().split('\t').count(), 4);
        assert!(text.lines().nth(1).unwrap().ends_with("\tcodex"));
        // A deleted doc is no longer anyone's target.
        std::fs::remove_file(&b).unwrap();
        assert_eq!(save_for_uuid(&links, "u4"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_keeps_created_and_the_file() {
        let dir = std::env::temp_dir().join(format!("mulpex-saves-upd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = write_save(&dir, &draft("x"), "first", "2026-09-01").unwrap();
        let mut d = draft("renamed-by-model");
        d.body = "## Goal\nnew\n".into();
        let q = update_save(&p, &d, "second", "2026-09-23").unwrap();
        assert_eq!(p, q);
        let e = entry_from(String::new(), &std::fs::read_to_string(&p).unwrap());
        assert_eq!((e.created.as_str(), e.updated.as_str(), e.author.as_str()), ("2026-09-01", "2026-09-23", "second"));
        assert!(std::fs::read_to_string(&p).unwrap().ends_with("## Goal\nnew\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transcript_path_matches_claude_codes_layout() {
        let p = transcript_path(Path::new("/nonexistent/a b/c.d"), "u");
        assert!(p.ends_with("projects/-nonexistent-a-b-c-d/u.jsonl"), "{}", p.display());
    }

    #[test]
    fn write_save_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("mulpex-saves-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let a = write_save(&dir, &draft("Same"), "a", "d").unwrap();
        let b = write_save(&dir, &draft("same"), "a", "d").unwrap();
        assert_eq!(a.file_name().unwrap(), "same.md");
        assert_eq!(b.file_name().unwrap(), "same-2.md");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
