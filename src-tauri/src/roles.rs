//! Roles: a project's saved long-lived jobs (docs/roles.md).
//!
//! Two halves. The role itself is a folder in the repo, `mulpex/roles/<slug>/`
//! (`ROLE.md`, `NOTES.md`, `scripts/`, and `role.json`, which only this app
//! writes). What belongs to THIS computer — the number the role keeps for good,
//! its place in the sidebar, the copies its changes are shown against, mail that
//! waits while nobody is on it, drafts — is `<mulpex home>/roles/<stem>.json`.
//!
//! This file is the store, the folder reading and the texts claudes are sent.
//! Everything that touches rows is `Core` (`state/role_ops.rs`).

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use mulpex_core::agent::Agent;
use serde::{Deserialize, Serialize};

/// The roles' folder, relative to the project.
pub const DIR: &str = "mulpex/roles";
/// How often the folders are looked at. Never on every 200 ms tick.
const SCAN_EVERY: Duration = Duration::from_secs(2);
/// Files of one role that are looked at, and the largest one kept as text.
const MAX_FILES: usize = 200;
const MAX_TEXT: u64 = 256 * 1024;
const MAX_NAME: usize = 60;

/// What the user picks per role; the part of `role.json` that is not its name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `claude` or `codex`.
    pub agent: String,
    /// `--model` / `-m`; empty = whatever the agent picks itself.
    pub model: String,
    /// What `hub_spawn` gives its workers when it names no agent.
    pub worker_agent: Option<String>,
    pub auto_compact: Option<u8>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { agent: "claude".into(), model: String::new(), worker_agent: None, auto_compact: None }
    }
}

impl Settings {
    pub fn agent(&self) -> Agent {
        match Agent::parse(&self.agent) {
            Some(Agent::Codex) => Agent::Codex,
            _ => Agent::Claude,
        }
    }

    pub fn check(&self) -> Result<(), String> {
        if !matches!(self.agent.as_str(), "claude" | "codex") {
            return Err("A role runs on Claude or Codex".into());
        }
        if self.worker_agent.as_deref().is_some_and(|w| Agent::parse(w).is_none()) {
            return Err("Unknown agent for the workers".into());
        }
        if !valid_model(&self.model) {
            return Err("That is not a model name".into());
        }
        if self.auto_compact.is_some_and(|p| !crate::state::AUTO_COMPACT_CHOICES.contains(&p)) {
            return Err("Unknown auto-compact value".into());
        }
        Ok(())
    }
}

/// The model goes on a command line: a name, never a flag.
fn valid_model(m: &str) -> bool {
    m.is_empty()
        || (m.len() <= 64
            && !m.starts_with('-')
            && m.chars().all(|c| c.is_ascii_alphanumeric() || "._:[]/-".contains(c)))
}

/// `role.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    #[serde(default)]
    pub v: u32,
    pub name: String,
    #[serde(default)]
    pub desc: String,
    #[serde(flatten)]
    pub set: Settings,
}

/// A file as the user last saw it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Copy {
    hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

impl Copy {
    /// `None`: too big, or not text.
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }
}

/// A role on this computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seat {
    pub slug: String,
    /// The instance number the role keeps for good.
    pub id: usize,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub muted: bool,
    /// It has run here, or was created here. Otherwise Start asks first: another
    /// computer may have it running.
    #[serde(default)]
    pub known: bool,
    /// The last `role.json` that could be read.
    pub meta: Meta,
    #[serde(default)]
    seen: BTreeMap<String, Copy>,
    /// Mail that came while nobody was on it: inbox file name → its text.
    #[serde(default)]
    pub mail: BTreeMap<String, String>,
    #[serde(default)]
    pub handover: Option<Handover>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Handover {
    /// The holder was asked to save its notes.
    Asked,
    /// It has; the row changes hands when its turn ends.
    Ready,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DraftKind {
    /// "Make this a role…" on a running row.
    Convert,
    /// The New role button started a claude for it.
    New,
    /// The user asked a claude in chat.
    Chat,
}

/// A role being written: its folder has no `role.json` yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub desc: String,
    /// The row writing it.
    pub instance: usize,
    pub kind: DraftKind,
    /// Written; waits for the user.
    #[serde(default)]
    pub ready: bool,
    pub set: Settings,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    dir: PathBuf,
    #[serde(default)]
    seats: Vec<Seat>,
    #[serde(default)]
    drafts: Vec<Draft>,
}

