//! Turning unit-graph units into concrete rustc / build-script invocations, mirroring
//! cargo's flag construction, plus the content-addressed unit key.

use crate::buildscript::BuildOutput;
use crate::cli::Opts;
use crate::graph::{Ctx, Package, Unit, UnitDep};
use crate::util::{self, Hasher};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// RUSTFLAGS as cargo reads them (CARGO_ENCODED_RUSTFLAGS wins).
pub fn rustflags() -> Vec<String> {
    if let Ok(enc) = std::env::var("CARGO_ENCODED_RUSTFLAGS") {
        return enc.split('\x1f').filter(|s| !s.is_empty()).map(String::from).collect();
    }
    std::env::var("RUSTFLAGS")
        .map(|s| s.split_whitespace().map(String::from).collect())
        .unwrap_or_default()
}

pub fn rustdocflags() -> Vec<String> {
    if let Ok(enc) = std::env::var("CARGO_ENCODED_RUSTDOCFLAGS") {
        return enc.split('\x1f').filter(|s| !s.is_empty()).map(String::from).collect();
    }
    std::env::var("RUSTDOCFLAGS")
        .map(|s| s.split_whitespace().map(String::from).collect())
        .unwrap_or_default()
}

/// A fully specified process invocation.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Inv {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
}

impl Inv {
    pub fn cmd_hash(&self) -> String {
        let mut h = Hasher::new();
        h.str(&self.program.to_string_lossy()).str(&self.cwd.to_string_lossy());
        for a in &self.args {
            h.str(a);
        }
        for (k, v) in &self.env {
            h.str(k).str(v);
        }
        h.finish()
    }
    pub fn display(&self) -> String {
        let mut s = String::new();
        for (k, v) in &self.env {
            if k.starts_with("CARGO_") || k == "OUT_DIR" {
                continue;
            }
            s.push_str(&format!("{k}={} ", util::shell_quote(v)));
        }
        s.push_str(&util::shell_quote(&self.program.to_string_lossy()));
        for a in &self.args {
            s.push(' ');
            s.push_str(&util::shell_quote(a));
        }
        s
    }
    pub fn command(&self) -> std::process::Command {
        let mut c = std::process::Command::new(&self.program);
        c.args(&self.args).current_dir(&self.cwd);
        for (k, v) in &self.env {
            c.env(k, v);
        }
        c
    }
}

/// What a finished unit makes available to its dependents.
#[derive(Clone, Default, Debug)]
pub struct Done {
    pub key: String,
    pub h16: String,
    pub rlib: Option<PathBuf>,
    pub rmeta: Option<PathBuf>,
    pub dylib: Option<PathBuf>,
    pub exe: Option<PathBuf>,
    pub build_output: Option<Arc<BuildOutput>>,
    pub out_dir: Option<PathBuf>,
    /// Rebuilt or re-run in this session (dependents must not be considered fresh).
    pub executed: bool,
    /// Identity of this unit's *output content*: the cache key for registry units, a hash of
    /// key + exact source-file hashes for local units. Dependents fold it into their own keys,
    /// so any upstream change invalidates everything downstream.
    pub content_key: String,
    /// Transitive native search paths from build scripts.
    pub native_dirs: Vec<String>,
}

pub struct Planner<'a> {
    pub ctx: &'a Ctx,
    pub opts: &'a Opts,
    pub pkgs: HashMap<&'a str, &'a Package>,
    pub members: HashSet<&'a str>,
    pub primary: HashSet<&'a str>,
    pub tdir: PathBuf,
    pub prof_dir: PathBuf,
    pub gdir: PathBuf,
    pub deps_dir: PathBuf,
    pub build_dir: PathBuf,
    pub rustflags: Vec<String>,
    pub cargo: PathBuf,
    pub jobs: usize,
    pub link_args: Vec<String>,
}

pub fn crate_name(name: &str) -> String {
    name.replace('-', "_")
}

