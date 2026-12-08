//! Preflight classifier: an allowlist of configurations sakofa reproduces exactly.
//! Anything else returns `Err(reason)` and the whole command goes to real cargo.

use crate::cli::Opts;
use crate::graph::Ctx;
use std::path::Path;

/// Checks that need no cargo invocation: environment + config files.
pub fn check_env(cwd: &Path) -> Result<(), String> {
    for (k, _) in std::env::vars() {
        let bad = matches!(
            k.as_str(),
            // CARGO_INCREMENTAL is allowed: cargo applies it to the unit graph's profiles.
            "RUSTC_WRAPPER" | "RUSTC_WORKSPACE_WRAPPER" | "CARGO_BUILD_RUSTC_WRAPPER"
                | "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER" | "CARGO_BUILD_TARGET" | "CARGO_BUILD_RUSTFLAGS"
                | "CARGO_BUILD_JOBS" | "CARGO_BUILD_RUSTC" | "CARGO_BUILD_RUSTDOC" | "CARGO_BUILD_RUSTDOCFLAGS"
                | "CARGO_UNSTABLE_BUILD_STD" | "CARGO_LOG"
        ) || k.starts_with("CARGO_TARGET_") && k != "CARGO_TARGET_DIR"
            || k.starts_with("CARGO_ENV_")
            || k.starts_with("CARGO_UNSTABLE_");
        if bad {
            return Err(format!("environment variable {k} is set"));
        }
    }
    for f in crate::graph::config_files(cwd) {
        check_config(&f)?;
    }
    Ok(())
}

/// Allowed cargo config tables. Profiles and patches are reflected in the unit graph;
/// registry/source/net settings only affect fetching, which cargo itself performs.
const ALLOWED_TABLES: &[&str] =
    &["alias", "cargo-new", "sakofa", "http", "net", "patch", "profile", "registries", "registry", "source", "term", "credential-alias", "install", "resolver"];
const ALLOWED_BUILD_KEYS: &[&str] = &["target-dir", "build-dir"];

fn check_config(path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let mut table = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            let name = line.trim_start_matches('[').trim_end_matches(']').trim();
            table = name.split('.').next().unwrap_or("").trim_matches('"').to_string();
            if table == "build" || table == "target" {
                // [target.*] tables are evaluated against the host in `check_ctx`.
                continue;
            }
            if !ALLOWED_TABLES.contains(&table.as_str()) {
                return Err(format!("config table [{name}] in {}", path.display()));
            }
            continue;
        }
        let Some((key, _)) = line.split_once('=') else { continue };
        let key = key.trim().trim_matches('"');
        let (tbl, k) = if table.is_empty() {
            let mut it = key.splitn(2, '.');
            (it.next().unwrap_or("").to_string(), it.next().unwrap_or("").to_string())
        } else {
            (table.clone(), key.to_string())
        };
        if tbl == "target" {
            continue;
        }
        if tbl == "build" {
            if !ALLOWED_BUILD_KEYS.contains(&k.as_str()) {
                return Err(format!("config key build.{k} in {}", path.display()));
            }
        } else if !ALLOWED_TABLES.contains(&tbl.as_str()) && !tbl.is_empty() && table.is_empty() {
            return Err(format!("config key {key} in {}", path.display()));
        }
    }
    Ok(())
}

/// Checks on the resolved graph and local manifests.
pub fn check_ctx(ctx: &Ctx, _opts: &Opts, cwd: &Path) -> Result<(), String> {
    // [target.<triple>] / [target.'cfg(..)'] config tables that apply to the host are not supported;
    // ones for other platforms (very common: Windows/macOS rustflags) are irrelevant.
    let cfgs = crate::manifest::cfg_map(&ctx.cfgs);
    for f in crate::graph::config_files(cwd) {
        let text = std::fs::read_to_string(&f).map_err(|e| e.to_string())?;
        let v: toml::Value = text.parse().map_err(|e| format!("parsing {}: {e}", f.display()))?;
        if let Some(toml::Value::Table(t)) = v.get("target") {
            for key in t.keys() {
                let applies = if key.starts_with("cfg(") {
                    crate::manifest::eval_cfg(key, &cfgs).ok_or_else(|| format!("cannot evaluate [target.'{key}']"))?
                } else {
                    key == &ctx.host
                };
                if applies {
                    return Err(format!("config [target.{key}] applies to this host ({})", f.display()));
                }
            }
        }
    }
    if ctx.graph.version != 1 {
        return Err(format!("unit graph version {}", ctx.graph.version));
    }
    for p in &ctx.meta.packages {
        if p.source.is_some() {
            continue;
        }
        let text = std::fs::read_to_string(&p.manifest_path).map_err(|e| e.to_string())?;
        // Manifest features whose effect is not visible in the unit graph.
        for needle in ["trim-paths", "cargo-features", "rustflags"] {
            if text.contains(needle) {
                return Err(format!("`{needle}` in {}", p.manifest_path.display()));
            }
        }
    }
    for u in &ctx.graph.units {
        if u.platform.is_some() {
            return Err("cross-compilation".into());
        }
        if !matches!(u.profile.lto.as_str(), "false" | "off") {
            return Err(format!("lto={}", u.profile.lto));
        }
        if u.profile.codegen_backend.is_some() {
            return Err("custom codegen backend".into());
        }
        if u.profile.rpath {
            return Err("rpath".into());
        }
        if !matches!(u.mode.as_str(), "build" | "check" | "run-custom-build" | "test" | "doctest") {
            return Err(format!("unit mode {}", u.mode));
        }
        for ct in &u.target.crate_types {
            if !matches!(ct.as_str(), "lib" | "rlib" | "bin" | "proc-macro" | "cdylib" | "staticlib") {
                return Err(format!("crate type {ct}"));
            }
        }
        if !matches!(u.profile.panic.as_str(), "unwind" | "abort") {
            return Err(format!("panic={}", u.profile.panic));
        }
    }
    Ok(())
}