/// One changed file, for the diff in the Roles tab.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Change {
    pub path: String,
    /// `None`: it did not exist (or is no longer there, in `after`).
    pub before: Option<String>,
    pub after: Option<String>,
    /// Too big or not text: only "changed" can be said, and it can't be undone.
    pub opaque: bool,
}

#[derive(Default)]
struct Scan {
    sig: u64,
    present: bool,
    changed: bool,
}

pub struct RoleStore {
    path: PathBuf,
    project_dir: PathBuf,
    pub seats: Vec<Seat>,
    pub drafts: Vec<Draft>,
    scans: HashMap<String, Scan>,
    scanned_at: Option<Instant>,
    dirty: bool,
    /// Who held what at the last tick (`Core::tick_roles`).
    marks: Vec<Option<crate::snapshot::RoleMark>>,
}

impl RoleStore {
    /// The store beside `session_store_path` (`<home>/sessions/<key>.txt` →
    /// `<home>/roles/<key>.json`), as `BoardStore::beside`.
    pub fn beside(session_store_path: &Path, project_dir: &Path) -> Self {
        let home = session_store_path.parent().and_then(Path::parent).unwrap_or_else(|| Path::new("."));
        let stem = session_store_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let path = home.join("roles").join(format!("{stem}.json"));
        let file = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<File>(&t).ok())
            .filter(|f| f.dir == project_dir)
            .unwrap_or_default();
        RoleStore {
            path,
            project_dir: project_dir.to_path_buf(),
            seats: file.seats,
            drafts: file.drafts,
            scans: HashMap::new(),
            scanned_at: None,
            dirty: false,
            marks: Vec::new(),
        }
    }

    /// Write the store and tell the frontend. Returns whether it reached the disk:
    /// mail is only taken out of an inbox once it is safe here.
    pub fn save(&mut self) -> bool {
        self.dirty = true;
        if self.seats.is_empty() && self.drafts.is_empty() {
            let _ = std::fs::remove_file(&self.path);
            return true;
        }
        let Some(dir) = self.path.parent() else { return false };
        let _ = std::fs::create_dir_all(dir);
        let file = File { dir: self.project_dir.clone(), seats: self.seats.clone(), drafts: self.drafts.clone() };
        let Ok(text) = serde_json::to_string(&file) else { return false };
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &self.path).is_ok()
    }

    /// The Roles tab shows who holds each role and its mail: tell it when that
    /// changed, not only when a file did.
    pub fn note_marks(&mut self, now: Vec<Option<crate::snapshot::RoleMark>>) {
        if self.marks != now {
            self.marks = now;
            self.dirty = true;
        }
    }

    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    pub fn seat(&self, id: usize) -> Option<&Seat> {
        self.seats.iter().find(|s| s.id == id)
    }

    pub fn seat_mut(&mut self, id: usize) -> Option<&mut Seat> {
        self.seats.iter_mut().find(|s| s.id == id)
    }

    pub fn is_seat(&self, id: usize) -> bool {
        self.seat(id).is_some()
    }

    pub fn by_slug(&self, slug: &str) -> Result<&Seat, String> {
        self.seats.iter().find(|s| s.slug == slug).ok_or_else(|| "That role is gone".to_string())
    }

    pub fn draft(&self, slug: &str) -> Result<&Draft, String> {
        self.drafts.iter().find(|d| d.slug == slug).ok_or_else(|| "That draft is gone".to_string())
    }

    pub fn draft_mut(&mut self, slug: &str) -> Option<&mut Draft> {
        self.drafts.iter_mut().find(|d| d.slug == slug)
    }

    /// Its folder is there right now.
    pub fn present(&self, slug: &str) -> bool {
        self.scans.get(slug).is_some_and(|s| s.present)
    }

    /// The job changed since the user last looked: any file but the notes, which
    /// change all day and would keep the dot on for good.
    pub fn changed(&self, slug: &str) -> bool {
        self.scans.get(slug).is_some_and(|s| s.changed)
    }

    /// The model row `id` runs with, when its agent is the one the role names.
    pub fn model_for(&self, id: usize, agent: Agent) -> Option<String> {
        let set = self
            .seat(id)
            .map(|s| &s.meta.set)
            .or_else(|| self.drafts.iter().find(|d| d.instance == id && d.kind == DraftKind::New).map(|d| &d.set))?;
        (agent != Agent::Local && set.agent() == agent && !set.model.is_empty() && valid_model(&set.model))
            .then(|| set.model.clone())
    }

    /// The folder of `slug`, refusing one that would leave the project.
    pub fn dir_of(&self, slug: &str) -> Result<PathBuf, String> {
        if slug != slug_of(slug) {
            return Err("That is not a role folder".into());
        }
        let mut p = self.project_dir.clone();
        for part in DIR.split('/').chain([slug]) {
            p.push(part);
            if std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(format!("{} is a link to somewhere else; roles must live in the project", p.display()));
            }
        }
        Ok(p)
    }

    /// `name` as a role may carry it, or why it can't. `slug`: the role or draft
    /// being named, which may keep its own.
    pub fn check_name(&self, name: &str, slug: Option<&str>) -> Result<String, String> {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            return Err("Give the role a name".into());
        }
        if name.chars().count() > MAX_NAME {
            return Err(format!("The name is too long (up to {MAX_NAME} letters)"));
        }
        // It is an address (`hub_send` to "Deployer"), so it can't read as another one.
        let low = name.to_lowercase();
        if name.contains('#') || name.chars().all(|c| c.is_ascii_digit()) || ["all", "self", "me", "myself"].contains(&low.as_str()) {
            return Err("That name reads as an address (a number, \"all\", or with a #). Pick another".into());
        }
        let taken = self
            .seats
            .iter()
            .map(|s| (&s.slug, &s.meta.name))
            .chain(self.drafts.iter().map(|d| (&d.slug, &d.name)))
            .any(|(s, n)| Some(s.as_str()) != slug && n.to_lowercase() == low);
        if taken {
            return Err(format!("There is already a role called \"{name}\""));
        }
        Ok(name)
    }

    /// A free folder name for a new role called `name`.
    pub fn new_slug(&self, name: &str) -> String {
        let base = slug_of(name);
        let free = |s: &str| {
            !self.seats.iter().any(|x| x.slug == s)
                && !self.drafts.iter().any(|x| x.slug == s)
                && std::fs::symlink_metadata(self.project_dir.join(DIR).join(s)).is_err()
        };
        if free(&base) {
            return base;
        }
        (2..).map(|n| format!("{base}-{n}")).find(|s| free(s)).unwrap()
    }

    pub fn write_meta(&self, slug: &str, meta: &Meta) -> Result<(), String> {
        let dir = self.dir_of(slug)?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
        let text = serde_json::to_string_pretty(meta).map_err(|e| e.to_string())? + "\n";
        let path = dir.join("role.json");
        let tmp = dir.join("role.json.tmp");
        std::fs::write(&tmp, text)
            .and_then(|_| std::fs::rename(&tmp, &path))
            .map_err(|e| format!("Could not write {}: {e}", path.display()))
    }

    fn read_meta(&self, slug: &str) -> Option<Meta> {
        let text = std::fs::read_to_string(self.dir_of(slug).ok()?.join("role.json")).ok()?;
        let mut meta: Meta = serde_json::from_str(&text).ok()?;
        meta.name = meta.name.split_whitespace().collect::<Vec<_>>().join(" ");
        // It came with git: what a person typed into it is not to be trusted
        // onto a command line or into a menu.
        if meta.name.is_empty() {
            meta.name = slug.to_string();
        }
        if meta.set.check().is_err() {
            meta.set = Settings::default();
        }
        Some(meta)
    }

    /// The files of `slug` as they are now.
    pub fn files(&self, slug: &str) -> BTreeMap<String, Copy> {
        let Ok(dir) = self.dir_of(slug) else { return BTreeMap::new() };
        walk(&dir)
            .into_iter()
            .map(|(rel, len, _)| {
                let bytes = if len <= MAX_TEXT { std::fs::read(dir.join(&rel)).unwrap_or_default() } else { Vec::new() };
                let copy = if len > MAX_TEXT {
                    // Not read: its size stands in for its content.
                    Copy { hash: format!("len{len}"), text: None }
                } else {
                    Copy {
                        hash: format!("{:016x}", mulpex_core::persist::fnv1a(&bytes)),
                        text: String::from_utf8(bytes).ok().filter(|t| !t.contains('\0')),
                    }
                };
                (rel, copy)
            })
            .collect()
    }

    /// What is different from the user's last look.
    pub fn changes(&self, slug: &str) -> Vec<Change> {
        let Ok(seat) = self.by_slug(slug) else { return Vec::new() };
        let now = self.files(slug);
        let mut paths: Vec<&String> = seat.seen.keys().chain(now.keys()).collect();
        paths.sort_by_key(|p| (rank(p), p.as_str()));
        paths.dedup();
        paths
            .into_iter()
            .filter_map(|p| {
                let (a, b) = (seat.seen.get(p), now.get(p));
                if a.map(|c| &c.hash) == b.map(|c| &c.hash) {
                    return None;
                }
                let opaque = [a, b].into_iter().flatten().any(|c| c.text.is_none());
                Some(Change {
                    path: p.clone(),
                    before: a.and_then(|c| c.text.clone()),
                    after: b.and_then(|c| c.text.clone()),
                    opaque,
                })
            })
            .collect()
    }

    /// The user has seen `slug` as it is now.
    pub fn mark_seen(&mut self, slug: &str) {
        let now = self.files(slug);
        if let Some(s) = self.seats.iter_mut().find(|s| s.slug == slug) {
            s.seen = now;
        }
        if let Some(s) = self.scans.get_mut(slug) {
            s.changed = false;
        }
        self.save();
    }

    /// Put `path` of `slug` back as the user last saw it.
    pub fn undo(&mut self, slug: &str, path: &str) -> Result<(), String> {
        let rel = Path::new(path);
        if path.is_empty() || !rel.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err("That is not a file of the role".into());
        }
        let dir = self.dir_of(slug)?;
        let old = self.by_slug(slug)?.seen.get(path).cloned();
        let now = self.files(slug);
        if old.is_none() && !now.contains_key(path) {
            return Err("That file is not there any more".into());
        }
        let target = dir.join(rel);
        // No part of it may be a link out of the folder.
        let mut p = dir.clone();
        for part in rel.components() {
            p.push(part);
            if std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err("That file is a link; undo it by hand".into());
            }
        }
        let fail = |e: std::io::Error| format!("Could not undo {path}: {e}");
        match old {
            None => std::fs::remove_file(&target).map_err(fail)?,
            Some(Copy { text: Some(t), .. }) => {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent).map_err(fail)?;
                }
                // In place, so a script keeps its executable bit.
                std::fs::write(&target, t).map_err(fail)?;
            }
            Some(_) => return Err("That file is too big or not text, so it can't be undone here".into()),
        }
        self.rescan(slug);
        self.dirty = true;
        Ok(())
    }

    pub fn delete_folder(&mut self, slug: &str) -> Result<(), String> {
        let dir = self.dir_of(slug)?;
        self.scans.remove(slug);
        match std::fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Could not delete {}: {e}", dir.display())),
            _ => {
                // Leave no empty shells behind (`remove_dir` only takes empty ones).
                let _ = std::fs::remove_dir(self.project_dir.join(DIR));
                Ok(())
            }
        }
    }

    fn rescan(&mut self, slug: &str) {
        let Ok(dir) = self.dir_of(slug) else {
            self.scans.remove(slug);
            return;
        };
        let present = dir.join("role.json").is_file();
        let changed = self
            .changes(slug)
            .iter()
            .any(|c| c.path != "NOTES.md");
        self.scans.insert(
            slug.to_string(),
            Scan { sig: signature(&dir), present, changed },
        );
    }

    /// Look at the role folders, at most every `SCAN_EVERY` (`force`: now).
    /// Seats a role that turned up (created here by nobody: git brought it) and
    /// re-reads `role.json`s that changed. `new_id` hands out a number. Returns
    /// the seats whose `role.json` now says something else.
    pub fn scan(&mut self, force: bool, mut new_id: impl FnMut() -> usize) -> Vec<usize> {
        if !force && self.scanned_at.is_some_and(|t| t.elapsed() < SCAN_EVERY) {
            return Vec::new();
        }
        self.scanned_at = Some(Instant::now());
        let root = self.project_dir.join(DIR);
        let mut slugs: Vec<String> = std::fs::read_dir(&root)
            .map(|d| {
                d.flatten()
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|s| *s == slug_of(s))
                    .collect()
            })
            .unwrap_or_default();
        slugs.sort();
        let mut save = false;
        for slug in &slugs {
            if self.seats.iter().any(|s| s.slug == *slug) || self.drafts.iter().any(|d| d.slug == *slug) {
                continue;
            }
            let Some(mut meta) = self.read_meta(slug) else { continue };
            // Two computers may each have made one with the same name.
            if self.check_name(&meta.name, None).is_err() {
                meta.name = slug.clone();
            }
            self.seats.push(Seat {
                slug: slug.clone(),
                id: new_id(),
                collapsed: false,
                muted: false,
                known: false,
                meta,
                seen: BTreeMap::new(),
                mail: BTreeMap::new(),
                handover: None,
            });
            let files = self.files(slug);
            self.seats.last_mut().unwrap().seen = files;
            save = true;
        }
        let mut told = Vec::new();
        for slug in self.seats.iter().map(|s| s.slug.clone()).collect::<Vec<_>>() {
            let sig = self.dir_of(&slug).map(|dir| signature(&dir)).unwrap_or(0);
            if self.scans.get(&slug).is_some_and(|s| s.sig == sig) {
                continue;
            }
            self.rescan(&slug);
            self.dirty = true;
            if let Some(mut meta) = self.read_meta(&slug) {
                if self.check_name(&meta.name, Some(&slug)).is_err() {
                    meta.name = slug.clone();
                }
                let seat = self.seats.iter_mut().find(|s| s.slug == slug).unwrap();
                if seat.meta != meta {
                    seat.meta = meta;
                    told.push(seat.id);
                    save = true;
                }
            }
        }
        if save {
            self.save();
        }
        told
    }

    /// A new role in its folder: write `role.json` and give it a seat with `id`.
    pub fn create(&mut self, slug: &str, id: usize, meta: Meta) -> Result<(), String> {
        self.write_meta(slug, &meta)?;
        self.drafts.retain(|d| d.slug != slug);
        self.seats.push(Seat {
            slug: slug.to_string(),
            id,
            collapsed: false,
            muted: false,
            known: true,
            meta,
            seen: BTreeMap::new(),
            mail: BTreeMap::new(),
            handover: None,
        });
        self.rescan(slug);
        self.mark_seen(slug);
        Ok(())
    }
}

