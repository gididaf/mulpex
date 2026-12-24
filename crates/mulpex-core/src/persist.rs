//! Per-project persistence of the Claude Code sessions Mulpex had open, so that
//! reopening Mulpex in the same project restores the sessions you were working
//! on.
//!
//! Each instance is assigned a Claude Code **session id** (a UUID) at spawn via
//! `--session-id`; we record the ids of the instances that were actually worked
//! on into a small per-project file. On the next launch we relaunch each saved
//! id with `--resume <id>`. Instances that were never used (no session of
//! substance) are simply never recorded, so they don't come back.
//!
//! The store is Mulpex's own — `~/.mulpex/sessions/<key>.txt` — and does not
//! touch Claude Code's own session storage.

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::agent::Agent;

/// Generate a random RFC-4122 v4 UUID string, dependency-free, from
/// `/dev/urandom`. Used as the `--session-id` for a new Claude instance so we
/// can later `--resume` exactly that session. If the random read fails (very
/// unlikely on macOS) the bytes stay zero, still yielding a well-formed UUID.
pub fn new_uuid() -> String {
    let mut bytes = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut bytes);
    }
    // RFC 4122: set the version (4) and variant (10xx) bits.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    let hex: String = bytes.iter().map(|b| format!("{:02x}", b)).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32],
    )
}

/// One persisted instance: the Claude session id to `--resume`, plus the bits of
/// sidebar state that must survive a restart (custom name, muted flag).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedSession {
    pub session_id: String,
    pub name: Option<String>,
    pub muted: bool,
    /// The instance NUMBER this session had — the `claude#15` the user reads,
    /// types into `hub_send` and remembers a conversation by.
    ///
    /// Persisted because it is an identity, not an index. Without it a restore
    /// hands out `sessions.len() + 1`, so #2/#3/#15 silently come back as
    /// #1/#2/#3: every number now names a different conversation than it did
    /// before the restart, and nothing on screen says so. `None` is a store
    /// written before this column existed — those still number sequentially.
    pub id: Option<usize>,
    /// The instance number of the claude that `hub_spawn`ed this one, so the
    /// sidebar tree survives a restart. Dropped on restore if it names no
    /// restored row.
    pub parent: Option<usize>,
    /// Its family is folded away in the sidebar (only meaningful on a row that
    /// has `hub_spawn` children).
    pub collapsed: bool,
    /// Auto-compact this row and its sidebar subtree at this context % (set by the
    /// user from the row's context menu; `lib/compact.ts` enforces it).
    pub auto_compact: Option<u8>,
    /// Who gave the row its `name`, so `hub_instances` can still say so after a
    /// restart. `None` is a store written before this column existed (or a row
    /// with no name); a name read back without it is reported as the user's,
    /// which is how a restored name has always been treated.
    pub name_by: Option<NameSource>,
    /// The "To Do" list is ON for this row's sidebar subtree (set by the user
    /// from the row's context menu). Off by default.
    pub todos: bool,
    /// Which agent the row runs. The 10th column, written only for a codex
    /// (`codex`), so every claude line stays byte-identical to the older format
    /// and a line without it loads as a claude.
    pub agent: Agent,
}

/// Who set an instance's sidebar name — reported by `hub_instances` as
/// `name_set_by`, so a peer can tell a role the user assigned ("Deployer") from
/// a label the instance picked for itself or one Mulpex cut from a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameSource {
    /// ⌘R, or a ⌘L Load of a save (whose title is kept like a ⌘R name).
    User,
    /// The instance's own `hub_set_name`.
    Instance,
    /// The label a `hub_spawn` child gets from its task.
    Spawn,
    /// A label Mulpex made up: the provisional one for an instance that never
    /// named itself, or a guide's title on ⌘L Load.
    Auto,
}

