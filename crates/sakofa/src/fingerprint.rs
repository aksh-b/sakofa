//! Per-unit freshness records (the equivalent of cargo's `.fingerprint`).

use crate::util;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Default, Debug)]
pub struct Fp {
    pub cmd_hash: String,
    pub started: u128,
    /// Source files from dep-info (mtime-checked for local packages).
    pub files: Vec<PathBuf>,
    /// Env vars read at compile time (`env!`/`option_env!`) and their values.
    pub env_deps: Vec<(String, Option<String>)>,
    /// Rendered diagnostics, replayed when fresh (like cargo).
    pub diagnostics: String,
    pub warnings: usize,
    pub rerun_changed: Vec<PathBuf>,
    pub rerun_env: Vec<(String, Option<String>)>,
    /// Build script without rerun directives: any change under this dir reruns it.
    pub scan_pkg: Option<PathBuf>,
    pub outputs: Vec<PathBuf>,
    /// Content key of the outputs (local crates), handed to dependents when fresh.
    #[serde(default)]
    pub content_key: String,
    /// Unit key (includes dependency content); a mismatch means a dependency changed.
    #[serde(default)]
    pub key: String,
    /// Outputs came from the shared cache (no rustc incremental state in this checkout yet).
    #[serde(default)]
    pub restored: bool,
    /// Written by a background prewarm (see prewarm.rs).
    #[serde(default)]
    pub prewarmed: bool,
}

impl Fp {
    pub fn load(p: &Path) -> Option<Fp> {
        serde_json::from_slice(&std::fs::read(p).ok()?).ok()
    }
    pub fn save(&self, p: &Path) {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let tmp = p.with_extension(format!("tmp{}", std::process::id()));
        if std::fs::write(&tmp, serde_json::to_vec(self).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(tmp, p);
        }
    }

    /// `env_of` gives the value the unit's process would see for a var.
    pub fn fresh(&self, cmd_hash: &str, check_mtimes: bool, env_of: &dyn Fn(&str) -> Option<String>) -> bool {
        if self.cmd_hash != cmd_hash {
            return false;
        }
        if !self.outputs.iter().all(|o| o.exists()) {
            return false;
        }
        for (k, v) in self.env_deps.iter().chain(self.rerun_env.iter()) {
            if &env_of(k) != v {
                return false;
            }
        }
        if check_mtimes {
            for f in &self.files {
                match util::mtime_ns(f) {
                    Some(m) if m < self.started => {}
                    _ => return false,
                }
            }
        }
        if check_mtimes {
            for f in &self.rerun_changed {
                match newest_mtime(f) {
                    Some(m) if m < self.started => {}
                    _ => return false,
                }
            }
            if let Some(dir) = &self.scan_pkg {
                if newest_mtime_filtered(dir).map(|m| m >= self.started).unwrap_or(true) {
                    return false;
                }
            }
        }
        true
    }
}

pub fn newest_mtime(p: &Path) -> Option<u128> {
    let md = std::fs::metadata(p).ok()?;
    let mut best = util::mtime_ns(p)?;
    if md.is_dir() {
        for e in std::fs::read_dir(p).ok()?.flatten() {
            if let Some(m) = newest_mtime(&e.path()) {
                best = best.max(m);
            }
        }
    }
    Some(best)
}

/// Like newest_mtime but skips `target` and dot-directories (cargo's package file walk).
fn newest_mtime_filtered(p: &Path) -> Option<u128> {
    let mut best = 0;
    for e in std::fs::read_dir(p).ok()?.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "target" {
            continue;
        }
        let path = e.path();
        let m = if e.file_type().ok()?.is_dir() { newest_mtime_filtered(&path) } else { util::mtime_ns(&path) };
        if let Some(m) = m {
            best = best.max(m);
        }
    }
    Some(best)
}

/// Parse rustc's Makefile-style dep-info: (source files, env deps).
pub fn parse_dep_info(path: &Path, cwd: &Path) -> (Vec<PathBuf>, Vec<(String, Option<String>)>) {
    let Ok(text) = std::fs::read_to_string(path) else { return (vec![], vec![]) };
    let mut files = vec![];
    let mut env = vec![];
    let mut seen_target = false;
    for line in text.lines() {
        if let Some(e) = line.strip_prefix("# env-dep:") {
            match e.split_once('=') {
                Some((k, v)) => env.push((k.to_string(), Some(unescape_env(v)))),
                None => env.push((e.to_string(), None)),
            }
            continue;
        }
        if seen_target || line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        if let Some(pos) = find_colon(line) {
            seen_target = true;
            for dep in split_escaped(&line[pos + 1..]) {
                let p = PathBuf::from(&dep);
                files.push(if p.is_absolute() { p } else { cwd.join(p) });
            }
        }
    }
    (files, env)
}

fn unescape_env(v: &str) -> String {
    v.replace("\\n", "\n").replace("\\r", "\r").replace("\\\\", "\\")
}

fn find_colon(line: &str) -> Option<usize> {
    let b = line.as_bytes();
    (0..b.len()).find(|&i| b[i] == b':' && (i + 1 == b.len() || b[i + 1] == b' ') && (i == 0 || b[i - 1] != b'\\'))
}

fn split_escaped(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&' ') => {
                cur.push(' ');
                chars.next();
            }
            ' ' => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dep_info_parsing() {
        let dir = std::env::temp_dir().join(format!("sakofa-depinfo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("x.d");
        std::fs::write(
            &p,
            "/t/libx.rmeta: src/lib.rs src/a\\ b.rs /abs/c.rs\n\n/t/x.d: src/lib.rs\n\nsrc/lib.rs:\n\n# env-dep:CARGO_PKG_NAME=x\n# env-dep:MISSING\n",
        )
        .unwrap();
        let (files, env) = parse_dep_info(&p, Path::new("/ws"));
        assert_eq!(files, vec![PathBuf::from("/ws/src/lib.rs"), PathBuf::from("/ws/src/a b.rs"), PathBuf::from("/abs/c.rs")]);
        assert_eq!(env, vec![("CARGO_PKG_NAME".into(), Some("x".into())), ("MISSING".into(), None)]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