/// What `dir` looks like without reading its files: enough to know that it
/// changed.
fn signature(dir: &Path) -> u64 {
    let stamp = |p: PathBuf| std::fs::metadata(p).ok().map(|m| (m.len(), m.modified().ok()));
    let text = format!("{:?}{:?}", stamp(dir.join("role.json")), walk(dir));
    mulpex_core::persist::fnv1a(text.as_bytes())
}

/// Role files before the rest: the job, its state, then everything else.
fn rank(path: &str) -> u8 {
    match path {
        "ROLE.md" => 0,
        "NOTES.md" => 1,
        _ => 2,
    }
}

/// `name` as a folder: lowercase ASCII letters, digits and single dashes.
/// Idempotent, which is how a folder name read off the disk is checked.
pub fn slug_of(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 40 {
            break;
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() {
        "role".into()
    } else {
        out
    }
}

/// Every file under `dir` but `role.json`, as (relative path, size, mtime ns).
/// Links are not followed, and neither `.git` nor editors' leftovers count.
fn walk(dir: &Path) -> Vec<(String, u64, u128)> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&d).map(|r| r.flatten().collect()).unwrap_or_default();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let Ok(kind) = e.file_type() else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "__pycache__" || name == "node_modules" {
                continue;
            }
            if kind.is_dir() {
                todo.push(e.path());
                continue;
            }
            let Some(rel) = e.path().strip_prefix(dir).ok().and_then(|p| p.to_str().map(str::to_string)) else { continue };
            if !kind.is_file() || rel == "role.json" || rel == "role.json.tmp" {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            let at = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            out.push((rel, meta.len(), at));
            if out.len() >= MAX_FILES {
                return out;
            }
        }
    }
    out.sort();
    out
}

