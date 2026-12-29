//! Roles, on the rows (docs/roles.md): who holds one, starting it, handing it
//! over, its waiting mail, and creating or deleting it. The store, the folders
//! and the texts are `crate::roles`.
//!
//! `Core::sessions` stays real processes only. A role is **held** while a row
//! with its number exists; otherwise it is a row only in what the frontend is
//! sent (`with_role_rows`), so statuses, badges, the updater's guard and the
//! checkpoint never see one.

use mulpex_core::agent::Agent;
use serde_json::{json, Value};

use super::{default_auto_compact, Core, NameSource};
use crate::roles::{self, DraftKind, Handover, Meta, Settings};
use crate::snapshot::{RoleMark, SessionInfo, SessionKind};

/// A parked message is JSON the helper wrote in one go; one that doesn't parse
/// is still being written and is left for the next tick.
fn whole(text: &str) -> bool {
    serde_json::from_str::<Value>(text).is_ok()
}

impl Core {
    /// Once per poll tick, right after `reap_dead`. `force`: look at the folders
    /// now rather than at their own pace (`roles::SCAN_EVERY`).
    pub fn tick_roles(&mut self, force: bool) {
        let mut next = self.next_id;
        self.roles.scan(force, || {
            next += 1;
            next - 1
        });
        self.next_id = next;
        if self.roles.seats.is_empty() {
            mulpex_core::roles::write(&self.state_dir, &[]);
            return;
        }
        let live = self.live_claude_ids();
        let seats: Vec<(usize, String, Agent, Option<u8>)> = self
            .roles
            .seats
            .iter()
            .map(|s| (s.id, s.meta.name.clone(), s.meta.set.agent(), s.meta.set.auto_compact))
            .collect();
        let mut persist = false;
        for (id, name, agent, auto_compact) in seats {
            if self.is_row(id) {
                persist |= self.dress_holder(id, &name, auto_compact);
            } else {
                // `claude#7` / `codex#7` reads right before it ever ran here.
                let mark = mulpex_core::agents_path(&self.state_dir, id);
                if !mark.exists() {
                    let _ = std::fs::write(mark, agent.word());
                }
            }
            if live.contains(&id) {
                self.unpark_mail(id);
            } else {
                self.park_mail(id);
            }
            self.advance_handover(id, live.contains(&id));
        }
        // How its row looks is remembered with the role, so it survives a quit
        // with nobody on it.
        let mut save = false;
        for i in 0..self.roles.seats.len() {
            let id = self.roles.seats[i].id;
            let (muted, collapsed) = (self.muted.contains(&id), self.collapsed.contains(&id));
            let seat = &mut self.roles.seats[i];
            if (seat.muted, seat.collapsed) != (muted, collapsed) {
                (seat.muted, seat.collapsed) = (muted, collapsed);
                save = true;
            }
        }
        if save {
            self.roles.save();
        }
        if persist {
            self.persist_sessions();
        }
        self.write_roles_file(&live);
        let marks = self.roles.seats.iter().map(|s| self.role_mark(s.id)).collect();
        self.roles.note_marks(marks);
    }

    fn is_row(&self, id: usize) -> bool {
        self.sessions.iter().any(|s| s.id == id)
    }

    /// The holder's row carries what the role says: its name, its auto-compact
    /// rule, a place at the top level. Returns whether anything was off.
    fn dress_holder(&mut self, id: usize, name: &str, auto_compact: Option<u8>) -> bool {
        let mut off = false;
        if self.names.get(&id).map(String::as_str) != Some(name) || !self.manual_names.contains(&id) {
            self.names.insert(id, name.to_string());
            self.name_by.insert(id, NameSource::User);
            self.manual_names.insert(id);
            self.fallback_names.remove(&id);
            self.mark_named(id);
            off = true;
        }
        if self.auto_compact.get(&id).copied() != auto_compact {
            match auto_compact {
                Some(p) => self.auto_compact.insert(id, p),
                None => self.auto_compact.remove(&id),
            };
            off = true;
        }
        self.parents.remove(&id).is_some() || off
    }

    /// What the helper knows about roles (`mulpex_core::roles`).
    fn write_roles_file(&self, live: &[usize]) {
        let entries: Vec<mulpex_core::roles::RoleEntry> = self
            .roles
            .seats
            .iter()
            .filter(|s| self.roles.present(&s.slug) || live.contains(&s.id))
            .map(|s| mulpex_core::roles::RoleEntry {
                slug: s.slug.clone(),
                name: s.meta.name.clone(),
                desc: s.meta.desc.clone(),
                id: s.id,
                held: live.contains(&s.id),
                dir: format!("{}/{}", roles::DIR, s.slug),
                worker_agent: s.meta.set.worker_agent.clone(),
            })
            .collect();
        mulpex_core::roles::write(&self.state_dir, &entries);
    }