impl<'a> Planner<'a> {
    pub fn new(ctx: &'a Ctx, opts: &'a Opts, jobs: usize, link_args: Vec<String>) -> Self {
        let pkgs = ctx.meta.packages.iter().map(|p| (p.id.as_str(), p)).collect();
        let members = ctx.meta.workspace_members.iter().map(|s| s.as_str()).collect();
        let primary = ctx.graph.roots.iter().map(|&r| ctx.graph.units[r].pkg_id.as_str()).collect();
        let tdir = ctx.meta.target_directory.clone();
        let prof_dir = tdir.join(&opts.profile_dir);
        let gdir = tdir.join("sakofa").join(&opts.profile_dir);
        Planner {
            ctx,
            opts,
            pkgs,
            members,
            primary,
            // Same layout as cargo (tests locate binaries via `deps/..`); file names carry
            // sakofa's own hashes so they never collide with cargo's.
            deps_dir: prof_dir.join("deps"),
            build_dir: prof_dir.join("build"),
            tdir,
            prof_dir,
            gdir,
            rustflags: rustflags(),
            cargo: crate::fallback::real_cargo(),
            jobs,
            link_args,
        }
    }

    pub fn unit(&self, i: usize) -> &'a Unit {
        &self.ctx.graph.units[i]
    }
    pub fn pkg(&self, u: &Unit) -> &'a Package {
        self.pkgs[u.pkg_id.as_str()]
    }
    /// Path packages (workspace members or path deps): mtime-based freshness, incremental, warnings.
    pub fn is_local(&self, u: &Unit) -> bool {
        self.pkg(u).source.is_none()
    }
    /// Immutable sources, safe to share by content key: registry packages (checksum verified by
    /// cargo) and git packages locked to a full commit hash (cargo checks out one directory per
    /// commit). A git source without a full commit hash is never shared.
    pub fn is_registry(&self, u: &Unit) -> bool {
        self.pkg(u).source.as_deref().map(is_immutable_source).unwrap_or(false)
    }

    pub fn is_custom_build(u: &Unit) -> bool {
        u.target.kind.iter().any(|k| k == "custom-build")
    }
    pub fn is_run(u: &Unit) -> bool {
        u.mode == "run-custom-build"
    }
    pub fn is_proc_macro(u: &Unit) -> bool {
        u.target.crate_types.iter().any(|c| c == "proc-macro")
    }
    pub fn is_lib(u: &Unit) -> bool {
        u.target.kind.iter().any(|k| matches!(k.as_str(), "lib" | "rlib" | "proc-macro" | "cdylib" | "staticlib"))
    }
    pub fn is_test_compile(u: &Unit) -> bool {
        u.mode == "test"
            || (u.mode == "check" && (u.profile.name == "test" || u.target.kind.iter().any(|k| k == "test" || k == "bench")))
    }
    /// Units whose rustc invocation links, so they need full `.rlib`s of dependencies.
    pub fn needs_link(u: &Unit) -> bool {
        if u.mode == "check" {
            return false;
        }
        u.mode == "test"
            || u.target.crate_types.iter().any(|c| matches!(c.as_str(), "bin" | "cdylib" | "staticlib" | "proc-macro" | "dylib"))
    }
    /// Can dependent `u` start once dependency `d` has emitted its metadata (pipelining)?
    pub fn meta_enough(u: &Unit, d: &Unit) -> bool {
        !Self::is_run(u)
            && !Self::needs_link(u)
            && !Self::is_run(d)
            && !Self::is_proc_macro(d)
            && !Self::is_custom_build(d)
            && Self::is_lib(d)
    }

    pub fn describe(u: &Unit) -> String {
        let kind = u.target.kind.first().map(|s| s.as_str()).unwrap_or("lib");
        let test = if Self::is_test_compile(u) { " test" } else { "" };
        match kind {
            "custom-build" => "build script".into(),
            "lib" | "rlib" | "proc-macro" | "cdylib" | "staticlib" => format!("lib{test}"),
            k => format!("{k} \"{}\"{test}", u.target.name),
        }
    }

    fn pkg_env(&self, p: &Package, env: &mut Vec<(String, String)>) {
        let (ver, pre) = match p.version.split_once('-') {
            Some((v, rest)) => (v.to_string(), rest.split('+').next().unwrap_or("").to_string()),
            None => (p.version.split('+').next().unwrap_or("").to_string(), String::new()),
        };
        let mut parts = ver.split('.');
        let mut push = |k: &str, v: String| env.push((k.to_string(), v));
        push("CARGO", self.cargo.to_string_lossy().into_owned());
        push("CARGO_MANIFEST_DIR", p.root().to_string_lossy().into_owned());
        push("CARGO_MANIFEST_PATH", p.manifest_path.to_string_lossy().into_owned());
        push("CARGO_PKG_VERSION", p.version.clone());
        push("CARGO_PKG_VERSION_MAJOR", parts.next().unwrap_or("0").into());
        push("CARGO_PKG_VERSION_MINOR", parts.next().unwrap_or("0").into());
        push("CARGO_PKG_VERSION_PATCH", parts.next().unwrap_or("0").into());
        push("CARGO_PKG_VERSION_PRE", pre);
        push("CARGO_PKG_NAME", p.name.clone());
        push("CARGO_PKG_AUTHORS", p.authors.join(":"));
        push("CARGO_PKG_DESCRIPTION", p.description.clone().unwrap_or_default());
        push("CARGO_PKG_HOMEPAGE", p.homepage.clone().unwrap_or_default());
        push("CARGO_PKG_REPOSITORY", p.repository.clone().unwrap_or_default());
        push("CARGO_PKG_LICENSE", p.license.clone().unwrap_or_default());
        push("CARGO_PKG_LICENSE_FILE", p.license_file.clone().unwrap_or_default());
        push("CARGO_PKG_RUST_VERSION", p.rust_version.clone().unwrap_or_default());
        push("CARGO_PKG_README", p.readme.clone().unwrap_or_default());
    }

    /// (source path argument, cwd) the way cargo computes them.
    fn path_args(&self, u: &Unit) -> (String, PathBuf) {
        let ws = &self.ctx.meta.workspace_root;
        if self.is_local(u) {
            if let Ok(rel) = u.target.src_path.strip_prefix(ws) {
                return (rel.to_string_lossy().into_owned(), ws.clone());
            }
        }
        (u.target.src_path.to_string_lossy().into_owned(), self.pkg(u).root().to_path_buf())
    }

    pub fn out_files(&self, u: &Unit, h16: &str) -> Done {
        let p = self.pkg(u);
        let c = crate_name(&u.target.name);
        let mut d = Done { h16: h16.to_string(), ..Default::default() };
        if Self::is_run(u) {
            d.out_dir = Some(self.build_dir.join(format!("{}-{h16}", p.name)).join("out"));
        } else if Self::is_custom_build(u) {
            d.exe = Some(self.build_dir.join(format!("{}-{h16}", p.name)).join(format!("build_script_build-{h16}")));
        } else if u.mode == "check" {
            d.rmeta = Some(self.deps_dir.join(format!("lib{c}-{h16}.rmeta")));
        } else if u.mode == "test" || !Self::is_lib(u) {
            d.exe = Some(self.deps_dir.join(format!("{c}-{h16}")));
        } else if Self::is_proc_macro(u) {
            d.dylib = Some(self.deps_dir.join(format!("lib{c}-{h16}.{}", self.dylib_ext())));
        } else {
            for ct in &u.target.crate_types {
                match ct.as_str() {
                    "lib" | "rlib" => {
                        d.rlib = Some(self.deps_dir.join(format!("lib{c}-{h16}.rlib")));
                        d.rmeta = Some(self.deps_dir.join(format!("lib{c}-{h16}.rmeta")));
                    }
                    "cdylib" => d.dylib = Some(self.deps_dir.join(format!("lib{c}-{h16}.{}", self.dylib_ext()))),
                    "staticlib" => d.exe = Some(self.deps_dir.join(format!("lib{c}-{h16}.a"))),
                    _ => {}
                }
            }
        }
        d
    }

    /// Dep-info path rustc writes for a compile unit.
    pub fn dep_info(&self, u: &Unit, done: &Done) -> PathBuf {
        let c = crate_name(&u.target.name);
        if Self::is_custom_build(u) {
            return done.exe.as_ref().unwrap().with_file_name(format!("build_script_build-{}.d", done.h16));
        }
        self.deps_dir.join(format!("{c}-{}.d", done.h16))
    }

    /// All files a compile unit produces (for caching / cleanup).
    pub fn all_outputs(&self, u: &Unit, done: &Done) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = [&done.rlib, &done.rmeta, &done.dylib, &done.exe].iter().filter_map(|x| (*x).clone()).collect();
        if !Self::is_run(u) {
            v.push(self.dep_info(u, done));
        }
        v
    }

    /// Normalize machine/project-specific prefixes so keys are portable.
    /// Replacements applied in order: target dir, workspace root, CARGO_HOME, HOME.
    fn roots(&self) -> Vec<(String, &'static str)> {
        let mut v = vec![
            (self.tdir.to_string_lossy().into_owned(), "@T@"),
            (self.ctx.meta.workspace_root.to_string_lossy().into_owned(), "@W@"),
            (util::cargo_home().to_string_lossy().into_owned(), "@H@"),
        ];
        let home = util::home().to_string_lossy().into_owned();
        if home.len() > 1 {
            v.push((home, "@~@"));
        }
        v
    }

    /// Strip machine/checkout-specific prefixes so keys and cached text are portable
    /// across projects, worktrees and machines.
    pub fn normalize(&self, s: &str) -> String {
        let mut out = s.to_string();
        for (from, to) in self.roots() {
            out = out.replace(&from, to);
        }
        out
    }

    pub fn denormalize(&self, s: &str) -> String {
        let mut out = s.to_string();
        for (from, to) in self.roots().into_iter().rev() {
            out = out.replace(to, &from);
        }
        out
    }

    pub fn key_of(&self, inv: &Inv, extra: &[&str]) -> String {
        let mut h = Hasher::new();
        h.str("sakofa-unit-v2").str(&self.ctx.rustc_vv).str(&self.normalize(&inv.program.to_string_lossy()));
        for a in &inv.args {
            h.str(&self.normalize(a));
        }
        for (k, v) in &inv.env {
            if matches!(k.as_str(), "NUM_JOBS" | "CARGO_MAKEFLAGS" | "MAKEFLAGS" | "MFLAGS") {
                continue;
            }
            h.str(k).str(&self.normalize(v));
        }
        for e in extra {
            h.str(&self.normalize(e));
        }
        h.finish()
    }

    /// Build the rustc invocation for a compile unit (mode build/check/test).
    /// Returns (invocation, done-with-output-paths).
    pub fn compile_inv(&self, idx: usize, deps: &[(&UnitDep, &Unit, &Done)]) -> (Inv, Done) {
        let u = self.unit(idx);
        let p = self.pkg(u);
        let local = self.is_local(u);
        let custom_build = Self::is_custom_build(u);
        let cname = if custom_build { "build_script_build".to_string() } else { crate_name(&u.target.name) };
        let (src, cwd) = self.path_args(u);
        let mut a: Vec<String> = vec!["--crate-name".into(), cname, format!("--edition={}", u.target.edition), src];
        a.push("--error-format=json".into());
        a.push(if util::shell().color {
            "--json=diagnostic-rendered-ansi,artifacts,future-incompat".into()
        } else {
            "--json=artifacts,future-incompat".into()
        });
        let test = Self::is_test_compile(u);
        let extra = self.ctx.extras.get(&u.pkg_id);
        let no_harness = test && extra.map(|e| e.no_harness.contains(&u.target.name)).unwrap_or(false);
        if no_harness {
            // cargo: `harness = false` tests are plain binaries compiled with `--cfg test`.
            a.push("--cfg".into());
            a.push("test".into());
        } else if test {
            a.push("--test".into());
        } else {
            for ct in &u.target.crate_types {
                a.push("--crate-type".into());
                a.push(ct.clone());
            }
        }
        let has_rlib = u.target.crate_types.iter().any(|c| c == "lib" || c == "rlib");
        if u.mode == "check" {
            a.push("--emit=dep-info,metadata".into());
        } else if has_rlib && !test {
            a.push("--emit=dep-info,metadata,link".into());
        } else {
            a.push("--emit=dep-info,link".into());
        }
        let prof = &u.profile;
        if u.mode != "check" {
            a.push("-C".into());
            a.push("embed-bitcode=no".into());
        }
        if prof.opt_level != "0" {
            a.push("-C".into());
            a.push(format!("opt-level={}", prof.opt_level));
        }
        if prof.panic == "abort" && !test {
            a.push("-C".into());
            a.push("panic=abort".into());
        }
        if let Some(d) = prof.debuginfo_arg() {
            a.push("-C".into());
            a.push(format!("debuginfo={d}"));
        }
        let split = prof.split_debuginfo.as_deref().or_else(|| {
            prof.debuginfo_arg().and_then(|_| crate::platform::default_split_debuginfo(&self.ctx.host))
        });
        if let Some(s) = split {
            a.push("-C".into());
            a.push(format!("split-debuginfo={s}"));
        }
        let opt0 = prof.opt_level == "0";
        if opt0 && !prof.debug_assertions {
            a.extend(["-C".into(), "debug-assertions=off".into()]);
        } else if !opt0 && prof.debug_assertions {
            a.extend(["-C".into(), "debug-assertions=on".into()]);
        }
        if prof.overflow_checks != prof.debug_assertions {
            a.extend(["-C".into(), format!("overflow-checks={}", if prof.overflow_checks { "on" } else { "off" })]);
        }
        if let Some(n) = prof.codegen_units {
            a.extend(["-C".into(), format!("codegen-units={n}")]);
        }
        if let Some(s) = prof.strip_arg() {
            a.extend(["-C".into(), format!("strip={s}")]);
        }
        if local {
            if let Some(ex) = extra {
                a.extend(ex.lint_flags.iter().cloned());
            }
        }
        let mut feats = u.features.clone();
        feats.sort();
        for f in &feats {
            a.push("--cfg".into());
            a.push(format!("feature=\"{f}\""));
        }
        if local {
            for c in extra.map(|e| e.lint_check_cfgs.as_slice()).unwrap_or(&[]) {
                a.extend(["--check-cfg".into(), c.clone()]);
            }
        }
        a.push("--check-cfg".into());
        a.push("cfg(docsrs,test)".into());
        let all: Vec<String> = p.features.keys().map(|f| format!("\"{f}\"")).collect();
        a.push("--check-cfg".into());
        a.push(format!("cfg(feature, values({}))", all.join(", ")));

        // Dependencies.
        let mut native: Vec<String> = vec![];
        let mut own_run: Option<&Done> = None;
        for (dep, du, dd) in deps {
            for n in &dd.native_dirs {
                if !native.contains(n) {
                    native.push(n.clone());
                }
            }
            if Self::is_run(du) {
                if du.pkg_id == u.pkg_id {
                    own_run = Some(dd);
                }
                continue;
            }
            if !Self::is_lib(du) || Self::is_custom_build(du) {
                continue;
            }
            let path = if Self::is_proc_macro(du) {
                dd.dylib.clone()
            } else if du.mode == "check" {
                dd.rmeta.clone()
            } else if Self::needs_link(u) {
                dd.rlib.clone()
            } else {
                dd.rmeta.clone().or(dd.rlib.clone())
            };
            if let Some(path) = path {
                a.push("--extern".into());
                let prefix = if dep.noprelude { "noprelude:" } else { "" };
                a.push(format!("{prefix}{}={}", dep.extern_crate_name, path.display()));
            }
        }
        if Self::is_proc_macro(u) {
            a.extend(["--extern".into(), "proc_macro".into()]);
        }
        if !local {
            a.extend(["--cap-lints".into(), "allow".into()]);
        }

        let mut env = vec![];
        self.pkg_env(p, &mut env);
        env.push(("CARGO_CRATE_NAME".into(), crate_name(&u.target.name)));
        if self.primary.contains(u.pkg_id.as_str()) && self.members.contains(u.pkg_id.as_str()) {
            env.push(("CARGO_PRIMARY_PACKAGE".into(), "1".into()));
        }
        let kind0 = u.target.kind.first().map(|s| s.as_str()).unwrap_or("");
        if kind0 == "bin" {
            env.push(("CARGO_BIN_NAME".into(), u.target.name.clone()));
        }
        if matches!(kind0, "test" | "bench") {
            for t in &p.targets {
                if t.kind.iter().any(|k| k == "bin") {
                    env.push((format!("CARGO_BIN_EXE_{}", t.name), self.prof_dir.join(&t.name).to_string_lossy().into_owned()));
                }
            }
            env.push(("CARGO_TARGET_TMPDIR".into(), self.tdir.join("tmp").to_string_lossy().into_owned()));
        }

        // Build script results for this package.
        if let Some(run) = own_run.filter(|_| !custom_build) {
            if let Some(od) = &run.out_dir {
                env.push(("OUT_DIR".into(), od.to_string_lossy().into_owned()));
            }
            if let Some(bo) = &run.build_output {
                for c in &bo.cfgs {
                    a.extend(["--cfg".into(), c.clone()]);
                }
                for c in &bo.check_cfgs {
                    a.extend(["--check-cfg".into(), c.clone()]);
                }
                for (k, v) in &bo.envs {
                    env.push((k.clone(), v.clone()));
                }
                for l in &bo.link_libs {
                    a.extend(["-l".into(), l.clone()]);
                }
                for (which, arg) in &bo.link_args {
                    if bo.link_arg_applies(which, u) {
                        a.extend(["-C".into(), format!("link-arg={arg}")]);
                    }
                }
            }
        }
        for n in &native {
            a.extend(["-L".into(), n.clone()]);
        }
        if Self::needs_link(u) {
            for la in &self.link_args {
                a.extend(["-C".into(), format!("link-arg={la}")]);
            }
        }
        a.extend(self.rustflags.iter().cloned());

        let inv0 = Inv { program: self.ctx.rustc.clone(), args: a, env, cwd };
        // Dependency *content* (not just their file names) is part of the key.
        let id = key_pkg_id(&u.pkg_id);
        let mut extras: Vec<&str> = vec![&id, &u.mode];
        extras.extend(deps.iter().map(|(_, _, dd)| dd.content_key.as_str()));
        let key = self.key_of(&inv0, &extras);
        // `-C metadata` and file names must not depend on dependency *content* (cargo's rule):
        // rustc keys incremental state by it, so an upstream edit would otherwise throw away the
        // incremental state of every crate downstream. Dependency content stays in `key`, which
        // the cache and the fingerprint check use.
        let h16 = self.key_of(&inv0, &[&key_pkg_id(&u.pkg_id), &u.mode, "sakofa-meta-v1"])[..16].to_string();
        let mut done = self.out_files(u, &h16);
        done.key = key;
        done.native_dirs = native;
        let mut inv = inv0;
        inv.args.extend(["-C".into(), format!("metadata={h16}"), "-C".into(), format!("extra-filename=-{h16}")]);
        let out_dir = if custom_build { done.exe.as_ref().unwrap().parent().unwrap().to_path_buf() } else { self.deps_dir.clone() };
        inv.args.extend(["--out-dir".into(), out_dir.to_string_lossy().into_owned()]);
        if prof.incremental && local {
            inv.args.extend(["-C".into(), format!("incremental={}", self.prof_dir.join("incremental").display())]);
        }
        inv.args.extend(["-L".into(), format!("dependency={}", self.deps_dir.display())]);
        (inv, done)
    }

    /// Invocation for running a build script (mode run-custom-build).
    pub fn run_inv(&self, idx: usize, deps: &[(&UnitDep, &Unit, &Done)]) -> (Inv, Done) {
        let u = self.unit(idx);
        let p = self.pkg(u);
        let mut exe = PathBuf::new();
        let mut env = vec![];
        self.pkg_env(p, &mut env);
        if let Some(l) = &p.links {
            env.push(("CARGO_MANIFEST_LINKS".into(), l.clone()));
        }
        let mut native = vec![];
        for (_, du, dd) in deps {
            if Self::is_custom_build(du) && !Self::is_run(du) {
                exe = dd.exe.clone().unwrap_or_default();
            }
            if Self::is_run(du) {
                let dp = self.pkg(du);
                if let (Some(links), Some(bo)) = (&dp.links, &dd.build_output) {
                    let l = links.to_uppercase().replace('-', "_");
                    for (k, v) in &bo.metadata {
                        env.push((format!("DEP_{l}_{}", k.to_uppercase().replace('-', "_")), v.clone()));
                    }
                }
                for n in &dd.native_dirs {
                    if !native.contains(n) {
                        native.push(n.clone());
                    }
                }
            }
        }
        env.push(("TARGET".into(), self.ctx.host.clone()));
        env.push(("HOST".into(), self.ctx.host.clone()));
        env.push(("NUM_JOBS".into(), self.jobs.to_string()));
        env.push(("OPT_LEVEL".into(), u.profile.opt_level.clone()));
        env.push(("DEBUG".into(), u.profile.debuginfo_arg().is_some().to_string()));
        env.push(("PROFILE".into(), if self.opts.release_like { "release" } else { "debug" }.into()));
        env.push(("RUSTC".into(), self.ctx.rustc.to_string_lossy().into_owned()));
        env.push(("RUSTDOC".into(), self.ctx.rustdoc.to_string_lossy().into_owned()));
        env.push(("CARGO_ENCODED_RUSTFLAGS".into(), self.rustflags.join("\x1f")));
        let mut cfg: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        for line in &self.ctx.cfgs {
            let (k, v) = match line.split_once('=') {
                Some((k, v)) => (k.to_string(), v.trim_matches('"').to_string()),
                None => (line.clone(), String::new()),
            };
            if k == "debug_assertions" || k == "feature" {
                continue;
            }
            let e = cfg.entry(k).or_default();
            if !v.is_empty() {
                e.push(v);
            }
        }
        for (k, v) in cfg {
            env.push((format!("CARGO_CFG_{}", k.to_uppercase()), v.join(",")));
        }
        if u.profile.debug_assertions {
            env.push(("CARGO_CFG_DEBUG_ASSERTIONS".into(), String::new()));
        }
        let mut feats = u.features.clone();
        feats.sort();
        for f in &feats {
            env.push((format!("CARGO_FEATURE_{}", f.to_uppercase().replace('-', "_")), "1".into()));
        }
        if !feats.is_empty() {
            env.push(("CARGO_CFG_FEATURE".into(), feats.join(",")));
        }
        let inv0 = Inv { program: exe, args: vec![], env, cwd: p.root().to_path_buf() };
        let id = key_pkg_id(&u.pkg_id);
        let mut extras: Vec<&str> = vec![&id, "run"];
        extras.extend(deps.iter().map(|(_, _, dd)| dd.content_key.as_str()));
        let key = self.key_of(&inv0, &extras);
        let h16 = key[..16].to_string();
        let mut done = self.out_files(u, &h16);
        done.key = key;
        done.native_dirs = native;
        let mut inv = inv0;
        inv.env.push(("OUT_DIR".into(), done.out_dir.as_ref().unwrap().to_string_lossy().into_owned()));
        (inv, done)
    }

    pub fn run_dir(&self, done: &Done) -> PathBuf {
        done.out_dir.as_ref().unwrap().parent().unwrap().to_path_buf()
    }

    /// Where cargo would place the user-visible artifact for a unit, if any.
    pub fn uplift_targets(&self, u: &Unit, done: &Done, is_root: bool) -> Vec<(PathBuf, PathBuf)> {
        let mut v = vec![];
        if u.mode != "build" || Self::is_custom_build(u) {
            return v;
        }
        let kind0 = u.target.kind.first().map(|s| s.as_str()).unwrap_or("");
        let c = crate_name(&u.target.name);
        match kind0 {
            "bin" => {
                if let Some(e) = &done.exe {
                    v.push((e.clone(), self.prof_dir.join(&u.target.name)));
                }
            }
            "example" if is_root => {
                if let Some(e) = &done.exe {
                    v.push((e.clone(), self.prof_dir.join("examples").join(&u.target.name)));
                }
            }
            _ if is_root && Self::is_lib(u) && !Self::is_proc_macro(u) => {
                if let Some(r) = &done.rlib {
                    v.push((r.clone(), self.prof_dir.join(format!("lib{c}.rlib"))));
                }
                if let Some(d) = &done.dylib {
                    v.push((d.clone(), self.prof_dir.join(format!("lib{c}.{}", self.dylib_ext()))));
                }
                if let Some(e) = &done.exe {
                    v.push((e.clone(), self.prof_dir.join(format!("lib{c}.a"))));
                }
            }
            _ => {}
        }
        v
    }

    pub fn dylib_ext(&self) -> &'static str {
        crate::platform::dylib_ext(&self.ctx.host)
    }

    pub fn is_root(&self, idx: usize) -> bool {
        self.ctx.graph.roots.contains(&idx)
    }

    pub fn ws_rel(&self, p: &Path) -> String {
        p.strip_prefix(&self.ctx.meta.workspace_root).unwrap_or(p).to_string_lossy().into_owned()
    }
}