// ---- what claudes are told ----------------------------------------------------

/// How a role is written. The same for every way one starts.
pub fn guide(name: &str, slug: &str) -> String {
    format!(
        "HOW TO WRITE IT. The folder {DIR}/{slug}/ is ready; for now write only inside it.\n\
         - ROLE.md: the job, for someone who knows nothing about it. What it is and what done looks like; \
         taking over (what to read and check first, what to start or re-arm, such as a watch); the \
         procedures, step by step with the exact commands; what never to do and what needs the user's OK.\n\
         - NOTES.md: the current state and the lessons so far: open work, who does what, dates. Anything \
         that goes out of date belongs here, not in ROLE.md.\n\
         - scripts/: only if the job uses scripts. Write paths relative to the project.\n\
         The next holder of \"{name}\" starts with an empty conversation and knows only what is written \
         there. Never write a password, key or token in it; say where it is kept. Leave out what Mulpex \
         does by itself: naming the row, finding the workers again, saying who holds the job, re-reading \
         after a compact. Don't write role.json (Mulpex does) and don't commit anything yet.\n\
         When it is written, call mcp__mulpex__hub_role with action \"submit\" and `about` = one short \
         sentence saying what the role does. The user then reads it, and Mulpex messages you what they \
         decided."
    )
}

