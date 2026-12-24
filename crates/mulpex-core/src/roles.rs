//! Roles, as the helper sees them: `<state dir>/roles.json`, written by the app
//! (`src-tauri/src/roles.rs`, `Core::sync_roles_file`) and read here by the hook
//! and the MCP server. A **role** is a saved long-lived job of the project; it
//! keeps one instance number for good, whether a claude is on it or not. See
//! docs/roles.md.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// The file the app publishes the project's roles in.
pub const ROLES_FILE: &str = "roles.json";

/// `rolereread/<id>` = that instance's conversation was just compacted and it has
/// not been told yet to re-read its role. Codex only: its `SessionStart` output
/// is not where a compaction's note goes, so the next hook carries it.
pub const REREAD_DIR: &str = "rolereread";

pub fn reread_path(state_dir: &Path, id: usize) -> PathBuf {
    state_dir.join(REREAD_DIR).join(id.to_string())
}

/// One role of this project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleEntry {
    pub slug: String,
    pub name: String,
    pub desc: String,
    /// The number the role keeps for good.
    pub id: usize,
    /// An instance is on it right now (live, a hub peer). Otherwise the role is
    /// empty: mail to it waits until the user starts it.
    pub held: bool,
    /// Its folder, relative to the project (`mulpex/roles/deployer`).
    pub dir: String,
    /// The agent its workers get when `hub_spawn` names none.
    pub worker_agent: Option<String>,
}

impl RoleEntry {
    fn to_json(&self) -> Value {
        json!({
            "slug": self.slug, "name": self.name, "desc": self.desc, "id": self.id,
            "held": self.held, "dir": self.dir, "worker_agent": self.worker_agent,
        })
    }

    fn from_json(v: &Value) -> Option<RoleEntry> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        Some(RoleEntry {
            slug: s("slug"),
            name: s("name"),
            desc: s("desc"),
            id: v.get("id")?.as_u64()? as usize,
            held: v.get("held").and_then(Value::as_bool).unwrap_or(false),
            dir: s("dir"),
            worker_agent: v.get("worker_agent").and_then(Value::as_str).map(str::to_string),
        })
    }
}

/// The project's roles; empty when there are none (or no app wrote the file).
pub fn read(state_dir: &Path) -> Vec<RoleEntry> {
    std::fs::read_to_string(state_dir.join(ROLES_FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_array().map(|a| a.iter().filter_map(RoleEntry::from_json).collect()))
        .unwrap_or_default()
}

/// Publish `roles`, writing only when the bytes differ.
pub fn write(state_dir: &Path, roles: &[RoleEntry]) {
    let path = state_dir.join(ROLES_FILE);
    if roles.is_empty() {
        let _ = std::fs::remove_file(&path);
        return;
    }
    let text = Value::Array(roles.iter().map(RoleEntry::to_json).collect()).to_string();
    if std::fs::read_to_string(&path).ok().as_deref() == Some(text.as_str()) {
        return;
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, &text).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// The role instance `id` is on.
pub fn held_by(state_dir: &Path, id: usize) -> Option<RoleEntry> {
    read(state_dir).into_iter().find(|r| r.id == id && r.held)
}

/// The role with number `id` that nobody is on: mail to it waits.
pub fn empty_with_id(state_dir: &Path, id: usize) -> Option<RoleEntry> {
    read(state_dir).into_iter().find(|r| r.id == id && !r.held)
}

/// The role called `name` (its name or its folder's), any case.
pub fn by_name(state_dir: &Path, name: &str) -> Option<RoleEntry> {
    let n = name.trim().to_lowercase();
    if n.is_empty() {
        return None;
    }
    let roles = read(state_dir);
    roles
        .iter()
        .find(|r| r.name.to_lowercase() == n)
        .or_else(|| roles.iter().find(|r| r.slug == n))
        .cloned()
}

/// What the holder is told on every turn. One line: it rides on all of them.
pub fn holder_line(r: &RoleEntry) -> String {
    format!(
        "[Mulpex role] You hold the role \"{}\" of this project. Its folder is {}/: ROLE.md says how the \
         job is done, NOTES.md holds its current state. Keep both true as you work: save a lasting lesson \
         or a changed procedure in ROLE.md and the current state in NOTES.md (there, not in your own \
         memory). Commit its changes by themselves, without pushing just for them; role.json is written \
         by Mulpex, so commit it too but don't edit it. The next holder knows only what is written there.",
        r.name, r.dir
    )
}

/// What the holder is told right after its conversation was compacted.
pub fn reread_line(r: &RoleEntry) -> String {
    format!(
        "[Mulpex role] The conversation was just compacted. Before you continue, read {}/ROLE.md and \
         {}/NOTES.md again: you hold the role \"{}\", and the summary does not carry them in full.",
        r.dir, r.dir, r.name
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: usize, name: &str, held: bool) -> RoleEntry {
        RoleEntry {
            slug: name.to_lowercase(),
            name: name.into(),
            desc: "d".into(),
            id,
            held,
            dir: format!("mulpex/roles/{}", name.to_lowercase()),
            worker_agent: None,
        }
    }

    #[test]
    fn the_file_round_trips_and_goes_away_with_the_last_role() {
        let dir = std::env::temp_dir().join(format!("mulpex-roles-{}", crate::persist::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let roles = vec![entry(7, "Deployer", true), entry(9, "Autopilot", false)];
        write(&dir, &roles);
        assert_eq!(read(&dir), roles);
        assert_eq!(held_by(&dir, 7).unwrap().name, "Deployer");
        assert!(held_by(&dir, 9).is_none());
        assert_eq!(empty_with_id(&dir, 9).unwrap().name, "Autopilot");
        assert!(empty_with_id(&dir, 7).is_none());
        assert_eq!(by_name(&dir, "dePLOYer").unwrap().id, 7);
        assert!(by_name(&dir, "").is_none());
        write(&dir, &[]);
        assert!(!dir.join(ROLES_FILE).exists() && read(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