impl NameSource {
    pub fn as_str(self) -> &'static str {
        match self {
            NameSource::User => "user",
            NameSource::Instance => "instance",
            NameSource::Spawn => "spawn",
            NameSource::Auto => "auto",
        }
    }

    pub fn parse(s: &str) -> Option<NameSource> {
        match s {
            "user" => Some(NameSource::User),
            "instance" => Some(NameSource::Instance),
            "spawn" => Some(NameSource::Spawn),
            "auto" => Some(NameSource::Auto),
            _ => None,
        }
    }
}

/// The tab-separated flag marking a collapsed family in the store file.
const COLLAPSED_FLAG: &str = "collapsed";
/// The "To Do" column's value when the list is on for the row's family.
const TODOS_FLAG: &str = "todos";
/// The same column as written before the list was renamed from "For me";
/// still read, so an upgrade keeps every row's on/off setting.
const OLD_TODOS_FLAG: &str = "asks";

/// The tab-separated flag marking a muted instance in the store file.
const MUTED_FLAG: &str = "muted";

/// A per-project file recording the session ids to restore.
pub struct SessionStore {
    path: PathBuf,
    project_dir: PathBuf,
}

impl SessionStore {
    /// The file this store reads and writes.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Locate the store file for `project_dir` under Mulpex's default home.
    pub fn new(project_dir: &Path) -> Self {
        Self::in_home(&crate::mulpex_home(), project_dir)
    }

    /// The same, under an **explicitly given** home.
    ///
    /// The CLI needs this rather than `new`. `mulpex_home()` resolves through the
    /// process-wide `MULPEX_HOME`, which `mpx` deliberately does not set — so a
    /// store opened with `new` from `mpx` would land in the desktop app's
    /// `~/.mulpex/sessions/`, and the two frontends would hand the same `--resume`
    /// uuid to two claudes at once. That is silent conversation corruption, and it
    /// is the exact case `mulpex-cli/src/statedir.rs` exists to prevent; passing
    /// the home makes it impossible instead of merely documented.
    ///
    /// The filename is a readable tail of the path plus a stable FNV-1a hash of
    /// the full path, so it is unique per project, bounded in length, and stable
    /// across Mulpex rebuilds.
    pub fn in_home(home: &Path, project_dir: &Path) -> Self {
        let dir = home.join("sessions");

        let raw = project_dir.to_string_lossy();
        let sanitized: String = raw
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        // Keep the distinctive tail of the path for human legibility.
        let tail: String = {
            let chars: Vec<char> = sanitized.chars().collect();
            let start = chars.len().saturating_sub(80);
            chars[start..].iter().collect()
        };
        let key = format!("{tail}-{:016x}", fnv1a(raw.as_bytes()));

        Self {
            path: dir.join(format!("{key}.txt")),
            project_dir: project_dir.to_path_buf(),
        }
    }

