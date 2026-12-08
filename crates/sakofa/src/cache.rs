//! Machine-wide content-addressed unit cache (CAS) with optional remote backend.
//!
//! Layout: `<cache>/units/<k0k1>/<key>/{meta.json, f/<files>, out/<OUT_DIR tree>, .used}`.
//! Blobs are read-only and materialized into `target/` by hardlink (copy across devices),
//! so N projects share one physical copy of each dependency artifact.

use crate::util::{self, link_or_copy, link_tree, set_readonly};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct FileEntry {
    pub name: String,
    pub size: u64,
    pub hash: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Meta {
    pub files: Vec<FileEntry>,
    pub env_deps: Vec<(String, Option<String>)>,
    /// Normalized build-script stdout (OUT_DIR replaced by a placeholder).
    pub build_output: Option<String>,
    pub has_out_tree: bool,
    pub size: u64,
    /// Rendered compiler diagnostics (local crates), replayed on a hit like a real compile.
    #[serde(default)]
    pub diagnostics: String,
    #[serde(default)]
    pub warnings: usize,
}

/// One known build of a local crate: the exact files rustc read (normalized path, blake3)
/// and env vars it consulted. A hit requires all of them to match the current checkout.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SrcCandidate {
    pub key: String,
    pub files: Vec<(String, String)>,
    pub env: Vec<(String, Option<String>)>,
    /// Times another build restored this version (it is shared, e.g. the main branch's build).
    #[serde(default)]
    pub hits: u32,
}

/// Versions kept per local crate. Versions some checkout restored (shared ones, such as the
/// main branch's) and versions only ever compiled (an edit loop's saves) are kept in separate
/// budgets, so a long edit loop never evicts the build that new worktrees restore. Older ones
/// are deleted immediately so an edit loop doesn't grow the cache by one binary per save.
const MAX_SHARED: usize = 4;
const MAX_UNSHARED: usize = 4;

pub const OUT_DIR_PLACEHOLDER: &str = "@@SAKOFA_OUT_DIR@@";

pub struct Cache {
    pub root: PathBuf,
    pub enabled: bool,
    verify_hash: bool,
    remote: Option<String>,
    remote_write: bool,
    pushes: Mutex<Vec<std::thread::JoinHandle<()>>>,
    hash_memo: Mutex<std::collections::HashMap<PathBuf, Option<String>>>,
    pub hits: AtomicUsize,
    pub remote_hits: AtomicUsize,
    pub stores: AtomicUsize,
    pub misses: AtomicUsize,
}

pub struct Hit {
    pub dir: PathBuf,
    pub meta: Meta,
}

impl Cache {
    pub fn new() -> Cache {
        Cache {
            root: util::cache_dir(),
            enabled: !util::env_flag("SAKOFA_NO_CACHE"),
            verify_hash: std::env::var("SAKOFA_CACHE_VERIFY").map(|v| v != "0").unwrap_or(true),
            remote: std::env::var("SAKOFA_REMOTE").ok().filter(|s| !s.is_empty()),
            remote_write: util::env_flag("SAKOFA_REMOTE_WRITE"),
            pushes: Mutex::new(vec![]),
            hash_memo: Mutex::new(Default::default()),
            hits: AtomicUsize::new(0),
            remote_hits: AtomicUsize::new(0),
            stores: AtomicUsize::new(0),
            misses: AtomicUsize::new(0),
        }
    }

    pub fn unit_dir(&self, key: &str) -> PathBuf {
        self.root.join("units").join(&key[..2]).join(key)
    }

