//! The project's Docs & Sheets: which pages of `docs.dreamvps.com` and
//! `sheets.dreamvps.com` belong to it. → `docs/docs-sheets.md`
//!
//! The pages live on the service; this keeps only their links, one JSON file per
//! project at `<mulpex home>/docs/<key>.json`. A page's URL is its only
//! credential and cannot be recovered, so the file is 0600 and nothing here ever
//! forgets the link of a page that exists: "remove" hides it, "delete for good"
//! drops it once the service has deleted the page, and a file that cannot be
//! read is set aside rather than overwritten.
//!
//! The store is behind an `Arc` because a web request runs on its own thread and
//! must land its result without the workspace lock.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mulpex_core::doclink::{Kind, Link};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::board::{now, one_line};

const MAX_NAME: usize = 120;
/// How much of a name rides every turn, and how many names.
const FLAG_NAME: usize = 60;
const FLAG_PAGES: usize = 10;
/// The service is asked for names, and a page's `used` moves, at most this often.
const FRESH_SECS: u64 = 60;
const REFRESH_PAGES: usize = 30;

/// What to do when a frame of the window wants to go to a URL.
#[derive(Debug, PartialEq)]
pub enum Nav {
    Allow,
    /// The page's own "← utils": the panel's list is home here.
    Back,
    Browser,
}

