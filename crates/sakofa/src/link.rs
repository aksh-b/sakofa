//! Fast-linker selection. A linker is only used after a probe proves it links and runs a
//! binary with this exact toolchain; otherwise rustc's default linker is kept.

use crate::graph::Ctx;
use crate::util::{self, Hasher};
use std::path::Path;
use std::process::{Command, Stdio};

const CANDIDATES: &[(&str, &[&str])] = &[("wild", &["-fuse-ld=wild"]), ("mold", &["-fuse-ld=mold"])];

/// Extra `-C link-arg=` values for linking units.
pub fn link_args(ctx: &Ctx) -> Vec<String> {
    match std::env::var("SAKOFA_LINKER").as_deref() {
        Ok("default") | Ok("off") | Ok("0") => return vec![],
        _ => {}
    }
    let mut h = Hasher::new();
    h.str(&ctx.rustc_vv).str(&std::env::var("PATH").unwrap_or_default());
    let key = h.finish();
    let cache = util::cache_dir().join("linker").join(&key[..16]);
    if let Ok(s) = std::fs::read_to_string(&cache) {
        return s.lines().filter(|l| !l.is_empty()).map(String::from).collect();
    }
    let chosen = probe(ctx).unwrap_or_default();
    let _ = std::fs::create_dir_all(cache.parent().unwrap());
    let _ = std::fs::write(&cache, chosen.join("\n"));
    if !chosen.is_empty() {
        util::log(&format!("linker probe selected {chosen:?}"));
    }
    chosen
}

fn in_path(bin: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
        .unwrap_or(false)
}

fn probe(ctx: &Ctx) -> Option<Vec<String>> {
    let dir = util::cache_dir().join("tmp").join(format!("linkprobe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    let src = dir.join("p.rs");
    std::fs::write(&src, "fn main() { println!(\"sakofa-link-ok\"); }\n").ok()?;
    let mut found = None;
    for (bin, args) in CANDIDATES {
        if !in_path(bin) {
            continue;
        }
        if try_link(ctx, &dir, &src, args) {
            found = Some(args.iter().map(|s| s.to_string()).collect());
            break;
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    found
}

fn try_link(ctx: &Ctx, dir: &Path, src: &Path, args: &[&str]) -> bool {
    let out = dir.join("p");
    let mut cmd = Command::new(&ctx.rustc);
    cmd.arg(src).arg("-o").arg(&out);
    for a in args {
        cmd.arg("-C").arg(format!("link-arg={a}"));
    }
    let ok = cmd.stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
    ok && Command::new(&out).output().map(|o| o.status.success() && o.stdout == b"sakofa-link-ok\n").unwrap_or(false)
}
