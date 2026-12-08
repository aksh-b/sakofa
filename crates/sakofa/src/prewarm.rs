//! Background prewarm: after a build that restored local crates from the cache, recompile them
//! in place at low priority so rustc has incremental state for this checkout. Without it, the
//! first edit to a restored crate compiles it from scratch (rustc's incremental state cannot move
//! between checkouts).
//!
//! Safety rules:
//! - A prewarm holds an exclusive lock on `prewarm.lock` for its whole life. Any foreground sakofa
//!   build stops it first (SIGTERM to its process group, then waits until every process in the
//!   group is gone). Nothing is signalled unless the lock proves a prewarm is alive.
//! - While running, `prewarm.incomplete` exists. A foreground build that finds it treats every
//!   unit the prewarm already rewrote as stale, so those crates are restored again (cheap) and
//!   their dependents stay valid, instead of being recompiled.
//! - Prewarm never stores into the shared cache, never prints, and never runs in CI.
//! - Prewarm yields to every foreground build on the machine: foreground builds hold a shared
//!   lock on `locks/foreground.lock` (released by the OS even if they are killed), and a prewarm
//!   starts no new crate while it is held. On Linux it also runs at idle CPU and I/O priority.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const ENV: &str = "SAKOFA_PREWARM_CHILD";

/// Lock and pid files live outside `target/`, keyed by the build dir's path, so deleting
/// `target/` (or `cargo clean`) while a prewarm runs cannot let a new build skip stopping it.
fn lock_dir(gdir: &Path) -> PathBuf {
    // Canonical, so every way of naming the same build dir maps to one lock.
    let _ = std::fs::create_dir_all(gdir);
    let canon = std::fs::canonicalize(gdir).unwrap_or_else(|_| gdir.to_path_buf());
    let mut h = crate::util::Hasher::new();
    h.str(&canon.to_string_lossy());
    crate::util::cache_dir().join("locks").join(&h.finish()[..24])
}
pub fn lock_path(gdir: &Path) -> PathBuf {
    lock_dir(gdir).with_extension("lock")
}
fn pid_path(gdir: &Path) -> PathBuf {
    lock_dir(gdir).with_extension("pid")
}
pub fn marker_path(gdir: &Path) -> PathBuf {
    gdir.join("prewarm.incomplete")
}

/// True in the background prewarm process itself.
pub fn is_child() -> bool {
    std::env::var_os(ENV).is_some()
}

/// Whether a prewarm should be started after a successful foreground build.
pub fn enabled() -> bool {
    if is_child() || std::env::var_os("CI").is_some() {
        return false;
    }
    !matches!(std::env::var("SAKOFA_PREWARM").as_deref(), Ok("0") | Ok("false") | Ok("no") | Ok("off"))
}

fn open_lock(gdir: &Path) -> Option<File> {
    let _ = std::fs::create_dir_all(gdir);
    let _ = std::fs::create_dir_all(lock_path(gdir).parent()?);
    std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(lock_path(gdir)).ok()
}

fn flock(f: &File, nonblock: bool) -> bool {
    use std::os::fd::AsRawFd;
    let op = libc::LOCK_EX | if nonblock { libc::LOCK_NB } else { 0 };
    loop {
        let r = unsafe { libc::flock(f.as_raw_fd(), op) };
        if r == 0 {
            return true;
        }
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return false;
        }
    }
}