fn users_words(text: &str) -> String {
    match text.trim() {
        "" => String::new(),
        t => format!("The user added: {t}\n\n"),
    }
}

pub fn convert_message(name: &str, slug: &str, words: &str) -> String {
    format!(
        "The user wants to turn the job you do here into a saved Mulpex role called \"{name}\", so it \
         outlives this conversation. You will hold it. Write the draft now from everything the job is made \
         of: your skill, its scripts, the notes about it in your own memory, and this conversation.\n\n\
         THIS STEP ONLY COPIES. Don't change, move or delete any of the old files, and keep working from \
         them: the user may still drop the draft. Copied scripts must work from their new place, so fix the \
         paths inside the copies. Once the user creates the role, Mulpex tells you how to finish.\n\n{}{}",
        users_words(words),
        guide(name, slug)
    )
}

pub fn new_message(name: &str, slug: &str, words: &str) -> String {
    format!(
        "The user is making a new Mulpex role called \"{name}\": a saved long-lived job of this project. You \
         write it, and you will hold it. {}Look at the project first, then ask the user whatever you need to \
         know before you write; don't guess what the job is.\n\n{}",
        match words.trim() {
            "" => "They have not said yet what the job is. ".to_string(),
            t => format!("The job in their words: {t}\n\n"),
        },
        guide(name, slug)
    )
}