    /// Mail for a role nobody is on goes into the store: the scratch dir it
    /// arrives in does not survive a real quit.
    fn park_mail(&mut self, id: usize) {
        let dir = self.state_dir.join("inbox").join(id.to_string());
        let Ok(entries) = std::fs::read_dir(&dir) else { return };
        let mut taken = Vec::new();
        for e in entries.flatten() {
            let Ok(name) = e.file_name().into_string() else { continue };
            let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
            if !whole(&text) {
                continue;
            }
            if let Some(seat) = self.roles.seat_mut(id) {
                seat.mail.insert(name, text);
                taken.push(e.path());
            }
        }
        if !taken.is_empty() && self.roles.save() {
            for p in taken {
                let _ = std::fs::remove_file(p);
            }
        }
    }

    /// ...and back into the inbox for its next holder.
    fn unpark_mail(&mut self, id: usize) {
        let Some(seat) = self.roles.seat_mut(id).filter(|s| !s.mail.is_empty()) else { return };
        let mail = std::mem::take(&mut seat.mail);
        let dir = self.state_dir.join("inbox").join(id.to_string());
        let _ = std::fs::create_dir_all(&dir);
        let left: std::collections::BTreeMap<String, String> =
            mail.into_iter().filter(|(name, text)| std::fs::write(dir.join(name), text).is_err()).collect();
        if let Some(seat) = self.roles.seat_mut(id) {
            seat.mail = left;
        }
        self.roles.save();
    }

    /// Take back a hand over request nobody has read: the next one on the row
    /// would obey it, and hand over a job it has only just been given. Returns
    /// whether there was one.
    fn drop_handover_mail(&self, id: usize) -> bool {
        let Ok(entries) = std::fs::read_dir(self.state_dir.join("inbox").join(id.to_string())) else { return false };
        entries
            .flatten()
            .filter(|e| {
                std::fs::read_to_string(e.path())
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                    .and_then(|v| v["body"].as_str().map(roles::is_handover_mail))
                    .unwrap_or(false)
            })
            .filter(|e| std::fs::remove_file(e.path()).is_ok())
            .count()
            > 0
    }

    /// Swap a role whose holder said its notes are saved, once its turn is over.
    fn advance_handover(&mut self, id: usize, live: bool) {
        let Some(state) = self.roles.seat(id).and_then(|s| s.handover) else { return };
        if !live {
            self.set_handover(id, None);
            return;
        }
        let word = std::fs::read_to_string(self.state_dir.join(id.to_string())).unwrap_or_default();
        let over = match word.trim() {
            "needs" => false,
            "working" => mulpex_core::only_background_work(&self.state_dir, id),
            _ => true,
        };
        if state == Handover::Ready && over {
            if let Err(e) = self.swap_holder(id) {
                eprintln!("[roles] hand over of #{id} failed: {e}");
                if self.live_claude_ids().contains(&id) {
                    self.send_app_message(id, &format!("The hand over failed ({e}), so you keep the role. Tell the user."));
                }
            }
        }
    }

    fn set_handover(&mut self, id: usize, to: Option<Handover>) {
        if let Some(seat) = self.roles.seat_mut(id) {
            seat.handover = to;
            self.roles.save();
        }
    }

    /// A fresh claude on the role's own row, with its number, workers and mail.
    fn swap_holder(&mut self, id: usize) -> Result<(), String> {
        self.set_handover(id, None);
        self.drop_handover_mail(id);
        let seat = self.roles.seat(id).ok_or("the role is gone")?;
        let (agent, name, slug) = (seat.meta.set.agent(), seat.meta.name.clone(), seat.slug.clone());
        let prompt = roles::start_prompt(&name, &slug, &self.workers_of(id));
        self.replace_with_agent(id, agent, prompt).map_err(|e| e.to_string())?;
        self.role_swaps.push(id);
        Ok(())
    }

