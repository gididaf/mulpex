//! `mulpex-ptyd --home <mulpex home>` — started by the Mulpex app, never by
//! hand. See the crate docs and `docs/ptyd.md`.
//!
//! `mulpex-ptyd codex --replace OLD NEW … [--] [codex args…]` is the one
//! command meant for a person: System Text Replacements for a codex in any
//! terminal (`codex_cli.rs`, docs/system-replace.md).

fn main() {
    let all: Vec<String> = std::env::args().skip(1).collect();
    if all.first().map(String::as_str) == Some("codex") {
        std::process::exit(mulpex_ptyd::codex_cli::run(&all[1..]));
    }
    let mut args = all.into_iter();
    let mut home = None;
    while let Some(a) = args.next() {
        if a == "--home" {
            home = args.next().map(std::path::PathBuf::from);
        }
    }
    let Some(home) = home else {
        eprintln!("usage: mulpex-ptyd --home <dir>\n{}", mulpex_ptyd::codex_cli::USAGE);
        std::process::exit(2);
    };
    eprintln!("[ptyd] serving {}", mulpex_ptyd::daemon::describe(&home));
    if let Err(e) = mulpex_ptyd::daemon::run(home) {
        eprintln!("[ptyd] {e:#}");
        std::process::exit(1);
    }
}