/// See [`Planner::is_registry`].
/// A package id as it enters cache keys. cargo omits the name from a path package's id when
/// the directory is named like the package (`path+file:///w/rg#14.1.1` in `rg`, but
/// `path+file:///w/rg-2#ripgrep@14.1.1` in `rg-2`), so a checkout and its worktrees would never
/// share local crates. Keys always use the `#name@version` form.
pub fn key_pkg_id(id: &str) -> String {
    if let Some((url, frag)) = id.split_once('#') {
        if url.starts_with("path+") && !frag.contains('@') {
            let name = url.trim_end_matches('/').rsplit('/').next().unwrap_or("");
            return format!("{url}#{name}@{frag}");
        }
    }
    id.to_string()
}

pub fn is_immutable_source(s: &str) -> bool {
    if s.starts_with("registry+") || s.starts_with("sparse+") {
        return true;
    }
    if let Some(rest) = s.strip_prefix("git+") {
        if let Some((_, commit)) = rest.rsplit_once('#') {
            return commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit());
        }
    }
    false
}

#[cfg(test)]
mod source_tests {
    use super::is_immutable_source as imm;
    #[test]
    fn sources() {
        assert!(imm("registry+https://github.com/rust-lang/crates.io-index"));
        assert!(imm("sparse+https://index.crates.io/"));
        assert!(imm("git+https://github.com/a/b?rev=a728f7c#a728f7cb6826c1e167973b8fd71867ebb4cf39af"));
        assert!(!imm("git+https://github.com/a/b?branch=main"));
        assert!(!imm("git+https://github.com/a/b#a728f7c"));
        assert!(!imm("path+file:///x"));
    }

    #[test]
    fn path_ids_have_one_form() {
        use super::key_pkg_id as k;
        assert_eq!(k("path+file:///w/difftastic#0.73.0"), "path+file:///w/difftastic#difftastic@0.73.0");
        assert_eq!(k("path+file:///w/dt2#difftastic@0.73.0"), "path+file:///w/dt2#difftastic@0.73.0");
        let reg = "registry+https://github.com/rust-lang/crates.io-index#serde@1.0.0";
        assert_eq!(k(reg), reg);
    }
}