    /// Rows that changed hands since the last call (`session-restarted`).
    pub fn take_role_swaps(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.role_swaps)
    }

    fn workers_of(&self, id: usize) -> Vec<String> {
        let live = self.live_claude_ids();
        let mut ids: Vec<usize> =
            self.parents.iter().filter(|(c, p)| **p == id && live.contains(c)).map(|(c, _)| *c).collect();
        ids.sort();
        ids.into_iter()
            .map(|c| match self.display_name(c) {
                Some(n) => format!("{} ({n})", mulpex_core::addr(&self.state_dir, c)),
                None => mulpex_core::addr(&self.state_dir, c),
            })
            .collect()
    }

    // ---- what the frontend is sent --------------------------------------------

    pub(super) fn role_mark(&self, id: usize) -> Option<RoleMark> {
        let s = self.roles.seat(id)?;
        let held = self.is_row(id);
        Some(RoleMark {
            slug: s.slug.clone(),
            desc: s.meta.desc.clone(),
            held,
            mail: if held { 0 } else { s.mail.len() },
            changed: self.roles.changed(&s.slug),
            missing: !self.roles.present(&s.slug),
            handover: s.handover,
            known_here: s.known,
        })
    }

    /// Roles first, in their own order, with a row for each one nobody is on.
    /// An empty role whose folder is not in the project now (another branch) is
    /// left out, and its workers show at the top level meanwhile.
    pub(super) fn with_role_rows(&self, mut rows: Vec<SessionInfo>) -> Vec<SessionInfo> {
        let mut out = Vec::with_capacity(rows.len() + self.roles.seats.len());
        let mut hidden = Vec::new();
        for s in &self.roles.seats {
            if let Some(at) = rows.iter().position(|r| r.id == s.id) {
                out.push(rows.remove(at));
            } else if self.roles.present(&s.slug) {
                out.push(self.empty_row(s));
            } else {
                hidden.push(s.id);
            }
        }
        out.append(&mut rows);
        for r in &mut out {
            if r.parent.is_some_and(|p| hidden.contains(&p)) {
                r.parent = None;
            }
        }
        out
    }

    fn empty_row(&self, s: &roles::Seat) -> SessionInfo {
        let board = self.board.with(|b| b.counts(s.id));
        SessionInfo {
            id: s.id,
            name: Some(s.meta.name.clone()),
            muted: self.muted.contains(&s.id),
            parent: None,
            collapsed: self.collapsed.contains(&s.id),
            auto_compact: s.meta.set.auto_compact,
            kind: SessionKind::from(s.meta.set.agent()),
            exited: false,
            failed: None,
            board_open: board.open,
            board_unread: board.unread,
            board_urgent: board.urgent,
            outdated: false,
            worked: false,
            save: None,
            closing_at: None,
            closing_by: None,
            role: self.role_mark(s.id),
            stuck: None,
        }
    }

    /// The Roles tab's list.
    pub fn roles_view(&self) -> Value {
        let roles: Vec<Value> = self
            .roles
            .seats
            .iter()
            .filter(|s| self.roles.present(&s.slug) || self.is_row(s.id))
            .map(|s| {
                json!({
                    "slug": s.slug, "id": s.id, "name": s.meta.name, "desc": s.meta.desc,
                    "settings": s.meta.set, "mark": self.role_mark(s.id),
                })
            })
            .collect();
        let live = self.live_claude_ids();
        let drafts: Vec<Value> = self
            .roles
            .drafts
            .iter()
            .map(|d| {
                json!({
                    "slug": d.slug, "name": d.name, "desc": d.desc, "kind": d.kind, "ready": d.ready,
                    "settings": d.set, "instance": d.instance, "open": live.contains(&d.instance),
                    // A claude holds one role at most.
                    "can_hold": live.contains(&d.instance) && !self.roles.is_seat(d.instance),
                })
            })
            .collect();
        json!({ "roles": roles, "drafts": drafts })
    }

    /// One role (or draft) in full: its files as text, and what changed.
    pub fn role_detail(&self, slug: &str) -> Result<Value, String> {
        let is_draft = self.roles.draft(slug).is_ok();
        if !is_draft {
            self.roles.by_slug(slug)?;
        }
        let files: Vec<Value> = self
            .roles
            .files(slug)
            .into_iter()
            .map(|(path, c)| json!({ "path": path, "text": c.text() }))
            .collect();
        Ok(json!({
            "slug": slug,
            "dir": format!("{}/{slug}", roles::DIR),
            "files": files,
            "changes": if is_draft { Vec::new() } else { self.roles.changes(slug) },
        }))
    }

    // ---- making one -----------------------------------------------------------

    /// "Make this a role…": the claude on `id` writes the draft of its own job.
    pub fn role_from_row(&mut self, id: usize, name: &str, words: &str, set: Settings) -> Result<String, String> {
        set.check()?;
        self.can_write_a_draft(id)?;
        if self.roles.is_seat(id) {
            return Err("It already holds a role".into());
        }
        let (name, slug) = self.new_draft(name, "", id, DraftKind::Convert, set)?;
        self.send_app_message(id, &roles::convert_message(&name, &slug, words));
        Ok(slug)
    }

    /// New role: a claude of its own asks what it needs and writes it.
    pub fn role_new(&mut self, name: &str, words: &str, set: Settings) -> Result<SessionInfo, String> {
        set.check()?;
        let agent = set.agent();
        let auto_compact = set.auto_compact;
        let id = self.next_id;
        let (name, slug) = self.new_draft(name, "", id, DraftKind::New, set)?;
        let info = match self.spawn_with(agent, None, Some(roles::new_prompt(&name)), None, true) {
            Ok(info) => info,
            Err(e) => {
                self.roles.drafts.retain(|d| d.slug != slug);
                let _ = self.roles.delete_folder(&slug);
                self.roles.save();
                return Err(e.to_string());
            }
        };
        self.dress_holder(id, &name, auto_compact);
        self.send_app_message(id, &roles::new_message(&name, &slug, words));
        Ok(SessionInfo { name: Some(name), auto_compact, ..info })
    }

    fn can_write_a_draft(&self, id: usize) -> Result<(), String> {
        if self.agent_of(id) == Some(Agent::Local) {
            return Err("A local coder can't hold a role yet".into());
        }
        if !self.live_claude_ids().contains(&id) {
            return Err("Only a running claude or codex can become a role".into());
        }
        if let Some(d) = self.roles.drafts.iter().find(|d| d.instance == id) {
            return Err(format!("It is already writing the role \"{}\"; finish or discard that draft first", d.name));
        }
        Ok(())
    }

    fn new_draft(&mut self, name: &str, desc: &str, instance: usize, kind: DraftKind, set: Settings) -> Result<(String, String), String> {
        let name = self.roles.check_name(name, None)?;
        let slug = self.roles.new_slug(&name);
        let dir = self.roles.dir_of(&slug)?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
        self.roles.drafts.push(roles::Draft {
            slug: slug.clone(),
            name: name.clone(),
            desc: desc.trim().to_string(),
            instance,
            kind,
            ready: false,
            set,
        });
        self.roles.save();
        Ok((name, slug))
    }

    /// Create: the draft becomes a role. `take`: the claude that wrote it holds
    /// it (always so for "Make this a role…" and New role, while it is open).
    /// Returns the role's number, whether it is held, and whether git ignores
    /// its folder, which would keep it from every other computer.
    pub fn role_create(&mut self, slug: &str, name: &str, desc: &str, set: Settings, take: bool) -> Result<Value, String> {
        set.check()?;
        let draft = self.roles.draft(slug)?.clone();
        let name = self.roles.check_name(name, Some(slug))?;
        if !self.roles.dir_of(slug)?.join("ROLE.md").is_file() {
            return Err("There is no ROLE.md in the draft yet".into());
        }
        let writer = self.live_claude_ids().contains(&draft.instance);
        let holds = writer && !self.roles.is_seat(draft.instance) && (take || draft.kind != DraftKind::Chat);
        let id = if holds { draft.instance } else { self.next_id };
        self.roles.create(slug, id, Meta { v: 1, name: name.clone(), desc: desc.trim().to_string(), set })?;
        self.next_id = self.next_id.max(id + 1);
        if writer {
            self.send_app_message(draft.instance, &roles::created_message(&name, slug, draft.kind, holds));
        }
        self.tick_roles(false);
        let ignored = std::process::Command::new("git")
            .args(["check-ignore", "-q", &format!("{}/{slug}/ROLE.md", roles::DIR)])
            .current_dir(&self.project_dir)
            .output()
            .is_ok_and(|o| o.status.success());
        Ok(json!({ "id": id, "held": holds, "ignored": ignored }))
    }

    /// Ask for changes: back to the claude that wrote the draft.
    pub fn role_ask_changes(&mut self, slug: &str, text: &str) -> Result<(), String> {
        let d = self.roles.draft(slug)?.clone();
        if text.trim().is_empty() {
            return Err("Say what to change".into());
        }
        if !self.live_claude_ids().contains(&d.instance) {
            return Err("The claude that wrote it is closed. You can create the role and change it later, or discard it".into());
        }
        self.send_app_message(d.instance, &roles::changes_message(&d.name, text));
        if let Some(d) = self.roles.draft_mut(slug) {
            d.ready = false;
        }
        self.roles.save();
        Ok(())
    }

    pub fn role_discard(&mut self, slug: &str) -> Result<(), String> {
        let d = self.roles.draft(slug)?.clone();
        self.roles.delete_folder(slug)?;
        self.roles.drafts.retain(|x| x.slug != slug);
        self.roles.save();
        if self.live_claude_ids().contains(&d.instance) {
            self.send_app_message(d.instance, &roles::discarded_message(&d.name));
        }
        Ok(())
    }

    // ---- running one ----------------------------------------------------------

    /// Put a fresh claude on an empty role: its number, its workers, its mail.
    /// `anyway`: the user was asked about another computer and said yes.
    pub fn role_start(&mut self, slug: &str, anyway: bool, focus: bool) -> Result<SessionInfo, String> {
        let seat = self.roles.by_slug(slug)?.clone();
        let id = seat.id;
        if self.is_row(id) {
            return Err(format!("\"{}\" is already running", seat.meta.name));
        }
        if !self.roles.present(slug) {
            return Err(format!("{}/{slug} is not in the project now", roles::DIR));
        }
        if !seat.known && !anyway {
            return Err("This role may already run on another computer".into());
        }
        // Nothing of the last holder's process may speak for the new one.
        self.forget_session_files(id);
        let _ = std::fs::remove_file(self.state_dir.join("armed").join(id.to_string()));
        self.wakes.forget(id);
        // A conversation kept after a failed restore would come back on this row
        // at the next launch, beside the new one.
        self.sticky.retain(|(_, s)| s.id != Some(id));
        self.unpark_mail(id);
        self.drop_handover_mail(id);
        let set = &seat.meta.set;
        let prompt = roles::start_prompt(&seat.meta.name, slug, &self.workers_of(id));
        let info = self
            .spawn_with_parent(Some(id), set.agent(), None, Agent::Claude, Some(prompt), None, focus)
            .map_err(|e| e.to_string())?;
        self.dress_holder(id, &seat.meta.name, set.auto_compact);
        if let Some(s) = self.roles.seat_mut(id) {
            s.known = true;
            s.handover = None;
        }
        self.roles.save();
        self.write_roles_file(&self.live_claude_ids());
        Ok(SessionInfo {
            name: Some(seat.meta.name),
            auto_compact: set.auto_compact,
            muted: self.muted.contains(&id),
            collapsed: self.collapsed.contains(&id),
            role: self.role_mark(id),
            ..info
        })
    }

    /// Hand over: `start` asks the holder to save its notes first, `now` swaps
    /// at once, `cancel` keeps the holder.
    pub fn role_handover(&mut self, slug: &str, action: &str) -> Result<(), String> {
        let (id, state, name) = {
            let s = self.roles.by_slug(slug)?;
            (s.id, s.handover, s.meta.name.clone())
        };
        if !self.live_claude_ids().contains(&id) {
            return Err(format!("Nobody is on \"{name}\" now"));
        }
        match action {
            // Nothing was said to it yet, so it has nothing to write down.
            "start" if !self.worked.contains(&id) => self.swap_holder(id),
            "now" => self.swap_holder(id),
            "start" if state.is_some() => Ok(()),
            "start" => {
                self.set_handover(id, Some(Handover::Asked));
                self.send_app_message(id, &roles::handover_message(&name, slug));
                Ok(())
            }
            "cancel" => {
                if state.is_some() {
                    self.set_handover(id, None);
                    if !self.drop_handover_mail(id) {
                        self.send_app_message(id, roles::HANDOVER_CANCELLED);
                    }
                }
                Ok(())
            }
            _ => Err("Unknown hand over step".into()),
        }
    }

    // ---- changing one ---------------------------------------------------------

    /// The settings form: name, sentence and what the role runs with. A new
    /// agent or model reaches the row when the next claude starts on it.
    pub fn role_settings(&mut self, slug: &str, name: &str, desc: &str, set: Settings) -> Result<(), String> {
        set.check()?;
        let name = self.roles.check_name(name, Some(slug))?;
        let id = self.roles.by_slug(slug)?.id;
        self.write_role_meta(id, |m| *m = Meta { v: 1, name, desc: desc.trim().to_string(), set })
    }

    pub(super) fn role_rename(&mut self, id: usize, name: &str) -> Result<(), String> {
        let slug = self.roles.seat(id).ok_or("That role is gone")?.slug.clone();
        let name = self.roles.check_name(name, Some(&slug))?;
        self.write_role_meta(id, |m| m.name = name)
    }

    /// The auto-compact menu on a role's row changes the role.
    pub(super) fn role_auto_compact(&mut self, id: usize, pct: Option<u8>) {
        if self.roles.is_seat(id) {
            let _ = self.write_role_meta(id, |m| m.set.auto_compact = pct);
        }
    }

    fn write_role_meta(&mut self, id: usize, change: impl FnOnce(&mut Meta)) -> Result<(), String> {
        let seat = self.roles.seat(id).ok_or("That role is gone")?;
        let mut meta = seat.meta.clone();
        change(&mut meta);
        if meta == seat.meta {
            return Ok(());
        }
        let slug = seat.slug.clone();
        self.roles.write_meta(&slug, &meta)?;
        if self.is_row(id) && self.dress_holder(id, &meta.name, meta.set.auto_compact) {
            self.persist_sessions();
        }
        if let Some(s) = self.roles.seat_mut(id) {
            s.meta = meta;
        }
        self.roles.save();
        Ok(())
    }

    pub fn role_seen(&mut self, slug: &str) -> Result<(), String> {
        self.roles.by_slug(slug)?;
        self.roles.mark_seen(slug);
        Ok(())
    }

    pub fn role_undo(&mut self, slug: &str, path: &str) -> Result<(), String> {
        let id = self.roles.by_slug(slug)?.id;
        self.roles.undo(slug, path)?;
        if self.live_claude_ids().contains(&id) {
            self.send_app_message(id, &roles::undo_message(slug, path));
        }
        Ok(())
    }

    /// Delete the role and its folder. A claude on it stays, as a normal row that
    /// keeps the name. With nobody on it, its workers move to the top level and
    /// its waiting mail goes back to whoever sent it.
    pub fn role_delete(&mut self, slug: &str) -> Result<(), String> {
        let seat = self.roles.by_slug(slug)?.clone();
        self.roles.delete_folder(slug)?;
        self.roles.seats.retain(|s| s.slug != slug);
        self.roles.save();
        if self.live_claude_ids().contains(&seat.id) {
            self.send_app_message(seat.id, &roles::deleted_message(&seat.meta.name, slug));
        } else if !self.is_row(seat.id) {
            self.parents.retain(|_, p| *p != seat.id);
            self.muted.remove(&seat.id);
            self.collapsed.remove(&seat.id);
            // `hub_snapshot` bounces mail addressed to a number nobody has.
            let dir = self.state_dir.join("inbox").join(seat.id.to_string());
            let _ = std::fs::create_dir_all(&dir);
            for (name, text) in &seat.mail {
                let _ = std::fs::write(dir.join(name), text);
            }
        }
        self.persist_sessions();
        self.tick_roles(false);
        Ok(())
    }

    /// The order of the Roles group follows a drag; rows not named keep theirs.
    pub(super) fn reorder_roles(&mut self, ids: &[usize]) {
        let before: Vec<usize> = self.roles.seats.iter().map(|s| s.id).collect();
        self.roles.seats.sort_by_key(|s| ids.iter().position(|id| *id == s.id).unwrap_or(usize::MAX));
        if self.roles.seats.iter().map(|s| s.id).ne(before) {
            self.roles.save();
        }
    }

    // ---- hub_role ---------------------------------------------------------------

    /// `hub_role`, from the claude `v["from"]`.
    pub(super) fn role_request(&mut self, v: &Value) -> (Value, bool) {
        match self.role_action(v) {
            Ok(mut out) => {
                out["ok"] = json!(true);
                (out, true)
            }
            Err(e) => (json!({ "ok": false, "error": e }), false),
        }
    }

    fn role_action(&mut self, v: &Value) -> Result<Value, String> {
        let from = v.get("from").and_then(Value::as_u64).unwrap_or(0) as usize;
        let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
        match text("action").as_str() {
            "list" => {
                let live = self.live_claude_ids();
                let roles: Vec<Value> = self
                    .roles
                    .seats
                    .iter()
                    .filter(|s| self.roles.present(&s.slug) || live.contains(&s.id))
                    .map(|s| {
                        json!({
                            "name": s.meta.name, "about": s.meta.desc, "dir": format!("{}/{}", roles::DIR, s.slug),
                            "address": mulpex_core::addr(&self.state_dir, s.id), "held": live.contains(&s.id),
                            "you": s.id == from,
                        })
                    })
                    .collect();
                let mine = self.roles.drafts.iter().find(|d| d.instance == from).map(|d| {
                    json!({ "name": d.name, "dir": format!("{}/{}", roles::DIR, d.slug), "waits_for_the_user": d.ready })
                });
                Ok(json!({ "roles": roles, "your_draft": mine }))
            }
            "draft" => {
                self.can_write_a_draft(from)?;
                let agent = self.agent_of(from).unwrap_or_default();
                let set = Settings { agent: agent.word().into(), auto_compact: default_auto_compact(agent), ..Settings::default() };
                let (name, slug) = self.new_draft(&text("name"), &text("about"), from, DraftKind::Chat, set)?;
                Ok(json!({ "dir": format!("{}/{slug}", roles::DIR), "note": roles::guide(&name, &slug) }))
            }
            "submit" => {
                let d = self
                    .roles
                    .drafts
                    .iter()
                    .find(|d| d.instance == from)
                    .cloned()
                    .ok_or("you are not writing a role draft. Start one with action \"draft\", only if the user asked for a role")?;
                let role = self.roles.dir_of(&d.slug)?.join("ROLE.md");
                if std::fs::read_to_string(&role).map_or(true, |t| t.trim().is_empty()) {
                    return Err(format!("{}/{}/ROLE.md is missing or empty", roles::DIR, d.slug));
                }
                let about = text("about");
                if about.is_empty() && d.desc.is_empty() {
                    return Err("pass `about`: one short sentence saying what the role does".into());
                }
                if let Some(d) = self.roles.draft_mut(&d.slug) {
                    d.ready = true;
                    if !about.is_empty() {
                        d.desc = about;
                    }
                }
                self.roles.save();
                Ok(json!({ "note": "The draft waits for the user in Mulpex's Roles tab. Tell them in one line and end your turn: Mulpex messages you what they decide. Don't touch the folder or commit it meanwhile." }))
            }
            "handover_ready" => match self.roles.seat(from).map(|s| s.handover) {
                None => Err("you hold no role".into()),
                Some(None) => Err("no hand over is under way: the user did not ask for one, or cancelled it. You keep the role".into()),
                Some(Some(_)) => {
                    self.set_handover(from, Some(Handover::Ready));
                    Ok(json!({ "note": "End your turn now. A fresh instance takes this row when it ends." }))
                }
            },
            _ => Err("`action` must be list, draft, submit or handover_ready".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::tests::{scratch_core, wait_until, TEST_GEOMETRY};
    use super::*;

    fn write_role(project: &Path, slug: &str, name: &str) {
        let dir = project.join(roles::DIR).join(slug);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ROLE.md"), "the job").unwrap();
        std::fs::write(dir.join("role.json"), format!(r#"{{"v":1,"name":"{name}"}}"#)).unwrap();
    }

    /// A running claude that became the role `name`, through the same steps the
    /// dialogs take.
    fn convert(core: &mut Core, name: &str) -> (usize, String) {
        let id = core.spawn_instance().unwrap().id;
        let slug = core.role_from_row(id, name, "", Settings::default()).unwrap();
        std::fs::write(core.project_dir.join(roles::DIR).join(&slug).join("ROLE.md"), "the job").unwrap();
        let (out, ok) = core.role_request(&json!({ "from": id, "action": "submit", "about": "ships it" }));
        assert!(ok, "{out}");
        core.role_create(&slug, name, "ships it", Settings::default(), false).unwrap();
        (id, slug)
    }

    fn close(core: &mut Core, id: usize) {
        core.close(id);
        assert!(wait_until(|| core.reap_dead().contains(&id)));
        core.tick_roles(true);
    }

    fn inbox(core: &Core, id: usize) -> usize {
        std::fs::read_dir(core.state_dir.join("inbox").join(id.to_string())).map_or(0, |d| d.count())
    }

    /// The app's own messages to the claude, which no real claude is here to read.
    fn read_mail(core: &Core, id: usize) {
        let _ = std::fs::remove_dir_all(core.state_dir.join("inbox").join(id.to_string()));
    }

    /// The whole point: the claude goes, the job's number, workers and mail stay,
    /// and the next claude gets all three.
    #[test]
    fn a_role_outlives_its_claude() {
        let (_env, root, mut core) = scratch_core("roleseat");
        let (id, slug) = convert(&mut core, "Deployer");
        let worker = core.spawn_instance_with_task_as(id, "x".into(), None).unwrap().id;
        assert_eq!(core.display_name(id).as_deref(), Some("Deployer"));
        assert_eq!(core.session_infos()[0].id, id, "roles come first");
        read_mail(&core, id);
        core.tick_roles(false);
        core.roles.take_dirty();
        core.tick_roles(false);
        assert!(!core.roles.take_dirty(), "a quiet tick announces nothing");

        close(&mut core, id);
        core.tick_roles(false);
        assert!(core.roles.take_dirty(), "the Roles tab hears that nobody is on it");
        assert_eq!(core.parents.get(&worker), Some(&id), "the worker stays under the empty role");
        assert!(!core.sessions.iter().any(|s| s.id == id), "no process stands for it");
        let row = core.session_infos().remove(0);
        assert_eq!((row.id, row.role.as_ref().unwrap().held), (id, false));
        assert_eq!(row.name.as_deref(), Some("Deployer"));
        assert!(core.roles.changes(&slug).is_empty());

        // Mail that comes meanwhile is stored once, not bounced.
        for i in 0..2 {
            let dir = core.state_dir.join("inbox").join(id.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("m{i}.json")), format!(r#"{{"from":{worker},"body":"m{i}"}}"#)).unwrap();
        }
        core.hub_snapshot();
        core.tick_roles(false);
        core.tick_roles(false);
        assert_eq!(inbox(&core, id), 0);
        assert_eq!(core.role_mark(id).unwrap().mail, 2);

        let info = core.role_start(&slug, false, true).unwrap();
        assert_eq!(info.id, id, "the same number");
        assert!(core.role_start(&slug, false, true).is_err(), "one holder at a time");
        core.tick_roles(false);
        core.tick_roles(false);
        assert_eq!(core.role_mark(id).unwrap().mail, 0);
        assert_eq!(inbox(&core, id), 2, "both messages wait for the new claude");
        assert_eq!(core.workers_of(id).len(), 1);
        assert!(core.next_id > worker);

        core.teardown();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Quit with nobody on it: number, waiting mail and looks come back, and a new
    /// row never takes the number.
    #[test]
    fn an_empty_role_survives_a_quit() {
        let (_env, root, mut core) = scratch_core("rolequit");
        let (id, _) = convert(&mut core, "Deployer");
        read_mail(&core, id);
        close(&mut core, id);
        core.set_muted(id, true);
        let dir = core.state_dir.join("inbox").join(id.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("m.json"), r#"{"from":9,"body":"hi"}"#).unwrap();
        core.tick_roles(false);
        core.persist_sessions();
        core.teardown();
        let project = core.project_dir.clone();
        drop(core);

        let mut core =
            Core::open(2, project, Path::new("/nonexistent/mulpex-helper"), root.join("state2"), TEST_GEOMETRY).unwrap();
        let rows = core.session_infos();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].id, rows[0].muted), (id, true));
        assert_eq!(rows[0].role.as_ref().unwrap().mail, 1);
        assert!(core.spawn_instance().unwrap().id > id);

        core.teardown();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A role that came with git was never run here: Start asks first.
    #[test]
    fn a_role_from_another_computer_asks_first() {
        let (_env, root, mut core) = scratch_core("rolegit");
        write_role(&core.project_dir, "deployer", "Deployer");
        core.tick_roles(true);
        let id = core.roles.by_slug("deployer").unwrap().id;
        assert!(!core.role_mark(id).unwrap().known_here);
        assert!(core.role_start("deployer", false, true).is_err());
        assert!(core.sessions.is_empty());
        assert_eq!(core.role_start("deployer", true, true).unwrap().id, id);
        assert!(core.role_mark(id).unwrap().known_here);

        core.teardown();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Rows go under a role, also an empty one; a role goes under nothing.
    #[test]
    fn a_role_is_always_top_level() {
        let (_env, root, mut core) = scratch_core("roletop");
        let (id, slug) = convert(&mut core, "Deployer");
        let other = core.spawn_instance().unwrap().id;
        assert!(!core.reparent(id, Some(other), &[other, id]));
        close(&mut core, id);
        assert!(core.reparent(other, Some(id), &[id, other]));

        // Deleting it empties the group and lets the worker go.
        core.role_delete(&slug).unwrap();
        assert!(!core.project_dir.join(roles::DIR).join(&slug).exists());
        assert!(core.parents.is_empty());
        assert_eq!(core.session_infos().len(), 1);

        core.teardown();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Discard removes the draft folder and nothing else; delete under a running
    /// claude leaves a normal row with the name.
    #[test]
    fn a_draft_is_discarded_and_a_held_role_deleted() {
        let (_env, root, mut core) = scratch_core("roledraft");
        let id = core.spawn_instance().unwrap().id;
        let slug = core.role_from_row(id, "Deployer", "", Settings::default()).unwrap();
        assert!(core.role_from_row(id, "Other", "", Settings::default()).is_err(), "one draft at a time");
        assert!(core.role_create(&slug, "Deployer", "", Settings::default(), true).is_err(), "no ROLE.md yet");
        core.role_discard(&slug).unwrap();
        assert!(core.roles.drafts.is_empty() && core.roles.seats.is_empty());
        assert!(!core.project_dir.join(roles::DIR).join(&slug).exists());

        let (id, slug) = convert(&mut core, "Deployer");
        core.role_delete(&slug).unwrap();
        assert!(core.role_mark(id).is_none());
        assert_eq!(core.display_name(id).as_deref(), Some("Deployer"));

        core.teardown();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The row changes hands only after the holder said so AND its turn ended;
    /// a cancel in between keeps it.
    #[test]
    fn a_hand_over_waits_for_the_end_of_the_turn() {
        let (_env, root, mut core) = scratch_core("rolehand");
        let (id, slug) = convert(&mut core, "Deployer");
        core.worked.insert(id);
        let status = core.state_dir.join(id.to_string());
        let ready = json!({ "from": id, "action": "handover_ready" });
        assert!(!core.role_request(&ready).1, "nobody asked");

        core.role_handover(&slug, "start").unwrap();
        std::fs::write(&status, "working").unwrap();
        assert!(core.role_request(&ready).1);
        core.role_handover(&slug, "cancel").unwrap();
        std::fs::write(&status, "waiting").unwrap();
        core.tick_roles(false);
        assert!(core.take_role_swaps().is_empty(), "cancelled");

        core.role_handover(&slug, "start").unwrap();
        std::fs::write(&status, "working").unwrap();
        assert!(core.role_request(&ready).1);
        core.tick_roles(false);
        assert!(core.take_role_swaps().is_empty(), "still in its turn");
        std::fs::write(&status, "waiting").unwrap();
        core.tick_roles(false);
        assert_eq!(core.take_role_swaps(), vec![id]);
        assert_eq!(core.role_mark(id).unwrap().handover, None);
        assert!(core.live_claude_ids().contains(&id));

        // "Swap now" on a request nobody read: the fresh one must not obey it.
        core.worked.insert(id);
        read_mail(&core, id);
        core.role_handover(&slug, "start").unwrap();
        assert_eq!(inbox(&core, id), 1);
        core.role_handover(&slug, "cancel").unwrap();
        assert_eq!(inbox(&core, id), 0, "unread, so there is nothing to call off");
        core.role_handover(&slug, "start").unwrap();
        core.role_handover(&slug, "now").unwrap();
        assert_eq!(inbox(&core, id), 0);

        core.teardown();
        let _ = std::fs::remove_dir_all(&root);
    }
}
