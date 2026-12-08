//! Disk management: `sakofa gc` (LRU pruning of the shared cache + sweeping stale project
//! artifacts) and `sakofa du` (where the bytes are).

use crate::cache::{self, make_writable_and_remove};
use crate::util::{self, human};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const DEFAULT_MAX: u64 = 20 << 30;

pub fn max_size() -> u64 {
    std::env::var("SAKOFA_CACHE_MAX").ok().and_then(|s| util::parse_size(&s)).unwrap_or(DEFAULT_MAX)
}

struct Entry {
    dir: PathBuf,
    size: u64,
    used: SystemTime,
}

fn entries(root: &Path) -> Vec<Entry> {
    let mut v = vec![];
    let Ok(shards) = std::fs::read_dir(root.join("units")) else { return v };
    for s in shards.flatten() {
        let Ok(rd) = std::fs::read_dir(s.path()) else { continue };
        for e in rd.flatten() {
            let dir = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.contains('.') {
                // Leftover temp dir from an interrupted store.
                let age = e.metadata().and_then(|m| m.modified()).ok().and_then(|m| m.elapsed().ok()).unwrap_or_default();
                if age > Duration::from_secs(3600) {
                    let _ = make_writable_and_remove(&dir);
                }
                continue;
            }
            let used = std::fs::metadata(dir.join(".used")).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
            v.push(Entry { size: util::dir_size(&dir), dir, used });
        }
    }
    v
}

pub struct GcOpts {
    pub max: u64,
    pub older_than: Option<Duration>,
    pub dry_run: bool,
}

pub fn gc(o: &GcOpts) {
    let root = util::cache_dir();
    let mut es = entries(&root);
    es.sort_by_key(|e| e.used);
    let mut total: u64 = es.iter().map(|e| e.size).sum();
    let (mut removed, mut freed) = (0usize, 0u64);
    let now = SystemTime::now();
    for e in &es {
        let stale = o.older_than.map(|d| now.duration_since(e.used).unwrap_or_default() > d).unwrap_or(false);
        if total <= o.max && !stale {
            continue;
        }
        if !o.dry_run && make_writable_and_remove(&e.dir).is_err() {
            continue;
        }
        total -= e.size;
        freed += e.size;
        removed += 1;
    }
    if !o.dry_run {
        let _ = std::fs::write(cache::size_counter_path(&root), total.to_string());
    }
    let verb = if o.dry_run { "Would remove" } else { "Removed" };
    util::status(verb, &format!("{removed} cache entries ({}); cache now {}", human(freed), human(total)));

    // Sweep stale project artifacts in the current workspace's sakofa dirs.
    if let Some(t) = find_target_dir() {
        let (n, b) = sweep_project(&t, o.older_than.unwrap_or(Duration::from_secs(7 * 86400)), o.dry_run);
        if n > 0 {
            util::status(verb, &format!("{n} stale project files ({}) from {}", human(b), t.display()));
        }
    }
}

/// Auto-GC after a build when the approximate counter says we're over budget.
pub fn maybe_auto_gc() {
    let root = util::cache_dir();
    let max = max_size();
    if cache::read_size_counter(&root) as u64 > max {
        util::log("auto-gc: cache over budget");
        gc(&GcOpts { max: max * 8 / 10, older_than: None, dry_run: false });
    }
}

fn find_target_dir() -> Option<PathBuf> {
    if let Some(t) = std::env::var_os("CARGO_TARGET_DIR") {
        return Some(PathBuf::from(t));
    }
    let cwd = std::env::current_dir().ok()?;
    let mut best = None;
    for d in cwd.ancestors() {
        if d.join("Cargo.toml").exists() {
            best = Some(d.join("target"));
        }
    }
    best.filter(|t| t.is_dir())
}

/// Remove files in target/<profile>/{deps,build,incremental} untouched for `age`
/// (stale feature/version combinations, like cargo-sweep).
fn sweep_project(tdir: &Path, age: Duration, dry: bool) -> (usize, u64) {
    let (mut n, mut b) = (0, 0);
    let Ok(profiles) = std::fs::read_dir(tdir) else { return (0, 0) };
    for p in profiles.flatten() {
        if !p.path().join("deps").is_dir() {
            continue;
        }
        for sub in ["deps", "build", "incremental"] {
            let Ok(rd) = std::fs::read_dir(p.path().join(sub)) else { continue };
            for e in rd.flatten() {
                let Ok(m) = e.metadata() else { continue };
                let atime = m.accessed().or_else(|_| m.modified()).unwrap_or(SystemTime::now());
                let mtime = m.modified().unwrap_or(SystemTime::now());
                let last = atime.max(mtime);
                if last.elapsed().unwrap_or_default() < age {
                    continue;
                }
                let size = if m.is_dir() { util::dir_size(&e.path()) } else { m.len() };
                if !dry {
                    let _ = make_writable_and_remove(&e.path());
                }
                n += 1;
                b += size;
            }
        }
    }
    (n, b)
}

pub fn du() {
    let root = util::cache_dir();
    let es = entries(&root);
    let total: u64 = es.iter().map(|e| e.size).sum();
    println!("shared cache   {}  ({} units) at {}", human(total), es.len(), root.display());
    println!("budget         {}  (SAKOFA_CACHE_MAX)", human(max_size()));
    if let Some(t) = find_target_dir() {
        let (all, shared) = scan_links(&t);
        println!("project target {}  ({}) of which {} is hardlinked (shared cache / uplifted copies, no extra disk)", human(all), t.display(), human(shared));
    }
}

fn scan_links(p: &Path) -> (u64, u64) {
    let (mut all, mut shared) = (0, 0);
    let Ok(rd) = std::fs::read_dir(p) else { return (0, 0) };
    for e in rd.flatten() {
        let Ok(m) = e.metadata() else { continue };
        if m.is_dir() {
            let (a, s) = scan_links(&e.path());
            all += a;
            shared += s;
        } else {
            all += m.len();
            if m.nlink() > 1 {
                shared += m.len();
            }
        }
    }
    (all, shared)
}
