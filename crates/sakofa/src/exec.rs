//! Parallel unit scheduler: jobserver-limited, metadata-pipelined, cache-aware.

use crate::buildscript::BuildOutput;
use crate::cache::{self, Cache, OUT_DIR_PLACEHOLDER, SrcCandidate};
use crate::fingerprint::{self, Fp};
use crate::graph::{Ctx, Unit, UnitDep};
use crate::plan::{Done, Inv, Planner};
use crate::util::{self, Hasher};
use anyhow::{Result, bail};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Condvar, Mutex};

/// Errors with this prefix mean "sakofa diverged from cargo": the caller re-runs real cargo.
pub const FALLBACK_PREFIX: &str = "sakofa-fallback: ";

/// Proc-macros known to read undeclared external state (databases, files by absolute path, ...).
/// Crates that use them are never shared through the cache.
const IMPURE_PROC_MACROS: &[&str] =
    &["sqlx-macros", "sqlx-macros-core", "rust-embed-impl", "dotenv_codegen", "dotenvy_macro", "include-flate-codegen"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum St {
    Waiting,
    Running,
    Meta,
    Done,
}

struct Shared {
    st: Vec<St>,
    done: Vec<Option<Done>>,
    failed: bool,
    running: usize,
    printed: HashSet<String>,
    errors: Vec<String>,
}

pub struct Outcome {
    pub done: Vec<Done>,
    pub built: usize,
    pub fresh: usize,
    pub cached: usize,
    /// Local crates restored from the cache (candidates for a background prewarm).
    pub restored_local: usize,
}

pub struct Engine<'a> {
    pub pl: Planner<'a>,
    pub cache: Cache,
    shared: Mutex<Shared>,
    cv: Condvar,
    jobserver: jobserver::Client,
    prio: Vec<usize>,
    /// For linking units: all transitive dependencies (must be fully done before linking).
    link_deps: Vec<Vec<usize>>,
    /// Set when a source changed mid-build: stop writing to the shared cache this session.
    no_store: std::sync::atomic::AtomicBool,
    counts: Mutex<(usize, usize, usize)>,
    /// This process is a background prewarm (prewarm.rs).
    prewarm: bool,
    /// A prewarm was stopped before finishing: units it rewrote are stale.
    prewarm_interrupted: bool,
    restored_local: std::sync::atomic::AtomicUsize,
}

impl<'a> Engine<'a> {
    pub fn new(pl: Planner<'a>) -> Result<Self> {
        let prewarm = crate::prewarm::is_child();
        let prewarm_interrupted = !prewarm && crate::prewarm::interrupted(&pl.gdir);
        let n = pl.ctx.graph.units.len();
        let jobserver = jobserver::Client::new(pl.jobs)?;
        // Priority = length of the longest chain of dependents (critical path first).
        let mut dependents: Vec<Vec<usize>> = vec![vec![]; n];
        for (i, u) in pl.ctx.graph.units.iter().enumerate() {
            for d in &u.dependencies {
                dependents[d.index].push(i);
            }
        }
        let mut prio = vec![usize::MAX; n];
        fn depth(i: usize, dep: &[Vec<usize>], memo: &mut [usize]) -> usize {
            if memo[i] != usize::MAX {
                return memo[i];
            }
            memo[i] = 0;
            let v = 1 + dep[i].iter().map(|&j| depth(j, dep, memo)).max().unwrap_or(0);
            memo[i] = v;
            v
        }
        for i in 0..n {
            depth(i, &dependents, &mut prio);
        }
        let mut link_deps = vec![vec![]; n];
        for i in 0..n {
            if Planner::needs_link(pl.unit(i)) {
                let mut seen = vec![false; n];
                let mut stack: Vec<usize> = pl.unit(i).dependencies.iter().map(|d| d.index).collect();
                while let Some(d) = stack.pop() {
                    if std::mem::replace(&mut seen[d], true) {
                        continue;
                    }
                    link_deps[i].push(d);
                    stack.extend(pl.unit(d).dependencies.iter().map(|x| x.index));
                }
            }
        }
        Ok(Engine {
            link_deps,
            pl,
            cache: Cache::new(),
            shared: Mutex::new(Shared {
                st: vec![St::Waiting; n],
                done: vec![None; n],
                failed: false,
                running: 0,
                printed: HashSet::new(),
                errors: vec![],
            }),
            cv: Condvar::new(),
            jobserver,
            prio,
            no_store: std::sync::atomic::AtomicBool::new(prewarm),
            counts: Mutex::new((0, 0, 0)),
            prewarm,
            prewarm_interrupted,
            restored_local: Default::default(),
        })
    }