/// The first prompt of the claude a new role starts with. Short: it is on a
/// command line, where every word can match someone's `pkill -f`.
pub fn new_prompt(name: &str) -> String {
    format!(
        "I am making a new Mulpex role called \"{name}\" with you. Read your hub messages \
         (mcp__mulpex__hub_inbox) for the details, then start."
    )
}

pub fn changes_message(name: &str, text: &str) -> String {
    format!(
        "The user read the draft of the role \"{name}\" and asks for changes:\n\n{}\n\nMake them in the same \
         folder, then call mcp__mulpex__hub_role with action \"submit\" again.",
        text.trim()
    )
}

pub fn created_message(name: &str, slug: &str, kind: DraftKind, holds: bool) -> String {
    let commit = format!(
        "Commit {DIR}/{slug}/ (that folder only, and don't push just for it)"
    );
    match (kind, holds) {
        (DraftKind::Convert, true) => format!(
            "The user created the role \"{name}\" and you hold it now. Work from {DIR}/{slug}/ from here on. \
             Finish the move:\n\
             1. Search the whole repo for the old paths (your skill's folder, its scripts): docs, tests, \
             tools, comments, paths inside scripts. Point every one at the new place.\n\
             2. Re-arm anything that still runs from an old path (a watch, a loop) from the new one, before \
             the old file goes.\n\
             3. Check that nothing you knew is missing from the role, then delete the old skill and the notes \
             in your own memory that are now in it, with their lines in the memory index. Leave notes about \
             anything else.\n\
             4. Run the tests your changes touch.\n\
             5. Commit only the files of this move, without pushing just for it.\n\
             Then tell the user in a few lines what moved. If an old file is used by something other than \
             this job, leave it and say so."
        ),
        (_, true) => format!(
            "The user created the role \"{name}\" and you hold it now. {commit}, then start the job if there \
             is something to do now."
        ),
        (_, false) => format!(
            "The user created the role \"{name}\". Nobody is on it yet: the user starts it when they want. \
             {commit}. You don't hold it, so don't start doing its job."
        ),
    }
}

