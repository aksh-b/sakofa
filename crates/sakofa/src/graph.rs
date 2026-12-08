//! Obtaining cargo's exact unit graph + package metadata, and caching it so that
//! no-op builds never have to spawn cargo.
//!
//! Resolution, feature unification and profile computation are delegated to cargo
//! (`--unit-graph`), which guarantees sakofa compiles exactly the units cargo would.

use crate::cli::Opts;
use crate::fallback::real_cargo;
use crate::util::{self, Hasher};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const SAKOFA_GRAPH_VERSION: &str = "sakofa-graph-5";

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct UnitGraph {
    pub version: u32,
    pub units: Vec<Unit>,
    pub roots: Vec<usize>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Unit {
    pub pkg_id: String,
    pub target: Target,
    pub profile: Profile,
    pub platform: Option<String>,
    pub mode: String,
    pub features: Vec<String>,
    pub dependencies: Vec<UnitDep>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Target {
    pub kind: Vec<String>,
    pub crate_types: Vec<String>,
    pub name: String,
    pub src_path: PathBuf,
    pub edition: String,
    #[serde(default)]
    pub doctest: bool,
    #[serde(default)]
    pub test: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Profile {
    pub name: String,
    pub opt_level: String,
    pub lto: String,
    pub codegen_backend: Option<String>,
    pub codegen_units: Option<u32>,
    pub debuginfo: Option<serde_json::Value>,
    pub split_debuginfo: Option<String>,
    pub debug_assertions: bool,
    pub overflow_checks: bool,
    pub rpath: bool,
    pub incremental: bool,
    pub panic: String,
    pub strip: serde_json::Value,
}

impl Profile {
    /// Debuginfo level as rustc expects it, or None when off.
    pub fn debuginfo_arg(&self) -> Option<String> {
        match &self.debuginfo {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::Number(n)) if n.as_u64() == Some(0) => None,
            Some(serde_json::Value::Number(n)) => Some(n.to_string()),
            Some(serde_json::Value::String(s)) if s == "none" || s == "0" => None,
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            Some(other) => Some(other.to_string()),
        }
    }
    /// `-C strip=` value if cargo resolved one.
    pub fn strip_arg(&self) -> Option<String> {
        fn find_named(v: &serde_json::Value) -> Option<String> {
            match v {
                serde_json::Value::Object(m) => {
                    if let Some(serde_json::Value::String(s)) = m.get("Named") {
                        return Some(s.clone());
                    }
                    m.values().find_map(find_named)
                }
                _ => None,
            }
        }
        find_named(&self.strip)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct UnitDep {
    pub index: usize,
    pub extern_crate_name: String,
    #[serde(default)]
    pub public: bool,
    #[serde(default)]
    pub noprelude: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Metadata {
    pub packages: Vec<Package>,
    pub workspace_members: Vec<String>,
    pub workspace_root: PathBuf,
    pub target_directory: PathBuf,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Package {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub authors: Vec<String>,
    pub description: Option<String>,
    pub homepage: Option<String>,
    pub repository: Option<String>,
    pub license: Option<String>,
    pub license_file: Option<String>,
    pub readme: Option<String>,
    pub rust_version: Option<String>,
    pub manifest_path: PathBuf,
    pub links: Option<String>,
    #[serde(default)]
    pub features: BTreeMap<String, serde_json::Value>,
    pub source: Option<String>,
    #[serde(default)]
    pub targets: Vec<MetaTarget>,
    pub default_run: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MetaTarget {
    pub name: String,
    pub kind: Vec<String>,
}

impl Package {
    pub fn root(&self) -> &Path {
        self.manifest_path.parent().unwrap_or(Path::new("/"))
    }
}

/// Everything needed to plan a build, cacheable across invocations.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Ctx {
    pub graph: UnitGraph,
    pub meta: Metadata,
    pub rustc: PathBuf,
    pub rustdoc: PathBuf,
    pub sysroot: PathBuf,
    pub rustc_vv: String,
    pub host: String,
    pub cfgs: Vec<String>,
    /// Non-empty => this configuration must be delegated to cargo.
    pub unsupported: Option<String>,
    /// Lints / harness info for local packages, keyed by package id.
    #[serde(default)]
    pub extras: std::collections::HashMap<String, crate::manifest::PkgExtra>,
    /// stderr cargo produced while computing the graph (Locking/Downloaded lines).
    #[serde(skip)]
    pub cargo_stderr: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
struct CacheEntry {
    version: String,
    watched: Vec<Watched>,
    ctx: Ctx,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
enum Watched {
    File { path: PathBuf, hash: String },
    Absent { path: PathBuf },
    Dir { path: PathBuf, mtime: u128 },
    Mtime { path: PathBuf, mtime: u128 },
}

fn watch_file(p: &Path) -> Watched {
    match util::hash_file(p) {
        Ok(hash) => Watched::File { path: p.to_path_buf(), hash },
        Err(_) => Watched::Absent { path: p.to_path_buf() },
    }
}

fn watch_dir(p: &Path) -> Watched {
    match util::mtime_ns(p) {
        Some(mtime) if p.is_dir() => Watched::Dir { path: p.to_path_buf(), mtime },
        _ => Watched::Absent { path: p.to_path_buf() },
    }
}

fn still_valid(w: &Watched) -> bool {
    match w {
        Watched::File { path, hash } => util::hash_file(path).map(|h| &h == hash).unwrap_or(false),
        Watched::Absent { path } => !path.exists(),
        Watched::Dir { path, mtime } => path.is_dir() && util::mtime_ns(path) == Some(*mtime),
        Watched::Mtime { path, mtime } => util::mtime_ns(path) == Some(*mtime),
    }
}

/// Env vars that can influence cargo's resolution/profile computation or rustc selection.
fn relevant_env() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| {
            (k.starts_with("CARGO_") && k != "CARGO_MAKEFLAGS")
                || k.starts_with("RUSTUP_")
                || matches!(
                    k.as_str(),
                    "RUSTFLAGS" | "RUSTDOCFLAGS" | "RUSTC" | "RUSTDOC" | "RUSTC_BOOTSTRAP" | "PATH" | "HOME"
                )
        })
        .collect();
    v.sort();
    v
}

fn ancestors_files(start: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for dir in start.ancestors() {
        out.push(dir.join(".cargo").join("config.toml"));
        out.push(dir.join(".cargo").join("config"));
        out.push(dir.join("rust-toolchain.toml"));
        out.push(dir.join("rust-toolchain"));
    }
    let ch = util::cargo_home();
    out.push(ch.join("config.toml"));
    out.push(ch.join("config"));
    out
}

/// Existing cargo config files that apply to `cwd`.
pub fn config_files(cwd: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for dir in cwd.ancestors() {
        out.push(dir.join(".cargo").join("config.toml"));
        out.push(dir.join(".cargo").join("config"));
    }
    let ch = util::cargo_home();
    out.push(ch.join("config.toml"));
    out.push(ch.join("config"));
    out.dedup();
    out.into_iter().filter(|p| p.is_file()).collect()
}

pub fn load(opts: &Opts) -> Result<Ctx> {
    let cwd = std::env::current_dir()?;
    let mut h = Hasher::new();
    h.str(SAKOFA_GRAPH_VERSION).str(&cwd.to_string_lossy()).str(opts.cmd.graph_cmd());
    for a in &opts.forward {
        h.str(a);
    }
    for (k, v) in relevant_env() {
        h.str(&k).str(&v);
    }
    let key = h.finish();
    let path = util::cache_dir().join("graphs").join(format!("{key}.json"));

    if !util::env_flag("SAKOFA_NO_GRAPH_CACHE") {
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(entry) = serde_json::from_slice::<CacheEntry>(&bytes) {
                if entry.version == SAKOFA_GRAPH_VERSION && entry.watched.iter().all(still_valid) {
                    util::log("unit graph: cache hit");
                    return Ok(entry.ctx);
                }
            }
        }
    }
    util::log("unit graph: computing via cargo");

    // Watch-list snapshot is taken *before* running cargo so concurrent edits invalidate.
    let mut pre_watch: Vec<Watched> = ancestors_files(&cwd).iter().map(|p| watch_file(p)).collect();
    let rustup_settings = util::home().join(".rustup").join("settings.toml");
    pre_watch.push(watch_file(&rustup_settings));

    let ctx = compute(opts, &cwd)?;

    let mut watched = pre_watch;
    let ws = &ctx.meta.workspace_root;
    watched.push(watch_file(&ws.join("Cargo.lock")));
    for p in &ctx.meta.packages {
        if p.source.is_none() {
            watched.push(watch_file(&p.manifest_path));
            let root = p.root();
            for d in ["", "src", "src/bin", "tests", "examples", "benches"] {
                watched.push(watch_dir(&if d.is_empty() { root.to_path_buf() } else { root.join(d) }));
            }
        }
    }
    // Toolchain updates replace the rustc binary; its mtime is a cheap change detector.
    if let Some(mtime) = util::mtime_ns(&ctx.rustc) {
        watched.push(Watched::Mtime { path: ctx.rustc.clone(), mtime });
    }

    let entry = CacheEntry { version: SAKOFA_GRAPH_VERSION.into(), watched, ctx };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    if std::fs::write(&tmp, serde_json::to_vec(&entry)?).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
    Ok(entry.ctx)
}

fn compute(opts: &Opts, cwd: &Path) -> Result<Ctx> {
    let cargo = real_cargo();
    // 1. unit graph (this also resolves + downloads, exactly like cargo would).
    let out = Command::new(&cargo)
        .arg(opts.cmd.graph_cmd())
        .args(&opts.forward)
        .args(["--unit-graph", "-Z", "unstable-options"])
        .env("RUSTC_BOOTSTRAP", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .context("running cargo --unit-graph")?;
    if !out.status.success() {
        bail!("cargo --unit-graph failed");
    }
    let mut graph: UnitGraph = serde_json::from_slice(&out.stdout).context("parsing unit graph")?;
    let cargo_stderr = out.stderr;

    // 2. metadata, restricted to the host platform: step 1 only downloaded host deps, and
    //    unfiltered metadata would want e.g. Windows-only crates too.
    let host_vv = run_capture(&std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into()), &["-vV"], cwd)?;
    let host = host_vv.lines().find_map(|l| l.strip_prefix("host: ")).unwrap_or("").trim().to_string();
    let mout = Command::new(&cargo)
        .args(["metadata", "--format-version", "1", "--filter-platform", &host])
        .args(&opts.meta_forward)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .context("running cargo metadata")?;
    if !mout.status.success() {
        bail!("cargo metadata failed");
    }
    let meta: Metadata = serde_json::from_slice(&mout.stdout).context("parsing metadata")?;
    normalize_pkg_ids(&mut graph, &meta)?;

    // 3. toolchain facts. Resolve the real rustc behind the rustup proxy once.
    let rustc_cmd = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let sysroot = run_capture(&rustc_cmd, &["--print", "sysroot"], cwd)?;
    let sysroot = PathBuf::from(sysroot.trim());
    let mut rustc = PathBuf::from(&rustc_cmd);
    if std::env::var_os("RUSTC").is_none() && sysroot.join("bin/rustc").exists() {
        rustc = sysroot.join("bin/rustc");
    }
    let rustdoc = match std::env::var_os("RUSTDOC") {
        Some(p) => PathBuf::from(p),
        None if sysroot.join("bin/rustdoc").exists() => sysroot.join("bin/rustdoc"),
        None => PathBuf::from("rustdoc"),
    };
    let rustc_vv = run_capture(rustc.to_str().unwrap(), &["-vV"], cwd)?;
    let host = rustc_vv
        .lines()
        .find_map(|l| l.strip_prefix("host: "))
        .ok_or_else(|| anyhow!("no host in rustc -vV"))?
        .trim()
        .to_string();
    let mut cfg_args = vec!["--print".to_string(), "cfg".to_string()];
    cfg_args.extend(crate::plan::rustflags());
    let cfg_refs: Vec<&str> = cfg_args.iter().map(|s| s.as_str()).collect();
    let cfgs = run_capture(rustc.to_str().unwrap(), &cfg_refs, cwd)?.lines().map(String::from).collect();

    let mut ctx = Ctx {
        graph,
        meta,
        rustc,
        rustdoc,
        sysroot,
        rustc_vv,
        host,
        cfgs,
        unsupported: None,
        extras: Default::default(),
        cargo_stderr,
    };
    let local: Vec<(String, &Path)> =
        ctx.meta.packages.iter().filter(|p| p.source.is_none()).map(|p| (p.id.clone(), p.manifest_path.as_path())).collect();
    match crate::manifest::extras(&ctx.meta.workspace_root.join("Cargo.toml"), &local) {
        Ok(x) => ctx.extras = x,
        Err(e) => ctx.unsupported = Some(e),
    }
    if ctx.unsupported.is_none() {
        ctx.unsupported = crate::preflight::check_ctx(&ctx, opts, cwd).err();
    }
    Ok(ctx)
}

fn run_capture(prog: &str, args: &[&str], cwd: &Path) -> Result<String> {
    let out = Command::new(prog).args(args).current_dir(cwd).stderr(Stdio::null()).output()?;
    if !out.status.success() {
        bail!("`{prog} {}` failed", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Older cargo (< 1.77, e.g. pinned by rust-toolchain.toml) prints unit-graph ids as
/// `name ver (source)` while metadata uses package-id specs. Map every unit to its metadata id;
/// anything unmatched or ambiguous is an error, which delegates the build to cargo.
fn normalize_pkg_ids(graph: &mut UnitGraph, meta: &Metadata) -> Result<()> {
    let ids: std::collections::HashSet<&str> = meta.packages.iter().map(|p| p.id.as_str()).collect();
    for u in &mut graph.units {
        if ids.contains(u.pkg_id.as_str()) {
            continue;
        }
        let parsed = u.pkg_id.split_once(" (").and_then(|(nv, src)| {
            let (name, ver) = nv.split_once(' ')?;
            Some((name.to_string(), ver.to_string(), src.strip_suffix(')')?.to_string()))
        });
        let Some((name, ver, src)) = parsed else { bail!("unknown package id {}", u.pkg_id) };
        let found: Vec<&Package> = meta
            .packages
            .iter()
            .filter(|p| p.name == name && p.version == ver)
            .filter(|p| match &p.source {
                Some(s) => *s == src,
                None => src.starts_with("path+"),
            })
            .collect();
        match found.as_slice() {
            [p] => u.pkg_id = p.id.clone(),
            _ => bail!("cannot map package id {}", u.pkg_id),
        }
    }
    Ok(())
}
