//! The fail-safe path: hand the exact command line to the real cargo.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

static REAL: OnceLock<PathBuf> = OnceLock::new();

/// Locate the real cargo, never resolving to sakofa itself (sakofa may be installed as a `cargo` shim).
pub fn real_cargo() -> PathBuf {
    REAL.get_or_init(|| {
        if let Some(p) = std::env::var_os("SAKOFA_CARGO") {
            return PathBuf::from(p);
        }
        let me = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok());
        if let Some(path) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path) {
                let cand = dir.join("cargo");
                if is_exec(&cand) {
                    let canon = cand.canonicalize().ok();
                    if canon.is_some() && canon == me {
                        continue;
                    }
                    return cand;
                }
            }
        }
        let c = crate::util::cargo_home().join("bin").join("cargo");
        if is_exec(&c) { c } else { PathBuf::from("cargo") }
    })
    .clone()
}

fn is_exec(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

/// Replace this process with `cargo <args>`. Never returns.
pub fn exec_cargo(args: &[String], reason: &str) -> ! {
    if crate::prewarm::is_child() {
        // A background prewarm never runs cargo: it just stops (the marker stays, so the next
        // foreground build restores whatever it had rewritten).
        std::process::exit(0);
    }
    if crate::util::shell().verbose > 0 || std::env::var_os("SAKOFA_LOG").is_some() {
        eprintln!("[sakofa] delegating to cargo: {reason}");
    }
    let err = Command::new(real_cargo()).args(args).env("SAKOFA_ACTIVE", "1").exec();
    eprintln!("error: sakofa could not execute cargo: {err}");
    std::process::exit(101)
}