pub fn discarded_message(name: &str) -> String {
    format!(
        "The user dropped the draft of the role \"{name}\"; its folder is deleted. Nothing else changed: \
         carry on as before."
    )
}

/// The first prompt of a role's new holder. Short, for the same reason as
/// `new_prompt`. `workers`: the rows still under the role.
pub fn start_prompt(name: &str, slug: &str, workers: &[String]) -> String {
    let who = if workers.is_empty() {
        String::new()
    } else {
        format!(" These instances work for you: {}.", workers.join(", "))
    };
    format!(
        "You now hold the Mulpex role \"{name}\" of this project. Read {DIR}/{slug}/ROLE.md and \
         {DIR}/{slug}/NOTES.md in full, then your hub messages (mcp__mulpex__hub_inbox).{who} Then take over \
         and continue the job."
    )
}

const HANDOVER_START: &str = "The user wants to hand the role ";

pub fn is_handover_mail(text: &str) -> bool {
    text.starts_with(HANDOVER_START)
}

pub fn handover_message(name: &str, slug: &str) -> String {
    format!(
        "{HANDOVER_START}\"{name}\" over to a fresh instance on this same row. It keeps your \
         number, your workers and your mail, but none of this conversation. Bring your current step to a safe \
         stop, then update {DIR}/{slug}/NOTES.md with everything it needs to continue: open work, what each \
         worker is doing, what you are waiting for, what is running and must be started again (your background \
         commands stop with you). Fix ROLE.md too if a procedure changed. Commit that folder only. Then call \
         mcp__mulpex__hub_role with action \"handover_ready\" and end your turn: the fresh one starts then."
    )
}

pub const HANDOVER_CANCELLED: &str =
    "The user cancelled the hand over: you keep the role. Carry on with the job from where you stopped.";

pub fn undo_message(slug: &str, path: &str) -> String {
    format!(
        "The user undid your last change to {DIR}/{slug}/{path}: it is back as they last approved it. Read it \
         again before you go on, and don't put the change back without asking them. Commit it as it is now."
    )
}

