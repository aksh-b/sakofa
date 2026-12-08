//! Parsing build-script (`build.rs`) output, cargo-compatible.

use crate::graph::Unit;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct BuildOutput {
    pub cfgs: Vec<String>,
    pub check_cfgs: Vec<String>,
    pub envs: Vec<(String, String)>,
    pub link_libs: Vec<String>,
    pub link_search: Vec<String>,
    /// (which targets: "all" | "bins" | "bin=NAME" | "tests" | "examples" | "benches" | "cdylib", arg)
    pub link_args: Vec<(String, String)>,
    pub metadata: Vec<(String, String)>,
    pub rerun_if_changed: Vec<String>,
    pub rerun_if_env_changed: Vec<String>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

impl BuildOutput {
    pub fn parse(stdout: &str) -> BuildOutput {
        let mut o = BuildOutput::default();
        for line in stdout.lines() {
            let (new_syntax, rest) = if let Some(r) = line.strip_prefix("cargo::") {
                (true, r)
            } else if let Some(r) = line.strip_prefix("cargo:") {
                (false, r)
            } else {
                continue;
            };
            let Some((key, value)) = rest.split_once('=') else { continue };
            let value = value.trim_end_matches('\r').to_string();
            match key {
                "rustc-flags" => {
                    let mut it = value.split_whitespace().peekable();
                    while let Some(tok) = it.next() {
                        let (flag, val) = if tok == "-l" || tok == "-L" {
                            (tok.to_string(), it.next().unwrap_or("").to_string())
                        } else if tok.len() > 2 {
                            (tok[..2].to_string(), tok[2..].to_string())
                        } else {
                            continue;
                        };
                        if flag == "-l" {
                            o.link_libs.push(val);
                        } else if flag == "-L" {
                            o.link_search.push(val);
                        }
                    }
                }
                "rustc-link-lib" => o.link_libs.push(value),
                "rustc-link-search" => o.link_search.push(value),
                "rustc-link-arg" => o.link_args.push(("all".into(), value)),
                "rustc-link-arg-bins" => o.link_args.push(("bins".into(), value)),
                "rustc-link-arg-tests" => o.link_args.push(("tests".into(), value)),
                "rustc-link-arg-examples" => o.link_args.push(("examples".into(), value)),
                "rustc-link-arg-benches" => o.link_args.push(("benches".into(), value)),
                "rustc-cdylib-link-arg" => o.link_args.push(("cdylib".into(), value)),
                "rustc-link-arg-bin" => {
                    if let Some((bin, arg)) = value.split_once('=') {
                        o.link_args.push((format!("bin={bin}"), arg.to_string()));
                    }
                }
                "rustc-cfg" => o.cfgs.push(value),
                "rustc-check-cfg" => o.check_cfgs.push(value),
                "rustc-env" => {
                    if let Some((k, v)) = value.split_once('=') {
                        o.envs.push((k.to_string(), v.to_string()));
                    }
                }
                "warning" => o.warnings.push(value),
                "error" => o.errors.push(value),
                "rerun-if-changed" => o.rerun_if_changed.push(value),
                "rerun-if-env-changed" => o.rerun_if_env_changed.push(value),
                "metadata" if new_syntax => {
                    if let Some((k, v)) = value.split_once('=') {
                        o.metadata.push((k.to_string(), v.to_string()));
                    }
                }
                _ if !new_syntax => o.metadata.push((key.to_string(), value)),
                _ => {}
            }
        }
        // `-L` values may carry a kind prefix (native=, dependency=, all=, ...); keep as-is for rustc.
        o
    }

    pub fn link_arg_applies(&self, which: &str, u: &Unit) -> bool {
        let kind = u.target.kind.first().map(|s| s.as_str()).unwrap_or("");
        let is_cdylib = u.target.crate_types.iter().any(|c| c == "cdylib");
        let linkable = matches!(kind, "bin" | "test" | "bench" | "example") || is_cdylib || u.mode == "test";
        match which {
            "all" => linkable,
            "bins" => kind == "bin" && u.mode != "test",
            "tests" => kind == "test" || u.mode == "test",
            "examples" => kind == "example",
            "benches" => kind == "bench",
            "cdylib" => is_cdylib,
            w => w.strip_prefix("bin=").map(|b| kind == "bin" && u.target.name == b).unwrap_or(false),
        }
    }

    /// Search paths that point outside OUT_DIR and the package itself mean the script probed
    /// the host system; such results are never shared through the cache.
    pub fn is_hermetic(&self, out_dir: &str, pkg_root: &str) -> bool {
        let inside = |p: &str| {
            let p = p.split_once('=').map(|(_, v)| v).unwrap_or(p);
            p.starts_with(out_dir) || p.starts_with(pkg_root)
        };
        let has_directives = !self.rerun_if_changed.is_empty() || !self.rerun_if_env_changed.is_empty();
        has_directives
            && self.errors.is_empty()
            && self.link_search.iter().all(|p| inside(p))
            && self.rerun_if_changed.iter().all(|p| !p.starts_with('/') || p.starts_with(pkg_root) || p.starts_with(out_dir))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_old_and_new_syntax() {
        let o = BuildOutput::parse(
            "cargo:rustc-cfg=foo\ncargo::rustc-check-cfg=cfg(foo)\ncargo:include=/x\ncargo::metadata=root=/y\n\
             cargo:rustc-flags=-l z -L/opt\ncargo:rerun-if-changed=build.rs\ncargo::rustc-link-arg-bin=a=-s\nnoise\n",
        );
        assert_eq!(o.cfgs, ["foo"]);
        assert_eq!(o.check_cfgs, ["cfg(foo)"]);
        assert_eq!(o.metadata, [("include".to_string(), "/x".to_string()), ("root".to_string(), "/y".to_string())]);
        assert_eq!(o.link_libs, ["z"]);
        assert_eq!(o.link_search, ["/opt"]);
        assert_eq!(o.rerun_if_changed, ["build.rs"]);
        assert_eq!(o.link_args, [("bin=a".to_string(), "-s".to_string())]);
    }

    #[test]
    fn hermetic_rules() {
        let mut o = BuildOutput::parse("cargo:rerun-if-changed=build.rs\ncargo:rustc-link-search=native=/t/out\n");
        assert!(o.is_hermetic("/t/out", "/pkg"));
        o.link_search.push("native=/usr/lib".into());
        assert!(!o.is_hermetic("/t/out", "/pkg"));
        assert!(!BuildOutput::parse("").is_hermetic("/t/out", "/pkg"));
    }
}