    /// Load saved sessions for this project, in order. Returns empty on any
    /// error, if there is no store yet, or if the recorded project path doesn't
    /// match (guards against a hash collision clobbering another project).
    ///
    /// Each line is `<uuid>[\t<name>[\tmuted[\t<id>[\t<parent>[\tcollapsed[\t<auto_compact>[\t<name_by>[\ttodos[\t<agent>]]]]]]]]]`, so every older format
    /// still loads: a bare uuid (before names existed) yields no name and
    /// unmuted, a `<uuid>\t<name>` line (before mute existed) yields unmuted, and
    /// a three-column line (before ids were persisted) yields `id: None` and is
    /// numbered sequentially on restore, exactly as it used to be. The columns
    /// are positional, so an instance that has only some of them writes the
    /// earlier ones empty — a muted unnamed instance is `<uuid>\t\tmuted`, and
    /// an unnamed unmuted instance with an id is `<uuid>\t\t\t15`.
    pub fn load(&self) -> Vec<SavedSession> {
        let Ok(content) = std::fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        let mut lines = content.lines();
        // First line is `# <project dir>`, for verification.
        let Some(first) = lines.next() else {
            return Vec::new();
        };
        let stored = first.strip_prefix("# ").unwrap_or(first);
        if Path::new(stored) != self.project_dir {
            return Vec::new();
        }
        lines
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| {
                let mut parts = l.splitn(10, '\t');
                let session_id = parts.next().unwrap_or("").to_string();
                let name = parts
                    .next()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(String::from);
                let muted = parts.next().map(str::trim) == Some(MUTED_FLAG);
                let id = parts.next().map(str::trim).and_then(|v| v.parse().ok());
                let parent = parts.next().map(str::trim).and_then(|v| v.parse().ok());
                let collapsed = parts.next().map(str::trim) == Some(COLLAPSED_FLAG);
                let auto_compact = parts.next().map(str::trim).and_then(|v| v.parse().ok());
                let name_by = parts.next().map(str::trim).and_then(NameSource::parse);
                let todos = matches!(parts.next().map(str::trim), Some(TODOS_FLAG | OLD_TODOS_FLAG));
                let agent = parts.next().and_then(Agent::parse).unwrap_or_default();
                SavedSession {
                    session_id,
                    name,
                    muted,
                    id,
                    parent,
                    collapsed,
                    auto_compact,
                    name_by,
                    todos,
                    agent,
                }
            })
            .filter(|s| !s.session_id.is_empty())
            .collect()
    }

    /// Persist `sessions` (in order) for this project as
    /// `<uuid>[\t<name>[\tmuted[\t<id>[\t<parent>[\tcollapsed[\t<auto_compact>[\t<name_by>[\ttodos[\t<agent>]]]]]]]]]`. Trailing empty columns are dropped, so
    /// a store with nothing new in it is written byte-identically to the older
    /// format. Best-effort: any I/O failure is silently ignored.
    pub fn save(&self, sessions: &[SavedSession]) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut out = format!("# {}\n", self.project_dir.display());
        for s in sessions {
            out.push_str(&s.session_id);
            // The name shares the line after a tab; strip tabs/newlines so it
            // can't corrupt the one-record-per-line format. The muted flag sits
            // in a third field, so a muted-but-unnamed instance still needs the
            // (empty) name field written to keep the columns aligned.
            let name = s
                .name
                .as_deref()
                .map(|n| n.replace(['\t', '\n', '\r'], " "))
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty());
            // Only meaningful beside a name; a source with nothing to describe
            // would just be a non-empty trailing column for nothing.
            let name_by = match (&name, s.name_by) {
                (Some(_), Some(by)) => by.as_str().to_string(),
                _ => String::new(),
            };
            let mut cols = [
                name.unwrap_or_default(),
                if s.muted { MUTED_FLAG.into() } else { String::new() },
                s.id.map(|i| i.to_string()).unwrap_or_default(),
                s.parent.map(|i| i.to_string()).unwrap_or_default(),
                if s.collapsed { COLLAPSED_FLAG.into() } else { String::new() },
                s.auto_compact.map(|p| p.to_string()).unwrap_or_default(),
                name_by,
                if s.todos { TODOS_FLAG.into() } else { String::new() },
                match s.agent {
                    Agent::Claude => String::new(),
                    a => a.word().to_string(),
                },
            ];
            // Positional columns, so only trailing empties can be dropped — an
            // id with no name still needs its empty name and muted fields
            // written or it would be read back as the name.
            let keep = cols.iter().rposition(|c| !c.is_empty()).map_or(0, |i| i + 1);
            for col in cols.iter_mut().take(keep) {
                out.push('\t');
                out.push_str(col);
            }
            out.push('\n');
        }
        let _ = std::fs::write(&self.path, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(id: &str, name: Option<&str>, muted: bool) -> SavedSession {
        SavedSession {
            session_id: id.to_string(),
            name: name.map(String::from),
            muted,
            id: None,
            parent: None,
            collapsed: false,
            auto_compact: None,
            name_by: None,
            todos: false,
            agent: Agent::Claude,
        }
    }

    fn numbered(uuid: &str, name: Option<&str>, muted: bool, id: usize) -> SavedSession {
        SavedSession {
            id: Some(id),
            ..saved(uuid, name, muted)
        }
    }

    /// Who named a row survives a restart, and a store without the column
    /// still loads (its names report as the user's, upstream in the app).
    #[test]
    fn the_name_source_round_trips_and_old_lines_still_load() {
        let dir = std::env::temp_dir().join(format!("mulpex-nameby-{}", new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = SessionStore::in_home(&dir, &dir.join("proj"));
        let rows = vec![
            SavedSession { name_by: Some(NameSource::Instance), ..numbered("u1", Some("auth"), false, 1) },
            SavedSession { name_by: Some(NameSource::Spawn), ..numbered("u2", Some("kid"), false, 2) },
            // A source with no name is dropped rather than written alone.
            SavedSession { name_by: Some(NameSource::User), ..numbered("u3", None, false, 3) },
            numbered("u4", Some("old"), false, 4),
        ];
        store.save(&rows);
        let back = store.load();
        assert_eq!(back[0].name_by, Some(NameSource::Instance));
        assert_eq!(back[1].name_by, Some(NameSource::Spawn));
        assert_eq!(back[2].name_by, None);
        assert_eq!(back[3].name_by, None);
        let text = std::fs::read_to_string(store.path()).unwrap();
        assert!(text.lines().any(|l| l == "u3\t\t\t3"), "{text}");
        assert!(text.lines().any(|l| l == "u4\told\t\t4"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The instance number survives a save/load, including the awkward shapes:
    /// an unnamed unmuted instance still needs its two empty columns written or
    /// the number would be read back as the name.
    #[test]
    fn the_instance_number_round_trips_through_every_column_shape() {
        let dir = std::env::temp_dir().join(format!("mulpex-idcols-{}", new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        let project = dir.join("proj");
        let store = SessionStore::new(&project);

        let rows = vec![
            numbered("u1", Some("named"), false, 2),
            numbered("u2", None, false, 15),
            numbered("u3", None, true, 7),
            numbered("u4", Some("both"), true, 9),
            saved("u5", Some("no id at all"), false),
            SavedSession { parent: Some(2), ..numbered("u6", None, false, 16) },
            SavedSession { parent: Some(16), ..numbered("u7", Some("kid"), true, 17) },
            SavedSession { collapsed: true, ..numbered("u8", None, false, 18) },
            SavedSession { auto_compact: Some(70), ..numbered("u9", None, false, 19) },
            SavedSession { todos: true, ..numbered("u10", None, false, 20) },
        ];
        store.save(&rows);
        assert_eq!(store.load(), rows, "a column shape did not survive the round trip");

        // The unnamed-with-id line must not read its number back as a name.
        let text = std::fs::read_to_string(store.path()).unwrap();
        assert!(text.contains("u2\t\t\t15\n"), "columns misaligned:\n{text}");
        assert!(text.contains("u6\t\t\t16\t2\n"), "columns misaligned:\n{text}");
        assert!(text.contains("u8\t\t\t18\t\tcollapsed\n"), "columns misaligned:\n{text}");
        assert!(text.contains("u9\t\t\t19\t\t\t70\n"), "columns misaligned:\n{text}");
        assert!(text.contains("u10\t\t\t20\t\t\t\t\ttodos\n"), "columns misaligned:\n{text}");

        // A line written before the rename from "For me" still reads as on.
        std::fs::write(store.path(), text.replace("\ttodos\n", "\tasks\n")).unwrap();
        assert_eq!(store.load(), rows, "the old flag was not read");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A store with nothing new in it must be written byte-identically to the
    /// older format, so upgrading Mulpex doesn't rewrite every project's file
    /// into something an older build would misread.
    #[test]
    fn a_store_with_no_ids_is_written_in_the_old_format() {
        let dir = std::env::temp_dir().join(format!("mulpex-oldfmt-{}", new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        let project = dir.join("proj");
        let store = SessionStore::new(&project);

        store.save(&[
            saved("u1", None, false),
            saved("u2", Some("named"), false),
            saved("u3", None, true),
        ]);
        let text = std::fs::read_to_string(store.path()).unwrap();
        let lines: Vec<&str> = text.lines().skip(1).collect();
        assert_eq!(lines, vec!["u1", "u2\tnamed", "u3\t\tmuted"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A codex row writes `codex` in the 10th column; a claude row writes
    /// nothing there, so its line is unchanged; a 9-column line loads as claude.
    #[test]
    fn the_agent_column_is_written_only_for_codex() {
        let dir = std::env::temp_dir().join(format!("mulpex-agentcol-{}", new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = SessionStore::in_home(&dir, &dir.join("proj"));
        let rows = vec![
            SavedSession { agent: Agent::Codex, ..numbered("c1", None, false, 4) },
            SavedSession { todos: true, ..numbered("u1", Some("x"), false, 5) },
            SavedSession { agent: Agent::Codex, todos: true, ..numbered("c2", Some("y"), true, 6) },
            SavedSession { agent: Agent::Local, ..numbered("l1", None, false, 7) },
        ];
        store.save(&rows);
        let text = std::fs::read_to_string(store.path()).unwrap();
        assert!(text.contains("c1\t\t\t4\t\t\t\t\t\tcodex\n"), "{text}");
        assert!(text.contains("u1\tx\t\t5\t\t\t\t\ttodos\n"), "{text}");
        assert!(text.contains("c2\ty\tmuted\t6\t\t\t\t\ttodos\tcodex\n"), "{text}");
        assert!(text.contains("l1\t\t\t7\t\t\t\t\t\tlocal\n"), "{text}");
        assert_eq!(store.load(), rows);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_load_round_trips_ids_names_and_mute() {
        let dir = std::env::temp_dir().join(format!("mulpex-persisttest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = SessionStore::in_home(&dir, &dir);

        // A tab/newline in a name is sanitized to spaces so the line format holds.
        // `uuid-d` is the awkward case: muted with no name, so the name column is
        // written empty to keep the muted flag in the third field.
        store.save(&[
            saved("uuid-a", Some("editor"), false),
            saved("uuid-b", None, false),
            saved("uuid-c", Some("weird\tname\nhere"), true),
            saved("uuid-d", None, true),
        ]);
        let loaded = store.load();
        assert_eq!(loaded.len(), 4);
        assert_eq!(loaded[0], saved("uuid-a", Some("editor"), false));
        assert_eq!(loaded[1], saved("uuid-b", None, false));
        assert_eq!(loaded[2], saved("uuid-c", Some("weird name here"), true));
        assert_eq!(loaded[3], saved("uuid-d", None, true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_reads_legacy_bare_uuid_lines() {
        // Files written before names existed are just `# dir` + bare uuids.
        let dir = std::env::temp_dir().join(format!("mulpex-legacytest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = SessionStore::in_home(&dir, &dir);
        if let Some(parent) = store.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&store.path, format!("# {}\nuuid-1\nuuid-2\n", dir.display())).unwrap();

        let loaded = store.load();
        assert_eq!(loaded, vec![saved("uuid-1", None, false), saved("uuid-2", None, false)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_reads_pre_mute_name_lines() {
        // Files written before mute existed are `<uuid>\t<name>` — two fields,
        // which must still load as unmuted rather than being rejected.
        let dir = std::env::temp_dir().join(format!("mulpex-premutetest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = SessionStore::in_home(&dir, &dir);
        if let Some(parent) = store.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(
            &store.path,
            format!("# {}\nuuid-1\teditor\nuuid-2\n", dir.display()),
        )
        .unwrap();

        let loaded = store.load();
        assert_eq!(
            loaded,
            vec![saved("uuid-1", Some("editor"), false), saved("uuid-2", None, false)]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// FNV-1a 64-bit hash — small, stable, and dependency-free, used to make the
/// store filename unique per project path without relying on `DefaultHasher`
/// (whose output isn't guaranteed stable across builds). Also reused by the
/// lock coordinator (`hook.rs`) to key a file path to a lock/history entry.
pub fn fnv1a(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}