    fn ready(&self, g: &Shared, i: usize) -> bool {
        let u = self.pl.unit(i);
        // Linking needs every *transitive* rlib on disk, not only direct deps: with pipelining a
        // dependency can complete while one of its own deps is still writing its rlib.
        if !self.link_deps[i].iter().all(|&d| g.st[d] == St::Done) {
            return false;
        }
        u.dependencies.iter().all(|d| {
            let du = self.pl.unit(d.index);
            match g.st[d.index] {
                St::Done => true,
                St::Meta => Planner::meta_enough(u, du),
                _ => false,
            }
        })
    }

    pub fn run(&self) -> Result<Outcome> {
        let _ = std::fs::create_dir_all(&self.pl.deps_dir);
        let _ = std::fs::create_dir_all(&self.pl.build_dir);
        let _ = std::fs::create_dir_all(self.pl.tdir.join("tmp"));
        let workers = self.pl.jobs.max(1);
        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| self.worker());
            }
        });
        self.cache.finish();
        let g = self.shared.lock().unwrap();
        if let Some(fb) = g.errors.iter().find(|e| e.starts_with(FALLBACK_PREFIX)) {
            bail!("{fb}");
        }
        if g.failed {
            for e in &g.errors {
                util::error_line(e);
            }
            bail!("build failed");
        }
        let (built, fresh, cached) = *self.counts.lock().unwrap();
        let restored_local = self.restored_local.load(std::sync::atomic::Ordering::Relaxed);
        Ok(Outcome { done: g.done.iter().map(|d| d.clone().unwrap_or_default()).collect(), built, fresh, cached, restored_local })
    }

    fn worker(&self) {
        let n = self.pl.ctx.graph.units.len();
        let mut g = self.shared.lock().unwrap();
        loop {
            if g.st.iter().all(|s| *s == St::Done) {
                return;
            }
            if g.failed {
                return;
            }
            let pick = (0..n).filter(|&i| g.st[i] == St::Waiting && self.ready(&g, i)).max_by_key(|&i| self.prio[i]);
            let Some(i) = pick else {
                if g.running == 0 {
                    g.failed = true;
                    g.errors.push("internal error: unit graph deadlock".into());
                    self.cv.notify_all();
                    return;
                }
                g = self.cv.wait(g).unwrap();
                continue;
            };
            g.st[i] = St::Running;
            g.running += 1;
            let u = self.pl.unit(i);
            let deps: Vec<(UnitDep, Done)> =
                u.dependencies.iter().map(|d| (d.clone(), g.done[d.index].clone().unwrap_or_default())).collect();
            drop(g);
            // A panic must reach the other workers (they would wait for this unit forever)
            // and turn into a cargo fallback, never a hang.
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.process(i, &deps)))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("{FALLBACK_PREFIX}internal error while building `{}`", self.pl.pkg(u).name)));
            g = self.shared.lock().unwrap();
            g.running -= 1;
            match res {
                Ok(done) => {
                    g.done[i] = Some(done);
                    g.st[i] = St::Done;
                }
                Err(e) => {
                    g.failed = true;
                    let msg = e.to_string();
                    if !msg.is_empty() {
                        g.errors.push(msg);
                    }
                }
            }
            self.cv.notify_all();
        }
    }

    fn on_meta(&self, i: usize, done: &Done) {
        let mut g = self.shared.lock().unwrap();
        if g.st[i] == St::Running {
            g.done[i] = Some(done.clone());
            g.st[i] = St::Meta;
            self.cv.notify_all();
        }
    }

    fn print_status_once(&self, u: &Unit) {
        let p = self.pl.pkg(u);
        let mut g = self.shared.lock().unwrap();
        if !g.printed.insert(u.pkg_id.clone()) {
            return;
        }
        drop(g);
        let word = if u.mode == "check" && !Planner::is_custom_build(u) { "Checking" } else { "Compiling" };
        let msg = if self.pl.is_local(u) {
            format!("{} v{} ({})", p.name, p.version, p.root().display())
        } else {
            format!("{} v{}", p.name, p.version)
        };
        util::status(word, &msg);
    }

    /// One fingerprint file per unit. The output hash (`-C metadata`, in every output file name)
    /// tells apart units cargo builds separately from one package: the same crate built against
    /// differently-featured dependencies, or as a build dependency with other profile settings.
    /// Two such units sharing a file would overwrite each other's fingerprint on every build, and
    /// one of them would never be fresh.
    fn fp_path(&self, u: &Unit, done: &Done) -> PathBuf {
        let mut h = Hasher::new();
        h.str(&u.pkg_id).str(&u.target.name).str(&u.target.kind.join(",")).str(&u.mode).str(&done.h16);
        let id = h.finish();
        self.pl.gdir.join(".fingerprint-v2").join(format!("{}-{}.json", self.pl.pkg(u).name, &id[..16]))
    }

    fn process(&self, i: usize, deps: &[(UnitDep, Done)]) -> Result<Done> {
        let u = self.pl.unit(i);
        let triples: Vec<(&UnitDep, &Unit, &Done)> = deps.iter().map(|(d, dd)| (d, self.pl.unit(d.index), dd)).collect();
        if Planner::is_run(u) { self.run_build_script(i, &triples) } else { self.compile(i, &triples) }
    }

    fn uplift(&self, i: usize, done: &Done) {
        let u = self.pl.unit(i);
        for (src, dst) in self.pl.uplift_targets(u, done, self.pl.is_root(i)) {
            if let Err(e) = util::link_or_copy(&src, &dst) {
                util::warn_line(&format!("failed to uplift {}: {e}", dst.display()));
            }
        }
    }

    /// Exact inputs of a just-compiled local crate (from dep-info), as a cache candidate.
    fn source_candidate(&self, prekey: &str, dinfo: &Path, inv: &Inv) -> Option<SrcCandidate> {
        let (files, env) = fingerprint::parse_dep_info(dinfo, &inv.cwd);
        if files.is_empty() {
            return None;
        }
        let env: Vec<_> = env.into_iter().filter(|(k, _)| !inv.env.iter().any(|(ek, _)| ek == k)).collect();
        let mut list = vec![];
        for f in &files {
            let h = self.cache.file_hash(f)?;
            list.push((self.pl.normalize(&f.to_string_lossy()), h));
        }
        list.sort();
        list.dedup();
        let mut h = Hasher::new();
        h.str("sakofa-src-v2").str(prekey);
        for (p, x) in &list {
            h.str(p).str(x);
        }
        for (k, v) in &env {
            h.str(k).str(v.as_deref().unwrap_or("\0unset"));
        }
        Some(SrcCandidate { key: h.finish(), files: list, env, hits: 0 })
    }

    /// Content key of a library as its dependents see it, for every crate (workspace, registry,
    /// git). rustc's crate hash (SVH) can differ between two compiles of the same sources (it
    /// depends on the working directory), so a dependency compiled here is a different crate to
    /// rustc than the one a cached dependent was built against; mixing them fails with
    /// E0463/E0460 where cargo would succeed. Including the metadata bytes on disk makes
    /// dependents restore only against that exact build. Binaries keep the source key.
    fn lib_identity(src_key: &str, done: &Done) -> String {
        let Some(m) = done.rmeta.as_ref().filter(|p| p.exists()).or(done.dylib.as_ref()) else { return src_key.to_string() };
        match util::hash_file(m) {
            Ok(h) => {
                let mut x = Hasher::new();
                x.str("sakofa-lib-identity-v1").str(src_key).str(&h);
                x.finish()
            }
            Err(_) => format!("volatile-{}", util::now_ns()),
        }
    }

    fn compile(&self, i: usize, deps: &[(&UnitDep, &Unit, &Done)]) -> Result<Done> {
        if self.prewarm && !crate::prewarm::interrupted(&self.pl.gdir) {
            // Our marker is gone: target/ was deleted (rm -rf, cargo clean). Stop writing into it.
            bail!("target directory removed");
        }
        if self.prewarm {
            crate::prewarm::yield_to_foreground();
        }
        let u = self.pl.unit(i);
        let (inv, mut done) = self.pl.compile_inv(i, deps);
        let local = self.pl.is_local(u);
        let any_dep_exec = deps.iter().any(|(_, _, d)| d.executed);
        let fpp = self.fp_path(u, &done);
        let cmd_hash = inv.cmd_hash();
        let outputs = self.pl.all_outputs(u, &done);
        let env_of = |k: &str| inv.env.iter().find(|(ek, _)| ek == k).map(|(_, v)| v.clone()).or_else(|| std::env::var(k).ok());
        let norm = |s: &str| self.pl.normalize(s);
        let denorm = |s: &str| self.pl.denormalize(s);
        let impure = deps.iter().any(|(_, du, _)| IMPURE_PROC_MACROS.contains(&self.pl.pkg(du).name.as_str()));
        if !local {
            done.content_key = done.key.clone();
        }

        if !any_dep_exec {
            if let Some(fp) = Fp::load(&fpp) {
                // A stopped prewarm's rewrites are restored again; a prewarm redoes restored units.
                let redo = (self.prewarm_interrupted && fp.prewarmed) || (self.prewarm && local && fp.restored);
                // Local fingerprints without a content key predate source caching: rebuild once.
                if !redo && fp.key == done.key && fp.fresh(&cmd_hash, local, &env_of) && !(local && fp.content_key.is_empty()) {
                    if !local {
                        // Fingerprints written before dependency identities were stored: hash now.
                        done.content_key = if fp.content_key.is_empty() { Self::lib_identity(&done.key, &done) } else { fp.content_key.clone() };
                    }
                    if local {
                        done.content_key = fp.content_key.clone();
                        if !fp.diagnostics.is_empty() {
                            eprint!("{}", fp.diagnostics);
                            self.warn_summary(u, fp.warnings);
                        }
                    }
                    self.uplift(i, &done);
                    self.counts.lock().unwrap().1 += 1;
                    return Ok(done);
                }
            }
        }

        let cacheable = self.pl.is_registry(u) && !impure;
        // Local crates are shared by the exact content of every file rustc read.
        let src_cacheable = local && !impure && matches!(u.mode.as_str(), "build" | "check" | "test");
        if cacheable && !self.pl.opts.verify {
            if let Some(hit) = self.cache.lookup(&done.key, &env_of) {
                if self.cache.materialize(&hit, &outputs, &denorm).is_ok() {
                    done.content_key = Self::lib_identity(&done.key, &done);
                    Fp {
                        cmd_hash,
                        started: util::now_ns(),
                        outputs,
                        env_deps: hit.meta.env_deps.clone(),
                        key: done.key.clone(),
                        content_key: done.content_key.clone(),
                        ..Default::default()
                    }
                    .save(&fpp);
                    if util::shell().verbose > 0 {
                        util::status("Cached", &format!("{} v{} ({})", self.pl.pkg(u).name, self.pl.pkg(u).version, Planner::describe(u)));
                    }
                    self.uplift(i, &done);
                    self.counts.lock().unwrap().2 += 1;
                    return Ok(done);
                }
            }
        }
        if src_cacheable && !self.pl.opts.verify && !self.prewarm {
            if let Some((cand, hit)) = self.cache.lookup_sources(&done.key, &denorm, &env_of) {
                if self.cache.materialize(&hit, &outputs, &denorm).is_ok() {
                    let content_key = Self::lib_identity(&cand.key, &done);
                    let files: Vec<PathBuf> = cand.files.iter().map(|(p, _)| PathBuf::from(denorm(p))).collect();
                    if !hit.meta.diagnostics.is_empty() {
                        eprint!("{}", hit.meta.diagnostics);
                        self.warn_summary(u, hit.meta.warnings);
                    }
                    Fp {
                        cmd_hash,
                        started: util::now_ns(),
                        files,
                        env_deps: cand.env.clone(),
                        diagnostics: hit.meta.diagnostics.clone(),
                        warnings: hit.meta.warnings,
                        outputs,
                        content_key: content_key.clone(),
                        key: done.key.clone(),
                        restored: true,
                        ..Default::default()
                    }
                    .save(&fpp);
                    if util::shell().verbose > 0 {
                        util::status("Restored", &format!("{} v{} ({})", self.pl.pkg(u).name, self.pl.pkg(u).version, Planner::describe(u)));
                    }
                    done.content_key = content_key;
                    // Prewarm only rebuilds rustc's incremental state: pointless when it is off
                    // (CARGO_INCREMENTAL=0, as on most CI runners).
                    if u.profile.incremental {
                        self.restored_local.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    // Output bytes changed under the same file names: dependents must re-check.
                    done.executed = true;
                    self.uplift(i, &done);
                    self.counts.lock().unwrap().2 += 1;
                    return Ok(done);
                }
            }
        }

        // Execute rustc.
        if self.prewarm {
            // Until this unit completes, nothing may consider it fresh.
            let _ = std::fs::remove_file(&fpp);
        }
        for o in &outputs {
            let _ = std::fs::remove_file(o);
        }
        if let Some(e) = &done.exe {
            let _ = std::fs::create_dir_all(e.parent().unwrap());
        }
        self.print_status_once(u);
        if util::shell().verbose > 0 {
            util::status("Running", &format!("`{}`", inv.display()));
        }
        let started = util::now_ns();
        let dinfo = self.pl.dep_info(u, &done);
        let mut meta_done = done.clone();
        meta_done.executed = true;
        let mut early_cand: Option<SrcCandidate> = None;
        let res = self.run_rustc(&inv, local, |emit| {
            if emit != "metadata" {
                return;
            }
            if local {
                // Dependents need this crate's content key to start (pipelining); dep-info is
                // written before metadata. If it is unavailable, they simply wait for completion.
                early_cand = self.source_candidate(&done.key, &dinfo, &inv);
                match &early_cand {
                    Some(c) => meta_done.content_key = Self::lib_identity(&c.key, &done),
                    None => return,
                }
            } else {
                // Dependents see the exact metadata on disk (see lib_identity); without it yet,
                // they wait for completion.
                if !done.rmeta.as_ref().is_some_and(|p| p.exists()) {
                    return;
                }
                meta_done.content_key = Self::lib_identity(&done.key, &done);
            }
            self.on_meta(i, &meta_done);
        })?;
        if !res.success && !local {
            // cargo never fails on an unmodified registry crate: this is a sakofa mismatch.
            bail!("{FALLBACK_PREFIX}compiling registry crate `{}` failed", self.pl.pkg(u).name);
        }
        if !res.success {
            let what = Planner::describe(u);
            let n = res.errors;
            bail!(
                "could not compile `{}` ({what}){}",
                self.pl.pkg(u).name,
                if n > 0 { format!(" due to {n} previous error{}", if n == 1 { "" } else { "s" }) } else { String::new() }
            );
        }
        if local {
            self.warn_summary(u, res.warnings);
        } else {
            done.content_key = Self::lib_identity(&done.key, &done);
        }
        let (files, env_deps) = fingerprint::parse_dep_info(&dinfo, &inv.cwd);
        // Env deps we set ourselves are already part of the command hash/key.
        let env_deps: Vec<_> = env_deps.into_iter().filter(|(k, _)| !inv.env.iter().any(|(ek, _)| ek == k)).collect();

        if local {
            let cand = early_cand.or_else(|| self.source_candidate(&done.key, &dinfo, &inv));
            // A source edited while rustc ran would make the recorded hashes lie about the output.
            let stable = files.iter().all(|f| util::mtime_ns(f).map(|m| m < started).unwrap_or(false));
            match cand {
                Some(c) if stable => {
                    done.content_key = Self::lib_identity(&c.key, &done);
                    if src_cacheable && !self.no_store.load(std::sync::atomic::Ordering::Relaxed) {
                        self.cache.store(&c.key, &outputs, None, None, c.env.clone(), (res.rendered.clone(), res.warnings), &norm);
                        self.cache.add_candidate(&done.key, c);
                    }
                }
                _ => {
                    done.content_key = format!("volatile-{}", util::now_ns());
                    // Dependents may already have started with the early key: store nothing more.
                    self.no_store.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }

        if self.pl.opts.verify && (cacheable || src_cacheable) {
            let hit = if cacheable {
                self.cache.lookup(&done.key, &env_of)
            } else {
                self.cache.lookup_sources(&done.key, &denorm, &env_of).map(|(_, h)| h)
            };
            if let Some(hit) = hit {
                for f in &hit.meta.files {
                    let local_p = outputs.iter().find(|o| o.file_name().map(|n| n.to_string_lossy() == f.name).unwrap_or(false));
                    if let Some(lp) = local_p {
                        if !f.name.ends_with(".d") && util::hash_file(lp).ok().as_deref() != Some(&f.hash) {
                            util::warn_line(&format!("--verify: cached `{}` differs from a fresh build (non-reproducible output?)", f.name));
                        }
                    }
                }
            }
        }

        Fp {
            cmd_hash,
            started,
            files: if local { files } else { vec![] },
            env_deps: env_deps.clone(),
            diagnostics: if local { res.rendered } else { String::new() },
            warnings: res.warnings,
            outputs: outputs.clone(),
            content_key: done.content_key.clone(),
            key: done.key.clone(),
            prewarmed: self.prewarm,
            ..Default::default()
        }
        .save(&fpp);
        if cacheable && !self.no_store.load(std::sync::atomic::Ordering::Relaxed) {
            self.cache.store(&done.key, &outputs, None, None, env_deps, (String::new(), 0), &norm);
        }
        done.executed = true;
        self.uplift(i, &done);
        self.counts.lock().unwrap().0 += 1;
        Ok(done)
    }

    fn warn_summary(&self, u: &Unit, n: usize) {
        if n > 0 {
            util::warn_line(&format!(
                "`{}` ({}) generated {n} warning{}",
                self.pl.pkg(u).name,
                Planner::describe(u),
                if n == 1 { "" } else { "s" }
            ));
        }
    }

    fn run_rustc(&self, inv: &Inv, show: bool, mut on_artifact: impl FnMut(&str)) -> Result<RustcResult> {
        let token = self.jobserver.acquire()?;
        let mut cmd = inv.command();
        self.jobserver.configure(&mut cmd);
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| anyhow::anyhow!("failed to run rustc: {e}"))?;
        let mut stdout = child.stdout.take().unwrap();
        let out_thread = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = stdout.read_to_string(&mut s);
            s
        });
        let stderr = child.stderr.take().unwrap();
        let mut r = RustcResult::default();
        let color = util::shell().color;
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            if !line.starts_with('{') {
                eprintln!("{line}");
                continue;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
                eprintln!("{line}");
                continue;
            };
            if let Some(emit) = v.get("emit").and_then(|e| e.as_str()) {
                on_artifact(emit);
                continue;
            }
            if v.get("$message_type").and_then(|m| m.as_str()) == Some("future_incompat") {
                continue;
            }
            let level = v.get("level").and_then(|l| l.as_str()).unwrap_or("");
            let msg = v.get("message").and_then(|l| l.as_str()).unwrap_or("");
            if level == "error" && msg.starts_with("aborting due to") {
                continue;
            }
            if level == "warning" && (msg.ends_with("warning emitted") || msg.ends_with("warnings emitted")) {
                continue;
            }
            if let Some(rendered) = v.get("rendered").and_then(|x| x.as_str()) {
                let text = if color { rendered.to_string() } else { util::strip_ansi(rendered) };
                if show {
                    eprint!("{text}");
                }
                r.rendered.push_str(&text);
                match level {
                    "error" | "error: internal compiler error" => r.errors += 1,
                    "warning" => r.warnings += 1,
                    _ => {}
                }
            }
        }
        let status = child.wait()?;
        let out = out_thread.join().unwrap_or_default();
        if !out.is_empty() {
            print!("{out}");
        }
        drop(token);
        r.success = status.success();
        Ok(r)
    }

    fn run_build_script(&self, i: usize, deps: &[(&UnitDep, &Unit, &Done)]) -> Result<Done> {
        let u = self.pl.unit(i);
        let p = self.pl.pkg(u);
        let (inv, mut done) = self.pl.run_inv(i, deps);
        let out_dir = done.out_dir.clone().unwrap();
        let rdir = self.pl.run_dir(&done);
        let output_file = rdir.join("output");
        let local = self.pl.is_local(u);
        let any_dep_exec = deps.iter().any(|(_, _, d)| d.executed);
        let fpp = self.fp_path(u, &done);
        let cmd_hash = inv.cmd_hash();
        let env_of = |k: &str| inv.env.iter().find(|(ek, _)| ek == k).map(|(_, v)| v.clone()).or_else(|| std::env::var(k).ok());
        let registry = self.pl.is_registry(u);
        let pkg_root = p.root().to_path_buf();
        // `known`: the identity recorded when this run last executed (fingerprint still fresh).
        let finish = |done: &mut Done, bo: BuildOutput, known: Option<String>| {
            done.content_key = match known.filter(|k| !k.is_empty()) {
                Some(k) => k,
                None => self.run_identity(&done.key, &bo, registry, &pkg_root, &out_dir, &env_of),
            };
            for s in &bo.link_search {
                if !done.native_dirs.contains(s) {
                    done.native_dirs.push(s.clone());
                }
            }
            done.build_output = Some(Arc::new(bo));
        };

        if !any_dep_exec {
            if let Some(fp) = Fp::load(&fpp) {
                if fp.fresh(&cmd_hash, local, &env_of) {
                    if let Ok(text) = std::fs::read_to_string(&output_file) {
                        let bo = BuildOutput::parse(&text);
                        if local {
                            self.script_warnings(u, &bo);
                        }
                        finish(&mut done, bo, Some(fp.content_key.clone()));
                        self.counts.lock().unwrap().1 += 1;
                        return Ok(done);
                    }
                }
            }
        }

        let cacheable = self.pl.is_registry(u);
        if cacheable {
            if let Some(hit) = self.cache.lookup(&done.key, &env_of) {
                if let Some(norm) = hit.meta.build_output.clone() {
                    let od = out_dir.to_string_lossy();
                    let text = norm.replace(OUT_DIR_PLACEHOLDER, &od);
                    if self.cache.materialize_out_tree(&hit, &out_dir).is_ok() && std::fs::write(&output_file, &text).is_ok() {
                        let bo = BuildOutput::parse(&text);
                        let rerun_env = bo.rerun_if_env_changed.iter().map(|k| (k.clone(), env_of(k))).collect();
                        finish(&mut done, bo, None);
                        Fp {
                            cmd_hash,
                            started: util::now_ns(),
                            rerun_env,
                            outputs: vec![output_file.clone()],
                            content_key: done.content_key.clone(),
                            ..Default::default()
                        }
                        .save(&fpp);
                        self.counts.lock().unwrap().2 += 1;
                        return Ok(done);
                    }
                }
            }
        }

        // Execute the build script.
        cache::break_links(&out_dir);
        std::fs::create_dir_all(&out_dir)?;
        self.print_status_once(u);
        if util::shell().verbose > 0 {
            util::status("Running", &format!("`{}`", inv.display()));
        }
        let started = util::now_ns();
        let token = self.jobserver.acquire()?;
        let mut cmd = inv.command();
        self.jobserver.configure(&mut cmd);
        let out = cmd
            .stdin(Stdio::null())
            .output()
            .map_err(|e| anyhow::anyhow!("failed to run custom build command for `{} v{}`: {e}", p.name, p.version))?;
        drop(token);
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let _ = std::fs::write(&output_file, &stdout);
        let _ = std::fs::write(rdir.join("stderr"), &out.stderr);
        let bo = BuildOutput::parse(&stdout);
        if !out.status.success() || !bo.errors.is_empty() {
            for e in &bo.errors {
                util::error_line(e);
            }
            bail!(
                "failed to run custom build command for `{} v{} ({})`\n\nCaused by:\n  process didn't exit successfully: `{}` ({})\n  --- stdout\n{}\n  --- stderr\n{}",
                p.name,
                p.version,
                p.root().display(),
                inv.program.display(),
                out.status,
                indent(&stdout),
                indent(&String::from_utf8_lossy(&out.stderr))
            );
        }
        if local {
            self.script_warnings(u, &bo);
        }
        let pkg_root = p.root();
        let rerun_changed: Vec<PathBuf> =
            bo.rerun_if_changed.iter().map(|f| if Path::new(f).is_absolute() { PathBuf::from(f) } else { pkg_root.join(f) }).collect();
        let rerun_env: Vec<(String, Option<String>)> = bo.rerun_if_env_changed.iter().map(|k| (k.clone(), env_of(k))).collect();
        let no_directives = bo.rerun_if_changed.is_empty() && bo.rerun_if_env_changed.is_empty();
        let od = out_dir.to_string_lossy().into_owned();
        let hermetic = bo.is_hermetic(&od, &pkg_root.to_string_lossy());
        finish(&mut done, bo, None);
        Fp {
            cmd_hash,
            started,
            rerun_changed,
            rerun_env: rerun_env.clone(),
            scan_pkg: if no_directives { Some(pkg_root.to_path_buf()) } else { None },
            outputs: vec![output_file.clone()],
            content_key: done.content_key.clone(),
            ..Default::default()
        }
        .save(&fpp);
        if cacheable && hermetic {
            self.cache.store(&done.key, &[], Some(&out_dir), Some(stdout.replace(&od, OUT_DIR_PLACEHOLDER)),
                rerun_env,
                (String::new(), 0),
                &|t: &str| self.pl.normalize(t),
            );
        }
        done.executed = true;
        self.counts.lock().unwrap().0 += 1;
        Ok(done)
    }

    /// Identity of a build-script run as its dependents see it. Only directives that reach
    /// rustc or other build scripts count, each kind in emitted order; debug lines and their
    /// interleaving do not (cc-rs prints from parallel compiles, in a different order each
    /// run). Files the script generates reach dependents' keys through their dep-info, but
    /// native libraries in OUT_DIR do not, so a non-registry script also contributes the inputs
    /// it declared: a rerun because a declared C file changed must not look like the previous
    /// run. A script that declares nothing contributes its OUT_DIR contents instead.
    /// Registry sources are immutable and already pinned by the key.
    fn run_identity(
        &self,
        key: &str,
        bo: &BuildOutput,
        registry: bool,
        pkg_root: &Path,
        out_dir: &Path,
        env_of: &dyn Fn(&str) -> Option<String>,
    ) -> String {
        let n = |s: &str| self.pl.normalize(s);
        let mut h = Hasher::new();
        h.str("sakofa-run-identity-v2").str(key);
        for (tag, list) in [("cfg", &bo.cfgs), ("check-cfg", &bo.check_cfgs), ("lib", &bo.link_libs), ("search", &bo.link_search)] {
            for s in list {
                h.str(tag).str(&n(s));
            }
        }
        for (tag, list) in [("env", &bo.envs), ("arg", &bo.link_args), ("meta", &bo.metadata)] {
            for (k, v) in list {
                h.str(tag).str(k).str(&n(v));
            }
        }
        // Declared inputs are sets: cc-rs prints them from parallel compiles, in any order.
        let mut env_keys: Vec<&String> = bo.rerun_if_env_changed.iter().collect();
        env_keys.sort();
        env_keys.dedup();
        let mut files: Vec<&String> = bo.rerun_if_changed.iter().collect();
        files.sort();
        files.dedup();
        for k in env_keys {
            h.str("rerun-env").str(k).str(env_of(k).as_deref().unwrap_or("\0unset"));
        }
        if !registry {
            if bo.rerun_if_changed.is_empty() && bo.rerun_if_env_changed.is_empty() {
                h.str("out-dir");
                self.hash_tree(&mut h, out_dir, out_dir);
            }
            for f in files {
                let p = if Path::new(f).is_absolute() { PathBuf::from(f) } else { pkg_root.join(f) };
                h.str("rerun-file").str(&n(&p.to_string_lossy()));
                self.hash_tree(&mut h, &p, &p);
            }
        }
        h.finish()
    }

    /// Hash a file, or a directory's files (relative names and contents, sorted).
    fn hash_tree(&self, h: &mut Hasher, root: &Path, p: &Path) {
        let Ok(md) = std::fs::metadata(p) else {
            h.str("\0missing");
            return;
        };
        if md.is_dir() {
            let mut entries: Vec<PathBuf> =
                std::fs::read_dir(p).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
            entries.sort();
            for e in entries {
                h.str(&e.strip_prefix(root).unwrap_or(&e).to_string_lossy());
                self.hash_tree(h, root, &e);
            }
        } else {
            h.str(self.cache.file_hash(p).as_deref().unwrap_or("\0unreadable"));
        }
    }

    fn script_warnings(&self, u: &Unit, bo: &BuildOutput) {
        let p = self.pl.pkg(u);
        for w in &bo.warnings {
            util::warn_line(&format!("{}@{}: {w}", p.name, p.version));
        }
    }
}

fn indent(s: &str) -> String {
    s.lines().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n")
}

#[derive(Default)]
struct RustcResult {
    success: bool,
    errors: usize,
    warnings: usize,
    rendered: String,
}

/// Convenience: run the whole graph.
pub fn build<'a>(ctx: &'a Ctx, pl: Planner<'a>) -> Result<(Engine<'a>, Outcome)> {
    let _ = ctx;
    // The prewarm child already holds the lock (taken in main before loading the graph).
    let _guard = if crate::prewarm::is_child() { None } else { crate::prewarm::lock(&pl.gdir) };
    // Background prewarms anywhere on this machine pause while a foreground build runs.
    let _fg = if crate::prewarm::is_child() { None } else { crate::prewarm::foreground() };
    let eng = Engine::new(pl)?;
    let out = eng.run()?;
    Ok((eng, out))
}