pub fn deleted_message(name: &str, slug: &str) -> String {
    format!(
        "The user deleted the role \"{name}\". {DIR}/{slug}/ is gone and you hold no role now; you are a \
         normal instance. Commit the deletion of that folder only, and don't bring it back."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(tag: &str) -> (PathBuf, RoleStore) {
        let root = std::env::temp_dir().join(format!("mulpex-rolestore-{tag}-{}", mulpex_core::persist::new_uuid()));
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let s = RoleStore::beside(&root.join("home/sessions/k.txt"), &project);
        (root, s)
    }

    fn meta(name: &str) -> Meta {
        Meta { v: 1, name: name.into(), desc: "d".into(), set: Settings::default() }
    }

    #[test]
    fn slugs_are_safe_and_stable() {
        for (name, slug) in [
            ("Deployer", "deployer"),
            ("Bug autopilot", "bug-autopilot"),
            ("../../etc/passwd", "etc-passwd"),
            ("מנהל", "role"),
            ("  a -- b  ", "a-b"),
            (".git", "git"),
        ] {
            assert_eq!(slug_of(name), slug);
            assert_eq!(slug_of(slug), slug, "idempotent");
        }
        assert!(slug_of(&"x y ".repeat(40)).len() <= 40);
        let (root, s) = store("slug");
        assert!(s.dir_of("../x").is_err() && s.dir_of("").is_err() && s.dir_of("ok").is_ok());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_linked_role_folder_is_refused() {
        let (root, s) = store("link");
        let out = root.join("outside");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::create_dir_all(s.project_dir.join(DIR)).unwrap();
        std::os::unix::fs::symlink(&out, s.project_dir.join(DIR).join("bad")).unwrap();
        assert!(s.dir_of("bad").is_err());
        assert!(s.files("bad").is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn names_are_unique_and_never_an_address() {
        let (root, mut s) = store("names");
        s.create("deployer", 3, meta("Deployer")).unwrap();
        for bad in ["", "  ", "12", "all", "Self", "a#3", "deployer", &"x".repeat(61)] {
            assert!(s.check_name(bad, None).is_err(), "{bad:?}");
        }
        assert_eq!(s.check_name(" VM   manager ", None).unwrap(), "VM manager");
        assert!(s.check_name("DEPLOYER", Some("deployer")).is_ok(), "its own name");
        assert_eq!(s.new_slug("Deployer"), "deployer-2");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_model_is_a_name_and_only_for_the_roles_own_agent() {
        for ok in ["", "opus", "claude-opus-5-6[1m]", "us.anthropic.x:0"] {
            assert!(valid_model(ok), "{ok}");
        }
        for bad in ["--resume", "a b", "x;rm", "$(x)"] {
            assert!(!valid_model(bad), "{bad}");
        }
        let (root, mut s) = store("model");
        let mut m = meta("A");
        m.set.model = "opus".into();
        s.create("a", 3, m).unwrap();
        assert_eq!(s.model_for(3, Agent::Claude).as_deref(), Some("opus"));
        assert_eq!(s.model_for(3, Agent::Codex), None);
        assert_eq!(s.model_for(3, Agent::Local), None);
        assert_eq!(s.model_for(4, Agent::Claude), None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_role_from_git_gets_a_number_and_shows_no_changes() {
        let (root, mut s) = store("git");
        let dir = s.project_dir.join(DIR).join("deployer");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ROLE.md"), "job").unwrap();
        s.scan(true, || 9);
        assert!(s.seats.is_empty(), "no role.json: a draft of somewhere else");
        // Settings nobody should have typed there never reach a command line.
        std::fs::write(dir.join("role.json"), r#"{"v":1,"name":"Deployer","agent":"claude","model":"--x"}"#).unwrap();
        s.scan(true, || 9);
        assert_eq!((s.seats.len(), s.seats[0].id, s.seats[0].known), (1, 9, false));
        assert_eq!(s.seats[0].meta.set, Settings::default());
        assert!(!s.changed("deployer") && s.changes("deployer").is_empty());
        // The number is on this computer's disk.
        let again = RoleStore::beside(&root.join("home/sessions/k.txt"), &s.project_dir);
        assert_eq!(again.seats[0].id, 9);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_change_is_shown_and_undone() {
        let (root, mut s) = store("undo");
        let dir = s.project_dir.join(DIR).join("a");
        std::fs::create_dir_all(dir.join("scripts")).unwrap();
        std::fs::write(dir.join("ROLE.md"), "one").unwrap();
        std::fs::write(dir.join("scripts/x.sh"), "x").unwrap();
        s.create("a", 3, meta("A")).unwrap();
        assert!(!s.changed("a"));
        std::fs::write(dir.join("NOTES.md"), "n").unwrap();
        s.scan(true, || 0);
        assert!(!s.changed("a"), "notes alone light no dot");
        assert_eq!(s.changes("a").len(), 1, "but are shown");
        std::fs::write(dir.join("ROLE.md"), "two").unwrap();
        std::fs::remove_file(dir.join("scripts/x.sh")).unwrap();
        s.scan(true, || 0);
        assert!(s.changed("a"));
        let c = s.changes("a");
        assert_eq!(c.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), ["ROLE.md", "NOTES.md", "scripts/x.sh"]);
        assert_eq!((c[0].before.as_deref(), c[0].after.as_deref()), (Some("one"), Some("two")));
        s.undo("a", "ROLE.md").unwrap();
        s.undo("a", "scripts/x.sh").unwrap();
        s.undo("a", "NOTES.md").unwrap();
        assert!(s.changes("a").is_empty() && !s.changed("a"));
        assert!(!dir.join("NOTES.md").exists());
        for bad in ["../../x", "/etc/passwd", "", "nope"] {
            assert!(s.undo("a", bad).is_err(), "{bad}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_broken_role_json_keeps_the_last_good_one() {
        let (root, mut s) = store("broken");
        s.create("a", 3, meta("A")).unwrap();
        let path = s.project_dir.join(DIR).join("a/role.json");
        std::fs::write(&path, "<<<<<<< HEAD").unwrap();
        assert!(s.scan(true, || 0).is_empty());
        assert_eq!(s.seats[0].meta.name, "A");
        let mut m = meta("B");
        m.set.auto_compact = Some(60);
        s.write_meta("a", &m).unwrap();
        s.rescan("a");
        s.scans.clear();
        assert_eq!(s.scan(true, || 0), vec![3]);
        assert_eq!(s.seats[0].meta.name, "B");
        let _ = std::fs::remove_dir_all(root);
    }
}