/// Foreground: take the build-dir lock for this profile, stopping a running prewarm first.
/// Also serializes concurrent sakofa builds of one target dir (like cargo's lock). The lock is
/// released when the returned guard drops.
pub fn lock(gdir: &Path) -> Option<File> {
    let f = open_lock(gdir)?;
    let mut signalled: Option<i32> = None;
    let mut said = false;
    while !flock(&f, true) {
        // The pid file exists only while a prewarm owns the lock (every other owner deletes it
        // on acquiring), so a pid read here is the live prewarm leader, never a stale process.
        let pid: i32 = std::fs::read_to_string(pid_path(gdir)).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
        if pid > 1 && signalled != Some(pid) {
            crate::util::log(&format!("stopping background prewarm (pid {pid})"));
            unsafe { libc::kill(-pid, libc::SIGTERM) };
            signalled = Some(pid);
        } else if pid <= 1 && !said {
            crate::util::status("Blocking", "waiting for file lock on build directory");
            said = true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = std::fs::remove_file(pid_path(gdir));
    if let Some(pid) = signalled {
        // The leader is gone; wait for its rustc children too (a group id is not reused while
        // any member lives).
        let t = Instant::now();
        while unsafe { libc::kill(-pid, 0) } == 0 {
            if t.elapsed() > Duration::from_secs(5) {
                unsafe { libc::kill(-pid, libc::SIGKILL) };
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    Some(f)
}

static HELD: OnceLock<File> = OnceLock::new();

/// Prewarm process: take the lock (waiting briefly for the foreground that spawned it to exit),
/// then mark the target dir. Returns false if the lock stays busy; the caller just exits.
pub fn enter(gdir: &Path) -> bool {
    let Some(f) = open_lock(gdir) else { return false };
    let t = Instant::now();
    while !flock(&f, true) {
        if t.elapsed() > Duration::from_secs(5) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if File::create(marker_path(gdir)).is_err() || std::fs::write(pid_path(gdir), std::process::id().to_string()).is_err() {
        return false;
    }
    lower_priority();
    let _ = HELD.set(f);
    true
}

/// Idle priority, inherited by every rustc the prewarm starts.
fn lower_priority() {
    #[cfg(target_os = "linux")]
    unsafe {
        let p = libc::sched_param { sched_priority: 0 };
        if libc::sched_setscheduler(0, libc::SCHED_IDLE, &p) != 0 {
            libc::nice(19);
        }
        // ioprio_set(IOPRIO_WHO_PROCESS, self, IOPRIO_CLASS_IDLE)
        libc::syscall(libc::SYS_ioprio_set, 1, 0, 3 << 13);
    }
    #[cfg(not(target_os = "linux"))]
    unsafe {
        libc::nice(19);
    }
}

fn foreground_lock_file() -> Option<File> {
    let p = crate::util::cache_dir().join("locks").join("foreground.lock");
    let _ = std::fs::create_dir_all(p.parent()?);
    std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(p).ok()
}

fn flock_op(f: &File, op: i32) -> bool {
    use std::os::fd::AsRawFd;
    loop {
        if unsafe { libc::flock(f.as_raw_fd(), op) } == 0 {
            return true;
        }
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return false;
        }
    }
}

/// Held by every foreground build for its whole duration (shared: builds don't block each other).
pub fn foreground() -> Option<File> {
    let f = foreground_lock_file()?;
    flock_op(&f, libc::LOCK_SH).then_some(f)
}

/// In a prewarm, before starting a crate: wait while any foreground build runs.
pub fn yield_to_foreground() {
    static F: OnceLock<Option<File>> = OnceLock::new();
    let Some(f) = F.get_or_init(foreground_lock_file) else { return };
    while !flock_op(f, libc::LOCK_EX | libc::LOCK_NB) {
        std::thread::sleep(Duration::from_millis(250));
    }
    flock_op(f, libc::LOCK_UN);
}

/// Prewarm process finished every unit: the target dir is fully consistent again.
pub fn complete(gdir: &Path) {
    let _ = std::fs::remove_file(marker_path(gdir));
    let _ = std::fs::remove_file(pid_path(gdir));
}

pub fn interrupted(gdir: &Path) -> bool {
    marker_path(gdir).exists()
}

/// Stop every prewarm under `target_dir` (all profiles); used before `clean`.
pub fn stop_all(target_dir: &Path) -> Vec<File> {
    let mut held = vec![];
    if let Ok(rd) = std::fs::read_dir(target_dir.join("sakofa")) {
        for e in rd.flatten() {
            if e.path().is_dir() {
                if let Some(f) = lock(&e.path()) {
                    held.push(f);
                }
            }
        }
    }
    held
}

/// Start a detached prewarm running `sakofa <args>` (a build-only form of the user's command).
pub fn spawn(args: &[String], gdir: &Path) {
    use std::os::unix::process::CommandExt;
    let Some(args) = build_only_args(args) else { return };
    let log = gdir.join("prewarm.log");
    let Ok(exe) = std::env::current_exe() else { return };
    let r = std::process::Command::new(exe)
        .args(&args)
        .env(ENV, "1")
        .env("SAKOFA_LOG", "1")
        .env_remove("SAKOFA_STATS")
        .env_remove("SAKOFA_SHADOW")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log)
                .map(std::process::Stdio::from)
                .unwrap_or_else(|_| std::process::Stdio::null()),
        )
        .process_group(0)
        .spawn();
    if crate::util::env_flag("SAKOFA_LOG") {
        let _ = writeln!(std::io::stderr(), "[sakofa] background prewarm: {}", if r.is_ok() { "started" } else { "failed to start" });
    }
}

/// `run` → `build`, `test` → `test --no-run`; program/test arguments after `--` are dropped.
fn build_only_args(args: &[String]) -> Option<Vec<String>> {
    let mut v: Vec<String> = args.iter().take_while(|a| *a != "--").cloned().collect();
    let first = v.first()?.clone();
    match first.as_str() {
        "build" | "b" | "check" | "c" => {}
        "run" | "r" => v[0] = "build".into(),
        "test" | "t" => {
            if !v.iter().any(|a| a == "--no-run") {
                v.push("--no-run".into());
            }
        }
        _ => return None,
    }
    // Test-name filters are positional; they don't change what is built, but keep the command simple.
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }
    #[test]
    fn args() {
        assert_eq!(build_only_args(&s(&["run", "--release", "--", "x"])), Some(s(&["build", "--release"])));
        assert_eq!(build_only_args(&s(&["test", "foo"])), Some(s(&["test", "foo", "--no-run"])));
        assert_eq!(build_only_args(&s(&["check"])), Some(s(&["check"])));
        assert_eq!(build_only_args(&s(&["bench"])), None);
    }
}
