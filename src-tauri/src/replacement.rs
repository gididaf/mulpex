//! Private --replace adapter embedded in every Mulpex build. The host writes
//! its own versioned copy on demand; a normal app update ships adapter updates.
//! No shell entry points, npm packages or native executables are overwritten.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use sha2::{Digest, Sha256};

const ASSETS: &[(&str, &str)] = &[
    ("launcher.py", include_str!("replacement/launcher.py")),
    ("compatibility.py", include_str!("replacement/compatibility.py")),
    ("capture.cjs", include_str!("replacement/capture.cjs")),
    ("compatibility.cjs", include_str!("replacement/compatibility.cjs")),
    ("live.cjs", include_str!("replacement/live.cjs")),
];

static INSTALL: Mutex<()> = Mutex::new(());
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

/// Empty pairs preserve the original command and do no installation work.
pub fn launch(binary: &Path, pairs: &[String]) -> Result<Launch, String> {
    launch_in(&mulpex_core::mulpex_home(), binary, pairs)
}

fn launch_in(home: &Path, binary: &Path, pairs: &[String]) -> Result<Launch, String> {
    if pairs.is_empty() {
        return Ok(Launch { program: binary.to_path_buf(), args: Vec::new() });
    }
    let root = install(home)?;
    let mut args = vec![OsString::from("-I"), root.join("launcher.py").into_os_string(), binary.as_os_str().to_owned()];
    args.extend(pairs.iter().map(OsString::from));
    Ok(Launch { program: "python3".into(), args })
}

fn install(home: &Path) -> Result<PathBuf, String> {
    let _lock = INSTALL.lock().map_err(|_| "replacement adapter installation lock poisoned".to_string())?;
    // Include names as well as contents. Old versions stay available to claudes
    // that survive an app update; the new app never mutates their adapter.
    let mut hash = Sha256::new();
    for (name, body) in ASSETS {
        hash.update(name.as_bytes());
        hash.update(b"\0");
        hash.update(body.as_bytes());
    }
    let version: String = hash.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect();
    let root = home.join("system-replace").join(version);
    std::fs::create_dir_all(&root).map_err(|e| format!("create replacement adapter: {e}"))?;
    for (name, body) in ASSETS {
        let destination = root.join(name);
        if std::fs::read(&destination).ok().as_deref() == Some(body.as_bytes()) {
            continue;
        }
        let temporary = root.join(format!(".{name}.{}.{}", std::process::id(), NEXT_TEMP.fetch_add(1, Ordering::Relaxed)));
        let result = (|| -> std::io::Result<()> {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)] {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temporary)?;
            file.write_all(body.as_bytes())?;
            std::fs::rename(&temporary, &destination)
        })();
        let _ = std::fs::remove_file(&temporary);
        result.map_err(|e| format!("install replacement adapter {name}: {e}"))?;
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Home(PathBuf);
    impl Home {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("mulpex-replace-{}-{}", std::process::id(), NEXT_TEMP.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Home {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    #[test]
    fn disabled_preserves_binary_and_writes_nothing() {
        let home = Home::new();
        let binary = Path::new("/custom/bin/claude");
        let command = launch_in(&home.0, binary, &[]).unwrap();
        assert_eq!(command.program, binary);
        assert!(command.args.is_empty());
        assert_eq!(std::fs::read_dir(&home.0).unwrap().count(), 0);
    }

    #[test]
    fn fresh_host_gets_the_bundled_adapter_and_literal_args() {
        let home = Home::new();
        let pairs = ["--replace", "a ' $()\nעברית", ""].map(String::from);
        let binary = Path::new("/a path/claude");
        let command = launch_in(&home.0, binary, &pairs).unwrap();
        assert_eq!(command.program, Path::new("python3"));
        assert_eq!(command.args[0], "-I");
        assert_eq!(command.args[2], binary.as_os_str());
        assert_eq!(command.args[3..], pairs.iter().map(OsString::from).collect::<Vec<_>>());
        let root = Path::new(&command.args[1]).parent().unwrap();
        for (name, body) in ASSETS {
            assert_eq!(std::fs::read(root.join(name)).unwrap(), body.as_bytes());
        }
    }

    #[test]
    fn missing_or_damaged_files_are_repaired_without_touching_prior_versions() {
        let home = Home::new();
        let old = home.0.join("system-replace/older");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("live.cjs"), "old running instance").unwrap();
        let root = install(&home.0).unwrap();
        std::fs::write(root.join("launcher.py"), "corrupt").unwrap();
        std::fs::remove_file(root.join("live.cjs")).unwrap();
        assert_eq!(install(&home.0).unwrap(), root);
        assert_eq!(std::fs::read_to_string(root.join("launcher.py")).unwrap(), ASSETS[0].1);
        assert_eq!(std::fs::read_to_string(old.join("live.cjs")).unwrap(), "old running instance");
    }

    #[test]
    fn parallel_spawns_share_a_complete_installation() {
        let home = Home::new();
        let paths: Vec<_> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..4).map(|_| scope.spawn(|| install(&home.0).unwrap())).collect();
            threads.into_iter().map(|thread| thread.join().unwrap()).collect()
        });
        assert!(paths.iter().all(|p| p == &paths[0]));
        assert_eq!(std::fs::read_dir(&paths[0]).unwrap().count(), ASSETS.len());
    }
}
