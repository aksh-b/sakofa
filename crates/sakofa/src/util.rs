//! Small shared helpers: hashing, paths, timestamps, status output.

use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// Length-prefixed blake3 hasher so ("ab","c") != ("a","bc").
pub struct Hasher(blake3::Hasher);

impl Hasher {
    pub fn new() -> Self {
        Hasher(blake3::Hasher::new())
    }
    pub fn str(&mut self, s: &str) -> &mut Self {
        self.0.update(&(s.len() as u64).to_le_bytes());
        self.0.update(s.as_bytes());
        self
    }
    pub fn finish(&self) -> String {
        self.0.finalize().to_hex().to_string()
    }
}

pub fn hash_file(p: &Path) -> io::Result<String> {
    let mut h = blake3::Hasher::new();
    let mut f = fs::File::open(p)?;
    io::copy(&mut f, &mut h)?;
    Ok(h.finalize().to_hex().to_string())
}

pub fn mtime_ns(p: &Path) -> Option<u128> {
    let m = fs::metadata(p).ok()?.modified().ok()?;
    Some(m.duration_since(UNIX_EPOCH).ok()?.as_nanos())
}

pub fn now_ns() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

pub fn cargo_home() -> PathBuf {
    std::env::var_os("CARGO_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".cargo"))
}

/// Root of sakofa's shared, machine-wide cache.
pub fn cache_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("SAKOFA_CACHE_DIR") {
        return PathBuf::from(d);
    }
    if let Some(d) = std::env::var_os("XDG_CACHE_HOME") {
        return PathBuf::from(d).join("sakofa");
    }
    home().join(".cache").join("sakofa")
}

/// Replace `dst` with a hardlink to `src`, falling back to a copy (e.g. across devices).
pub fn link_or_copy(src: &Path, dst: &Path) -> io::Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let _ = fs::remove_file(dst);
    if fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    fs::copy(src, dst).map(|_| ())
}

/// Recursively hardlink (or copy) a directory tree.
pub fn link_tree(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for e in fs::read_dir(src)? {
        let e = e?;
        let ty = e.file_type()?;
        let to = dst.join(e.file_name());
        if ty.is_dir() {
            link_tree(&e.path(), &to)?;
        } else if ty.is_file() {
            link_or_copy(&e.path(), &to)?;
        } else if ty.is_symlink() {
            let t = fs::read_link(e.path())?;
            let _ = fs::remove_file(&to);
            std::os::unix::fs::symlink(t, &to)?;
        }
    }
    Ok(())
}

pub fn set_readonly(p: &Path) {
    if let Ok(m) = fs::metadata(p) {
        let mut perm = m.permissions();
        perm.set_readonly(true);
        let _ = fs::set_permissions(p, perm);
    }
}

pub fn dir_size(p: &Path) -> u64 {
    let mut total = 0;
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => total += dir_size(&e.path()),
                Ok(t) if t.is_file() => total += e.metadata().map(|m| m.len()).unwrap_or(0),
                _ => {}
            }
        }
    }
    total
}

pub fn human(bytes: u64) -> String {
    let units = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i + 1 < units.len() {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{bytes}B") } else { format!("{v:.1}{}", units[i]) }
}

pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let (num, mult) = match s.char_indices().find(|(_, c)| c.is_ascii_alphabetic()) {
        Some((i, _)) => {
            let m = match s[i..].to_ascii_uppercase().trim_end_matches("IB").trim_end_matches('B') {
                "" => 1u64,
                "K" => 1 << 10,
                "M" => 1 << 20,
                "G" => 1 << 30,
                "T" => 1 << 40,
                _ => return None,
            };
            (&s[..i], m)
        }
        None => (s, 1),
    };
    num.trim().parse::<f64>().ok().map(|n| (n * mult as f64) as u64)
}

pub fn shell_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

// ---------- terminal output ----------

#[derive(Clone, Copy)]
pub struct Shell {
    pub quiet: bool,
    pub verbose: u8,
    pub color: bool,
}

static SHELL: OnceLock<Shell> = OnceLock::new();

pub fn init_shell(quiet: bool, verbose: u8, color: Option<&str>) {
    // Same precedence as cargo: --color, then CARGO_TERM_COLOR, then auto.
    let env = std::env::var("CARGO_TERM_COLOR").ok();
    let color = match color.or(env.as_deref()) {
        Some("always") => true,
        Some("never") => false,
        _ => io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
    };
    let _ = SHELL.set(Shell { quiet, verbose, color });
}

pub fn shell() -> Shell {
    *SHELL.get().unwrap_or(&Shell { quiet: false, verbose: 0, color: false })
}

/// Cargo-style right-aligned green status line on stderr.
pub fn status(word: &str, msg: &str) {
    let sh = shell();
    if sh.quiet {
        return;
    }
    let mut e = io::stderr().lock();
    if sh.color {
        let _ = writeln!(e, "\x1b[1m\x1b[32m{word:>12}\x1b[0m {msg}");
    } else {
        let _ = writeln!(e, "{word:>12} {msg}");
    }
}

pub fn error_line(msg: &str) {
    let mut e = io::stderr().lock();
    if shell().color {
        let _ = writeln!(e, "\x1b[1m\x1b[31merror\x1b[0m\x1b[1m:\x1b[0m {msg}");
    } else {
        let _ = writeln!(e, "error: {msg}");
    }
}

pub fn warn_line(msg: &str) {
    if shell().quiet {
        return;
    }
    let mut e = io::stderr().lock();
    if shell().color {
        let _ = writeln!(e, "\x1b[1m\x1b[33mwarning\x1b[0m\x1b[1m:\x1b[0m {msg}");
    } else {
        let _ = writeln!(e, "warning: {msg}");
    }
}

/// Debug logging, enabled with SAKOFA_LOG=1 or -vv.
pub fn log(msg: &str) {
    if std::env::var_os("SAKOFA_LOG").is_some() || shell().verbose >= 2 {
        eprintln!("[sakofa] {msg}");
    }
}

pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            if it.peek() == Some(&'[') {
                it.next();
                for c2 in it.by_ref() {
                    if c2.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn env_flag(name: &str) -> bool {
    matches!(std::env::var(name).as_deref(), Ok("1") | Ok("true") | Ok("yes") | Ok("on"))
}