    /// Find a valid entry: local first, then remote. Validates env deps and blob integrity.
    pub fn lookup(&self, key: &str, env_of: &dyn Fn(&str) -> Option<String>) -> Option<Hit> {
        if !self.enabled {
            return None;
        }
        let dir = self.unit_dir(key);
        let mut from_remote = false;
        if !dir.join("meta.json").exists() {
            if !self.fetch_remote(key) {
                self.misses.fetch_add(1, Ordering::Relaxed);
                return None;
            }
            from_remote = true;
        }
        let meta: Meta = serde_json::from_slice(&std::fs::read(dir.join("meta.json")).ok()?).ok()?;
        for (k, v) in &meta.env_deps {
            if &env_of(k) != v {
                util::log(&format!("cache: {key} env mismatch on {k}"));
                self.misses.fetch_add(1, Ordering::Relaxed);
                return None;
            }
        }
        if !self.verify_entry(&dir, &meta, self.verify_hash || from_remote) {
            util::warn_line(&format!("sakofa cache entry {key} failed verification; discarding it"));
            let _ = make_writable_and_remove(&dir);
            self.misses.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let _ = std::fs::write(dir.join(".used"), b"");
        self.hits.fetch_add(1, Ordering::Relaxed);
        if from_remote {
            self.remote_hits.fetch_add(1, Ordering::Relaxed);
        }
        Some(Hit { dir, meta })
    }

    fn verify_entry(&self, dir: &Path, meta: &Meta, full: bool) -> bool {
        meta.files.iter().all(|f| {
            let p = dir.join("f").join(&f.name);
            let size_ok = std::fs::metadata(&p).map(|m| m.len() == f.size).unwrap_or(false);
            size_ok && (!full || util::hash_file(&p).map(|h| h == f.hash).unwrap_or(false))
        })
    }

    /// Materialize the entry's files into `dest_dir` (by file name).
    pub fn materialize(&self, hit: &Hit, outputs: &[PathBuf], denorm: &dyn Fn(&str) -> String) -> std::io::Result<()> {
        for o in outputs {
            let name = o.file_name().unwrap().to_string_lossy();
            let src = hit.dir.join("f").join(name.as_ref());
            if !src.exists() {
                continue;
            }
            if name.ends_with(".d") {
                // Dep-info is stored path-normalized; rewrite it for this checkout.
                let _ = std::fs::remove_file(o);
                std::fs::write(o, denorm(&std::fs::read_to_string(&src)?))?;
            } else {
                link_or_copy(&src, o)?;
            }
        }
        Ok(())
    }

    // ---------- source index (local crates) ----------

    fn index_path(&self, prekey: &str) -> PathBuf {
        self.root.join("src-index-v2").join(&prekey[..2]).join(format!("{prekey}.json"))
    }

    fn load_index(&self, prekey: &str) -> Vec<SrcCandidate> {
        let p = self.index_path(prekey);
        if !p.exists() {
            let _ = std::fs::create_dir_all(p.parent().unwrap());
            self.remote_get(&format!("{prekey}.idx.json"), &p);
        }
        std::fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn current_hash(&self, p: &Path) -> Option<String> {
        if let Some(h) = self.hash_memo.lock().unwrap().get(p) {
            return h.clone();
        }
        let h = util::hash_file(p).ok();
        self.hash_memo.lock().unwrap().insert(p.to_path_buf(), h.clone());
        h
    }

    /// Find a cached build of a local crate whose recorded inputs all match the current files.
    pub fn lookup_sources(
        &self,
        prekey: &str,
        denorm: &dyn Fn(&str) -> String,
        env_of: &dyn Fn(&str) -> Option<String>,
    ) -> Option<(SrcCandidate, Hit)> {
        if !self.enabled {
            return None;
        }
        for c in self.load_index(prekey) {
            let env_ok = c.env.iter().all(|(k, v)| &env_of(k) == v);
            let files_ok = env_ok
                && c.files.iter().all(|(p, h)| self.current_hash(Path::new(&denorm(p))).as_deref() == Some(h.as_str()));
            if files_ok {
                if let Some(hit) = self.lookup(&c.key, env_of) {
                    let mut c = c;
                    c.hits = c.hits.saturating_add(1);
                    self.write_index(prekey, c.clone());
                    return Some((c, hit));
                }
            }
        }
        None
    }

    pub fn add_candidate(&self, prekey: &str, cand: SrcCandidate) {
        if !self.enabled {
            return;
        }
        // A rebuild of a version that is already known keeps its hit count.
        let hits = self.load_index(prekey).iter().find(|c| c.key == cand.key).map(|c| c.hits).unwrap_or(0);
        self.write_index(prekey, SrcCandidate { hits: hits.max(cand.hits), ..cand });
    }

    /// Put `cand` first (most recently used) in the index and evict beyond the budgets.
    fn write_index(&self, prekey: &str, cand: SrcCandidate) {
        let p = self.index_path(prekey);
        let mut v = self.load_index(prekey);
        v.retain(|c| c.key != cand.key);
        v.insert(0, cand);
        let (mut shared, mut unshared) = (0, 0);
        let (keep, evict): (Vec<_>, Vec<_>) = v.into_iter().partition(|c| {
            let n = if c.hits > 0 { &mut shared } else { &mut unshared };
            *n += 1;
            *n <= if c.hits > 0 { MAX_SHARED } else { MAX_UNSHARED }
        });
        let v = keep;
        for old in evict {
            let dir = self.unit_dir(&old.key);
            let size = util::dir_size(&dir) as i64;
            if make_writable_and_remove(&dir).is_ok() {
                bump_size_counter(&self.root, -size);
            }
        }
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let tmp = p.with_extension(format!("tmp{}-{}", std::process::id(), util::now_ns()));
        if std::fs::write(&tmp, serde_json::to_vec(&v).unwrap_or_default()).is_ok() && std::fs::rename(&tmp, &p).is_ok() {
            if self.remote_write {
                self.remote_put(&p, &format!("{prekey}.idx.json"));
            }
        }
    }

    /// Hash a file as it is now (memoized for this process) — used to record candidates.
    pub fn file_hash(&self, p: &Path) -> Option<String> {
        self.current_hash(p)
    }

    fn remote_get(&self, name: &str, dst: &Path) -> bool {
        let Some(remote) = &self.remote else { return false };
        let part = dst.with_extension(format!("part{}", std::process::id()));
        let ok = if let Some(path) = remote.strip_prefix("file://") {
            std::fs::copy(Path::new(path).join(name), &part).is_ok()
        } else {
            Command::new("curl")
                .args(["-fsSL", "--max-time", "30", "-o"])
                .arg(&part)
                .arg(format!("{}/{name}", remote.trim_end_matches('/')))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        };
        ok && std::fs::rename(&part, dst).is_ok() || {
            let _ = std::fs::remove_file(&part);
            false
        }
    }

    fn remote_put(&self, src: &Path, name: &str) {
        let Some(remote) = self.remote.clone() else { return };
        if let Some(path) = remote.strip_prefix("file://") {
            let dst = Path::new(path).join(name);
            let part = dst.with_extension("part");
            let _ = std::fs::create_dir_all(path);
            if std::fs::copy(src, &part).is_ok() {
                let _ = std::fs::rename(&part, &dst);
            }
        } else {
            let _ = Command::new("curl")
                .args(["-fsS", "--max-time", "60", "-T"])
                .arg(src)
                .arg(format!("{}/{name}", remote.trim_end_matches('/')))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }

    pub fn materialize_out_tree(&self, hit: &Hit, out_dir: &Path) -> std::io::Result<()> {
        let _ = make_writable_and_remove(out_dir);
        std::fs::create_dir_all(out_dir)?;
        if hit.meta.has_out_tree {
            link_tree(&hit.dir.join("out"), out_dir)?;
        }
        Ok(())
    }

    /// Store unit outputs (hardlinked, so storing costs no extra disk on the same device).
    pub fn store(
        &self,
        key: &str,
        files: &[PathBuf],
        out_dir: Option<&Path>,
        build_output: Option<String>,
        env_deps: Vec<(String, Option<String>)>,
        diagnostics: (String, usize),
        norm: &dyn Fn(&str) -> String,
    ) {
        if !self.enabled {
            return;
        }
        let dir = self.unit_dir(key);
        if dir.join("meta.json").exists() {
            return;
        }
        let tmp = dir.with_extension(format!("tmp{}-{}", std::process::id(), util::now_ns()));
        let res = (|| -> std::io::Result<Meta> {
            std::fs::create_dir_all(tmp.join("f"))?;
            let mut meta =
                Meta { env_deps, build_output, diagnostics: diagnostics.0, warnings: diagnostics.1, ..Default::default() };
            for f in files {
                if !f.exists() {
                    continue;
                }
                let name = f.file_name().unwrap().to_string_lossy().into_owned();
                let dst = tmp.join("f").join(&name);
                if name.ends_with(".d") {
                    std::fs::write(&dst, norm(&std::fs::read_to_string(f)?))?;
                } else {
                    link_or_copy(f, &dst)?;
                }
                set_readonly(&dst);
                let size = std::fs::metadata(&dst)?.len();
                meta.size += size;
                meta.files.push(FileEntry { name, size, hash: util::hash_file(&dst)? });
            }
            if let Some(od) = out_dir {
                if od.is_dir() {
                    link_tree(od, &tmp.join("out"))?;
                    meta.has_out_tree = true;
                    meta.size += util::dir_size(&tmp.join("out"));
                }
            }
            std::fs::write(tmp.join("meta.json"), serde_json::to_vec(&meta)?)?;
            std::fs::write(tmp.join(".used"), b"")?;
            Ok(meta)
        })();
        match res {
            Ok(meta) => {
                if std::fs::rename(&tmp, &dir).is_err() {
                    let _ = make_writable_and_remove(&tmp);
                    return;
                }
                self.stores.fetch_add(1, Ordering::Relaxed);
                bump_size_counter(&self.root, meta.size as i64);
                self.push_remote(key);
            }
            Err(e) => {
                util::log(&format!("cache store failed for {key}: {e}"));
                let _ = make_writable_and_remove(&tmp);
            }
        }
    }

    // ---------- remote ----------

    fn fetch_remote(&self, key: &str) -> bool {
        let Some(remote) = &self.remote else { return false };
        let dir = self.unit_dir(key);
        let tmp_tar = self.root.join("tmp").join(format!("{key}-{}.tar.gz", std::process::id()));
        let _ = std::fs::create_dir_all(tmp_tar.parent().unwrap());
        let ok = if let Some(path) = remote.strip_prefix("file://") {
            std::fs::copy(Path::new(path).join(format!("{key}.tar.gz")), &tmp_tar).is_ok()
        } else {
            Command::new("curl")
                .args(["-fsSL", "--max-time", "60", "-o"])
                .arg(&tmp_tar)
                .arg(format!("{}/{key}.tar.gz", remote.trim_end_matches('/')))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        };
        if !ok {
            let _ = std::fs::remove_file(&tmp_tar);
            return false;
        }
        let staging = dir.with_extension(format!("remote{}", std::process::id()));
        let _ = std::fs::create_dir_all(&staging);
        let extracted = Command::new("tar")
            .arg("-xzf")
            .arg(&tmp_tar)
            .arg("-C")
            .arg(&staging)
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        let _ = std::fs::remove_file(&tmp_tar);
        // Remote content is untrusted until every blob matches its recorded hash.
        let valid = extracted
            && std::fs::read(staging.join("meta.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<Meta>(&b).ok())
                .map(|m| self.verify_entry(&staging, &m, true))
                .unwrap_or(false);
        if !valid || std::fs::rename(&staging, &dir).is_err() {
            let _ = make_writable_and_remove(&staging);
            return dir.join("meta.json").exists();
        }
        true
    }

    fn push_remote(&self, key: &str) {
        let (Some(remote), true) = (self.remote.clone(), self.remote_write) else { return };
        let dir = self.unit_dir(key);
        let tmp_root = self.root.join("tmp");
        let key = key.to_string();
        let handle = std::thread::spawn(move || {
            let _ = std::fs::create_dir_all(&tmp_root);
            let tar = tmp_root.join(format!("push-{key}-{}.tar.gz", std::process::id()));
            let ok = Command::new("tar")
                .arg("-czf")
                .arg(&tar)
                .arg("-C")
                .arg(&dir)
                .args(["meta.json", "f"])
                .args(if dir.join("out").exists() { vec!["out"] } else { vec![] })
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok {
                if let Some(path) = remote.strip_prefix("file://") {
                    let dst = Path::new(path).join(format!("{key}.tar.gz"));
                    let part = dst.with_extension("part");
                    let _ = std::fs::create_dir_all(path);
                    if std::fs::copy(&tar, &part).is_ok() {
                        let _ = std::fs::rename(&part, &dst);
                    }
                } else {
                    let _ = Command::new("curl")
                        .args(["-fsS", "--max-time", "120", "-T"])
                        .arg(&tar)
                        .arg(format!("{}/{key}.tar.gz", remote.trim_end_matches('/')))
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            }
            let _ = std::fs::remove_file(&tar);
        });
        self.pushes.lock().unwrap().push(handle);
    }

    /// Wait for background uploads (write-behind) before the process exits.
    pub fn finish(&self) {
        for h in self.pushes.lock().unwrap().drain(..) {
            let _ = h.join();
        }
    }
}

pub fn size_counter_path(root: &Path) -> PathBuf {
    root.join("size")
}

pub fn read_size_counter(root: &Path) -> i64 {
    std::fs::read_to_string(size_counter_path(root)).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
}

pub fn bump_size_counter(root: &Path, delta: i64) {
    // Approximate (racy across processes); `sakofa gc` recomputes it exactly.
    let v = read_size_counter(root) + delta;
    let _ = std::fs::write(size_counter_path(root), v.max(0).to_string());
}

/// Remove a file or tree (read-only files inside writable dirs unlink fine on Unix).
pub fn make_writable_and_remove(p: &Path) -> std::io::Result<()> {
    if !p.exists() {
        return Ok(());
    }
    if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) }
}

/// Give a directory tree private, writable copies of any hardlinked (cache-shared) files,
/// so a re-running build script can never write through into the shared cache.
pub fn break_links(dir: &Path) {
    use std::os::unix::fs::MetadataExt;
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
        if m.is_dir() {
            break_links(&p);
        } else if m.is_file() && (m.nlink() > 1 || m.permissions().readonly()) {
            let tmp = p.with_extension("sakofa-unlink");
            if std::fs::copy(&p, &tmp).is_ok() {
                let mut perm = std::fs::metadata(&tmp).map(|m| m.permissions()).unwrap();
                #[allow(clippy::permissions_set_readonly_false)]
                perm.set_readonly(false);
                let _ = std::fs::set_permissions(&tmp, perm);
                let _ = std::fs::rename(&tmp, &p);
            }
        }
    }
}