/// The panel's frame has no history buttons and the page stays open behind Back,
/// so a frame that left its page would be stuck there. Only the app itself
/// (`dev`: the Vite server) and a page's bare link load in the window.
pub fn navigation(url: &tauri::Url, dev: Option<&tauri::Url>) -> Nav {
    let own = url.host_str() == Some("tauri.localhost") || dev.is_some_and(|d| d.origin() == url.origin());
    if !matches!(url.scheme(), "http" | "https") || own {
        return Nav::Allow;
    }
    if url.host_str() == Some("utils.dreamvps.com") {
        return Nav::Back;
    }
    let mut bare = url.clone();
    bare.set_query(None);
    bare.set_fragment(None);
    match Link::parse(bare.as_str()) {
        Some(l) if l.url() == bare.as_str().trim_end_matches('/') => Nav::Allow,
        _ => Nav::Browser,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Page {
    /// `doc` or `sheet`.
    pub kind: String,
    /// The canonical link, and the page's identity here.
    pub url: String,
    /// Empty until the service has told it (added while offline).
    #[serde(default)]
    pub name: String,
    /// `you`, or the instance's address when it was added (`claude#3`).
    #[serde(default)]
    pub by: String,
    pub added: u64,
    pub used: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

#[derive(Serialize, Deserialize, Default)]
struct DocFile {
    dir: PathBuf,
    pages: Vec<Page>,
}

pub struct DocStore {
    path: PathBuf,
    /// `docs_on` in the scratch dir: the names the hook carries.
    flag: PathBuf,
    project_dir: PathBuf,
    pages: Mutex<Vec<Page>>,
    /// When names were last asked for.
    refreshed: AtomicU64,
    dirty: AtomicBool,
    rev: AtomicU64,
    service: Service,
}

/// Who wants the page on the list.
#[derive(Clone, Copy, PartialEq)]
pub enum Via {
    /// The user, in the panel: also brings back a page they had removed.
    User,
    /// An instance calling `hub_docs add`.
    Tool,
    /// The hook saw the link go by.
    Caught,
}

const REMOVED: &str = "the user took this page off the project's list; ask them to restore it (Docs tab ▸ Removed)";

impl DocStore {
    /// `<home>/sessions/<key>.txt` → `<home>/docs/<key>.json`.
    pub fn beside(session_store_path: &Path, project_dir: &Path, state_dir: &Path) -> Arc<Self> {
        Self::with_service(session_store_path, project_dir, state_dir, Service::real())
    }

    fn with_service(session_store_path: &Path, project_dir: &Path, state_dir: &Path, service: Service) -> Arc<Self> {
        let home = session_store_path.parent().and_then(Path::parent).unwrap_or_else(|| Path::new("."));
        let stem = session_store_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let path = home.join("docs").join(format!("{stem}.json"));
        let pages = match std::fs::read_to_string(&path).map(|t| serde_json::from_str::<DocFile>(&t)) {
            Ok(Ok(f)) if f.dir == project_dir => f.pages,
            Err(_) => Vec::new(),
            // Unreadable, or another project's: keep it beside, never lose links.
            Ok(_) => {
                let _ = std::fs::rename(&path, path.with_extension(format!("{}.bak", now())));
                Vec::new()
            }
        };
        let store = Self {
            path,
            flag: state_dir.join(mulpex_core::doclink::DOCS_ON_FILE),
            project_dir: project_dir.to_path_buf(),
            pages: Mutex::new(pages),
            refreshed: AtomicU64::new(0),
            dirty: AtomicBool::new(false),
            rev: AtomicU64::new(0),
            service,
        };
        store.sync_flag();
        Arc::new(store)
    }

    pub fn rev(&self) -> u64 {
        self.rev.load(Ordering::Relaxed)
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::Relaxed)
    }

    /// Run `f` on the pages; saved and announced only when something changed.
    fn mutate<R>(&self, f: impl FnOnce(&mut Vec<Page>) -> R) -> R {
        let mut pages = self.pages.lock().unwrap();
        let mut next = pages.clone();
        let r = f(&mut next);
        if next != *pages {
            // Latest use first; stable, so equal times keep their order.
            next.sort_by(|a, b| b.used.cmp(&a.used));
            *pages = next;
            self.save(&pages);
            drop(pages);
            self.sync_flag();
            self.dirty.store(true, Ordering::Relaxed);
            self.rev.fetch_add(1, Ordering::Relaxed);
        }
        r
    }

    fn save(&self, pages: &[Page]) {
        let Some(dir) = self.path.parent() else { return };
        let _ = std::fs::create_dir_all(dir);
        let file = DocFile { dir: self.project_dir.clone(), pages: pages.to_vec() };
        let Ok(text) = serde_json::to_string(&file) else { return };
        let tmp = self.path.with_extension("json.tmp");
        if let Err(e) = write_private(&tmp, &text).and_then(|_| std::fs::rename(&tmp, &self.path)) {
            eprintln!("mulpex: can't save the Docs list: {e}");
        }
    }

    /// Write `docs_on`, or take it away when there is nothing to name.
    pub fn sync_flag(&self) {
        let text = {
            let pages = self.pages.lock().unwrap();
            let named: Vec<&Page> = pages.iter().filter(|p| !p.removed && !p.name.is_empty()).collect();
            let mut lines: Vec<String> =
                named.iter().take(FLAG_PAGES).map(|p| format!("{} {}", p.kind, one_line(&p.name, FLAG_NAME))).collect();
            if named.len() > FLAG_PAGES {
                lines.push(format!("more {}", named.len() - FLAG_PAGES));
            }
            lines.join("\n")
        };
        if text.is_empty() {
            let _ = std::fs::remove_file(&self.flag);
        } else if std::fs::read_to_string(&self.flag).ok().as_deref() != Some(&text) {
            let tmp = self.flag.with_extension("tmp");
            if std::fs::write(&tmp, &text).is_ok() {
                let _ = std::fs::rename(&tmp, &self.flag);
            }
        }
    }

    fn find(&self, link: &Link) -> Option<Page> {
        let url = link.url();
        self.pages.lock().unwrap().iter().find(|p| p.url == url).cloned()
    }

    /// What the panel and the phone draw: every page, latest use first; removed
    /// ones carry `removed`.
    pub fn view(&self) -> Value {
        json!({ "pages": *self.pages.lock().unwrap() })
    }

    /// What `hub_docs list` answers: no removed pages.
    fn agent_view(&self) -> Value {
        let pages = self.pages.lock().unwrap();
        let list: Vec<Value> = pages
            .iter()
            .filter(|p| !p.removed)
            .map(|p| json!({ "kind": p.kind, "name": p.name, "url": p.url, "by": p.by }))
            .collect();
        json!({ "ok": true, "pages": list })
    }

    /// Hide a page, or bring it back. The page itself stays online.
    pub fn set_removed(&self, url: &str, removed: bool) {
        self.mutate(|pages| {
            if let Some(p) = pages.iter_mut().find(|p| p.url == url) {
                p.removed = removed;
            }
        })
    }

    /// Delete a removed page from the service, for everyone, and forget its link.
    /// The link is forgotten only once the service says the page is gone. Blocks
    /// on the network.
    pub fn delete(&self, url: &str) -> Result<(), String> {
        let link = Link::parse(url).ok_or("that is not a Docs or Sheets link")?;
        if !self.find(&link).is_some_and(|p| p.removed) {
            return Err("only a page in the Removed list can be deleted".into());
        }
        match self.service.delete(&link) {
            Ok(()) | Err(Failed::Gone) => {
                let url = link.url();
                self.mutate(|pages| pages.retain(|p| p.url != url));
                Ok(())
            }
            Err(Failed::Net(e)) => Err(format!("Not deleted: {e}")),
        }
    }

    /// Put a page the service confirmed (`name`) or could not be asked about
    /// (empty) on the list; an existing entry is refreshed instead.
    fn put(&self, link: &Link, name: &str, by: &str, via: Via) -> Page {
        let url = link.url();
        let now = now();
        let name = one_line(name, MAX_NAME);
        self.mutate(|pages| {
            if let Some(p) = pages.iter_mut().find(|p| p.url == url) {
                if !name.is_empty() {
                    p.name = name;
                }
                if via == Via::User {
                    p.removed = false;
                }
                p.used = now;
                return p.clone();
            }
            let page = Page { kind: link.kind.word().into(), url, name, by: by.into(), added: now, used: now, removed: false };
            pages.insert(0, page.clone());
            page
        })
    }

    /// Make a page on the service and list it. Blocks on the network.
    pub fn create(&self, kind: Kind, name: &str, text: Option<&str>, by: &str) -> Result<Page, String> {
        let name = one_line(name, MAX_NAME);
        if name.is_empty() {
            return Err("the page needs a name".into());
        }
        if kind == Kind::Sheet && text.is_some_and(|t| !t.trim().is_empty()) {
            return Err("`text` is for a doc; create the sheet without it, then curl its link for how to add rows".into());
        }
        let (link, name) = self.service.create(kind, &name, text)?;
        Ok(self.put(&link, &name, by, Via::User))
    }

    /// List an existing page, once the service confirms it is there. Blocks on
    /// the network, except when the page is already listed.
    pub fn add(&self, url: &str, by: &str, via: Via) -> Result<Page, String> {
        let link = Link::parse(url)
            .ok_or("that is not a Docs or Sheets link (https://docs.dreamvps.com/d/… or https://sheets.dreamvps.com/s/…)")?;
        let known = self.find(&link);
        if via != Via::User && known.as_ref().is_some_and(|p| p.removed) {
            return Err(REMOVED.into());
        }
        match self.service.name(&link) {
            Ok(name) => Ok(self.put(&link, &name, by, via)),
            Err(Failed::Gone) => Err(format!("there is no {} at that link", link.kind.word())),
            // Nothing says the link is wrong, and losing it is worse than an
            // entry without a name yet: `refresh` names it, or drops it.
            Err(Failed::Net(_)) if via != Via::Tool => Ok(self.put(&link, "", by, via)),
            Err(Failed::Net(e)) => Err(e),
        }
    }

    /// The hook saw `link` used. A page already listed moves up without a
    /// request most of the time; a new one is checked first, on a thread.
    pub fn caught(self: &Arc<Self>, link: Link, by: String) {
        if self.find(&link).is_some_and(|p| p.removed || now().saturating_sub(p.used) < FRESH_SECS) {
            return;
        }
        let store = self.clone();
        std::thread::spawn(move || {
            let _ = store.add(&link.url(), &by, Via::Caught);
        });
    }

    /// Ask the service for the listed pages' names. Blocks on the network; at
    /// most once per `FRESH_SECS`, and gives up at the first page it can't reach.
    pub fn refresh(&self) {
        let last = self.refreshed.load(Ordering::Relaxed);
        if now().saturating_sub(last) < FRESH_SECS
            || self.refreshed.compare_exchange(last, now(), Ordering::Relaxed, Ordering::Relaxed).is_err()
        {
            return;
        }
        let pages: Vec<Page> = self.pages.lock().unwrap().iter().filter(|p| !p.removed).take(REFRESH_PAGES).cloned().collect();
        for page in pages {
            let Some(link) = Link::parse(&page.url) else { continue };
            let answer = self.service.name(&link);
            if matches!(answer, Err(Failed::Net(_))) {
                return;
            }
            self.mutate(|all| match answer {
                Ok(name) => {
                    let name = one_line(&name, MAX_NAME);
                    if let Some(p) = all.iter_mut().find(|p| p.url == page.url && !name.is_empty()) {
                        p.name = name;
                    }
                }
                // Never confirmed and not there: a made-up link.
                _ => all.retain(|p| p.url != page.url || !p.name.is_empty()),
            });
        }
    }

    /// One `hub_docs` call. `list` answers here; the others need the network, so
    /// a thread writes the reply to `done` when it has one.
    pub fn request(self: &Arc<Self>, v: Value, by: String, done: PathBuf) {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let action = s("action");
        if action == "list" {
            return reply(&done, self.agent_view());
        }
        let store = self.clone();
        let (kind, name, url) = (s("kind"), s("name"), s("url"));
        let text = v.get("text").and_then(Value::as_str).map(str::to_string);
        std::thread::spawn(move || {
            let r = match action.as_str() {
                "create" => match Kind::from_word(&kind) {
                    Some(k) => store.create(k, &name, text.as_deref(), &by),
                    None => Err("`kind` must be doc or sheet".into()),
                },
                "add" => store.add(&url, &by, Via::Tool),
                _ => Err("`action` must be list, create or add".into()),
            };
            reply(
                &done,
                match r {
                    Ok(p) => json!({
                        "ok": true, "kind": p.kind, "name": p.name, "url": p.url,
                        "next": "It is in the user's Docs tab. curl the url for the guide to reading and editing it.",
                    }),
                    Err(e) => json!({ "ok": false, "error": e }),
                },
            );
        });
    }
}

/// Renamed into place: the helper polls for this file.
fn reply(done: &Path, v: Value) {
    let tmp = done.with_extension("tmp");
    if std::fs::write(&tmp, v.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, done);
    }
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let _ = std::fs::remove_file(path);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    f.write_all(text.as_bytes())
}

// ---------- the service ----------

#[derive(Debug)]
enum Failed {
    /// It answered that there is no such page.
    Gone,
    Net(String),
}

struct Service {
    docs: String,
    sheets: String,
    timeout: Duration,
}

impl Service {
    fn real() -> Self {
        let base = |host: &str| {
            // Tests of a whole debug app aim it at a stand-in.
            cfg!(debug_assertions)
                .then(|| std::env::var("MULPEX_DOCS_TEST_BASE").ok())
                .flatten()
                .map(|b| format!("{b}/{host}"))
                .unwrap_or_else(|| format!("https://{host}.dreamvps.com"))
        };
        Self { docs: base("docs"), sheets: base("sheets"), timeout: Duration::from_secs(20) }
    }

    fn base(&self, kind: Kind) -> &str {
        match kind {
            Kind::Doc => &self.docs,
            Kind::Sheet => &self.sheets,
        }
    }

    fn agent(&self) -> ureq::Agent {
        ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(self.timeout)).build().into()
    }

    fn read(resp: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<(u16, Value), String> {
        let resp = resp.map_err(|e| format!("could not reach the Docs service: {e}"))?;
        let status = resp.status().as_u16();
        let text = resp.into_body().read_to_string().map_err(|e| format!("could not reach the Docs service: {e}"))?;
        Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
    }

    fn refusal(status: u16, v: &Value) -> String {
        match v.get("error").and_then(Value::as_str) {
            Some(e) => format!("the Docs service said: {} ({status})", one_line(e, 300)),
            None => format!("the Docs service answered {status}"),
        }
    }

    fn create(&self, kind: Kind, name: &str, text: Option<&str>) -> Result<(Link, String), String> {
        let mut body = json!({ "name": name });
        if let Some(t) = text.filter(|t| !t.is_empty()) {
            body["text"] = json!(t);
        }
        let (status, v) = Self::read(
            self.agent()
                .post(&format!("{}/new", self.base(kind)))
                .header("content-type", "application/json")
                .send(body.to_string()),
        )?;
        let link = v.get("secret").and_then(Value::as_str).and_then(|s| Link::new(kind, s));
        match link {
            Some(link) if (200..300).contains(&status) => {
                Ok((link, v.get("name").and_then(Value::as_str).unwrap_or(name).to_string()))
            }
            _ => Err(Self::refusal(status, &v)),
        }
    }

    /// Delete the page itself. Only a JSON `"deleted": true` counts: a service
    /// that doesn't know the request can answer 200 with a page of text.
    fn delete(&self, link: &Link) -> Result<(), Failed> {
        let word = match link.kind {
            Kind::Doc => "d",
            Kind::Sheet => "s",
        };
        let (status, v) = Self::read(
            self.agent()
                .delete(&format!("{}/{word}/{}", self.base(link.kind), link.secret))
                .force_send_body()
                .header("content-type", "application/json")
                .send(json!({ "forever": true }).to_string()),
        )
        .map_err(Failed::Net)?;
        match status {
            200 if v["ok"] == true && v["deleted"] == true => Ok(()),
            404 | 410 => Err(Failed::Gone),
            _ => Err(Failed::Net(Self::refusal(status, &v))),
        }
    }

    /// The page's name as it stands.
    fn name(&self, link: &Link) -> Result<String, Failed> {
        let (path, field) = match link.kind {
            Kind::Doc => (format!("/d/{}/doc", link.secret), "name"),
            Kind::Sheet => (format!("/s/{}/rows", link.secret), "sheet"),
        };
        let (status, v) = Self::read(self.agent().get(&format!("{}{path}", self.base(link.kind))).call()).map_err(Failed::Net)?;
        match (status, v.get(field).and_then(Value::as_str)) {
            (200, Some(n)) if !n.trim().is_empty() => Ok(n.to_string()),
            (200, Some(_)) => Ok("Untitled".into()),
            (404 | 410, _) => Err(Failed::Gone),
            _ => Err(Failed::Net(Self::refusal(status, &v))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;

    const A: &str = "aaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbb";
    const C: &str = "cccccccccccccccccccc";

    /// A stand-in service: A is a doc "Plan" that can be deleted, C one that
    /// can't (it answers 200, like a service without delete), everything else is
    /// not there; `/new` makes B. Returns its base and the bodies it was sent.
    fn fake() -> (String, Arc<Mutex<Vec<String>>>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = s.read(&mut chunk).unwrap_or(0);
                    buf.extend_from_slice(&chunk[..n]);
                    let t = String::from_utf8_lossy(&buf).to_string();
                    let len: usize = t
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap()))
                        .unwrap_or(0);
                    if n == 0 || t.split_once("\r\n\r\n").is_some_and(|(_, b)| b.len() >= len) {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                let line = req.lines().next().unwrap_or("").to_string();
                let (code, body) = if line.starts_with("POST /new") {
                    ("201 Created", json!({ "ok": true, "secret": B, "name": "Made" }))
                } else if line.starts_with(&format!("DELETE /d/{A} ")) && req.ends_with("{\"forever\":true}") {
                    ("200 OK", json!({ "ok": true, "deleted": true }))
                } else if line.starts_with(&format!("DELETE /d/{C} ")) {
                    ("200 OK", json!("the guide"))
                } else if line.contains(&format!("/d/{A}/doc")) || line.contains(&format!("/d/{C}/doc")) {
                    ("200 OK", json!({ "name": "Plan\n v2" }))
                } else {
                    ("404 Not Found", json!({ "ok": false, "error": "no such doc" }))
                };
                log.lock().unwrap().push(req);
                let body = body.to_string();
                let _ = write!(s, "HTTP/1.1 {code}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            }
        });
        (base, seen)
    }

    struct Home(PathBuf);
    impl Home {
        fn new() -> Self {
            let d = std::env::temp_dir().join(format!("mulpex-docs-test-{}", mulpex_core::persist::new_uuid()));
            std::fs::create_dir_all(d.join("state")).unwrap();
            Home(d)
        }
        fn store(&self, project: &str, base: &str) -> Arc<DocStore> {
            DocStore::with_service(
                &self.0.join("sessions/p-1.txt"),
                Path::new(project),
                &self.0.join("state"),
                Service { docs: base.into(), sheets: base.into(), timeout: Duration::from_secs(2) },
            )
        }
        fn flag(&self) -> Option<String> {
            std::fs::read_to_string(self.0.join("state/docs_on")).ok()
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn doc(s: &str) -> String {
        Link::new(Kind::Doc, s).unwrap().url()
    }

    #[test]
    fn a_frame_never_leaves_its_page() {
        let dev = tauri::Url::parse("http://localhost:1420").unwrap();
        let nav = |u: &str| navigation(&tauri::Url::parse(u).unwrap(), Some(&dev));
        let page = "https://sheets.dreamvps.com/s/abcd2345efgh6789jkmn";
        for u in ["tauri://localhost/", "http://tauri.localhost/x", "http://localhost:1420/", "about:blank", "about:srcdoc", page] {
            assert_eq!(nav(u), Nav::Allow, "{u}");
        }
        assert_eq!(nav(&format!("{page}?a=1#row")), Nav::Allow);
        assert_eq!(nav("https://utils.dreamvps.com"), Nav::Back);
        for u in [&format!("{page}/guide"), &format!("{page}/rows"), "https://sheets.dreamvps.com/", "http://localhost:3000/", "https://example.com/"] {
            assert_eq!(nav(u), Nav::Browser, "{u}");
        }
        assert_eq!(navigation(&dev, None), Nav::Browser);
    }

    #[test]
    fn create_add_remove_restore_and_reload() {
        use std::os::unix::fs::PermissionsExt;
        let h = Home::new();
        let (base, seen) = fake();
        let s = h.store("/p", &base);
        assert_eq!(h.flag(), None);

        let p = s.add(&format!("{}/text", doc(A)), "claude#3", Via::Caught).unwrap();
        assert_eq!((p.name.as_str(), p.by.as_str(), p.url), ("Plan v2", "claude#3", doc(A)));
        assert!(s.take_dirty() && !s.take_dirty());
        s.create(Kind::Doc, "Made", Some("# hi"), "you").unwrap();
        assert!(seen.lock().unwrap().last().unwrap().contains("\"text\":\"# hi\""));
        assert!(s.create(Kind::Sheet, "x", Some("rows"), "you").is_err());
        assert!(s.create(Kind::Doc, "  ", None, "you").is_err());
        assert!(h.flag().unwrap().contains("doc Plan v2"));

        let mode = std::fs::metadata(h.0.join("docs/p-1.json")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        // Removed: gone for instances and the hook, and only the user brings it back.
        s.set_removed(&doc(A), true);
        assert!(!h.flag().unwrap().contains("Plan"));
        assert_eq!(s.agent_view()["pages"].as_array().unwrap().len(), 1);
        assert_eq!(s.add(&doc(A), "claude#3", Via::Tool).unwrap_err(), REMOVED);
        assert!(s.add(&doc(A), "claude#3", Via::Caught).is_err());

        let s = h.store("/p", &base);
        assert!(s.find(&Link::new(Kind::Doc, A).unwrap()).unwrap().removed, "survives a relaunch");
        assert!(!s.add(&doc(A), "you", Via::User).unwrap().removed);
        assert_eq!(s.view()["pages"].as_array().unwrap().len(), 2, "one entry per link");
    }

    #[test]
    fn delete_forgets_a_link_only_when_the_page_is_gone() {
        let h = Home::new();
        let s = h.store("/p", "http://127.0.0.1:1");
        for x in [A, B, C] {
            s.add(&doc(x), "you", Via::User).unwrap();
        }
        let left = |s: &DocStore| s.pages.lock().unwrap().iter().map(|p| p.url.clone()).collect::<Vec<_>>();
        assert!(s.delete(&doc(A)).unwrap_err().contains("Removed list"));
        for x in [A, B, C] {
            s.set_removed(&doc(x), true);
        }
        assert!(s.delete(&doc(A)).unwrap_err().contains("could not reach"), "offline");
        assert_eq!(left(&s).len(), 3);

        let s = h.store("/p", &fake().0);
        assert!(s.delete(&doc(C)).unwrap_err().starts_with("Not deleted"), "a bare 200 is not a delete");
        s.delete(&doc(A)).unwrap();
        s.delete(&doc(B)).unwrap(); // someone had deleted it already
        assert_eq!(left(&s), [doc(C)]);
        assert_eq!(left(&h.store("/p", "http://127.0.0.1:1")), [doc(C)], "saved");
    }

    #[test]
    fn a_page_that_is_not_there_is_not_listed() {
        let h = Home::new();
        let s = h.store("/p", &fake().0);
        assert!(s.add(&doc(B), "you", Via::User).unwrap_err().contains("no doc"));
        assert!(s.add("https://example.com/d/x", "you", Via::User).is_err());
        assert!(s.pages.lock().unwrap().is_empty());
    }

    #[test]
    fn offline_keeps_the_link_and_a_later_refresh_settles_it() {
        let h = Home::new();
        let dead = "http://127.0.0.1:1";
        let s = h.store("/p", dead);
        assert!(s.add(&doc(A), "claude#1", Via::Tool).is_err());
        assert!(s.create(Kind::Doc, "x", None, "you").unwrap_err().contains("could not reach"));
        assert_eq!(s.add(&doc(A), "you", Via::User).unwrap().name, "");
        s.add(&doc(B), "you", Via::User).unwrap();
        assert_eq!(h.flag(), None, "nameless pages are not announced");
        s.refresh();
        assert_eq!(s.pages.lock().unwrap().len(), 2);

        let s = h.store("/p", &fake().0);
        s.refresh();
        let pages = s.pages.lock().unwrap().clone();
        assert_eq!(pages.len(), 1, "the made-up one is dropped");
        assert_eq!(pages[0].name, "Plan v2");
    }

    #[test]
    fn another_projects_or_broken_file_is_set_aside() {
        let h = Home::new();
        let base = fake().0;
        h.store("/a", &base).add(&doc(A), "you", Via::User).unwrap();
        assert!(h.store("/b", &base).pages.lock().unwrap().is_empty());
        let kept = std::fs::read_dir(h.0.join("docs")).unwrap().flatten().count();
        assert_eq!(kept, 1, "the other project's links are still on disk");
    }

    #[test]
    fn a_tool_call_is_answered_through_its_done_file() {
        let h = Home::new();
        let s = h.store("/p", &fake().0);
        let ask = |v: Value| {
            let done = h.0.join(format!("{}.done", mulpex_core::persist::new_uuid()));
            s.request(v, "claude#2".into(), done.clone());
            for _ in 0..100 {
                if let Ok(t) = std::fs::read_to_string(&done) {
                    return serde_json::from_str::<Value>(&t).unwrap();
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            panic!("no reply")
        };
        let made = ask(json!({ "action": "create", "kind": "doc", "name": "Made" }));
        assert_eq!((made["ok"].clone(), made["url"].clone()), (json!(true), json!(doc(B))));
        assert_eq!(ask(json!({ "action": "list" }))["pages"][0]["by"], "claude#2");
        assert_eq!(ask(json!({ "action": "create", "kind": "page", "name": "x" }))["ok"], false);
        assert_eq!(ask(json!({ "action": "add", "url": "nope" }))["ok"], false);
        assert_eq!(ask(json!({ "action": "remove" }))["ok"], false);
    }
}
