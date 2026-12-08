//! Manifest facts that cargo's unit graph does not expose: `[lints]` (with workspace
//! inheritance) and `harness = false` targets. Plus `cfg(...)` evaluation for config tables.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use toml::Value;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct PkgExtra {
    /// rustc lint flags in cargo's order, e.g. `--forbid=unsafe_code`.
    pub lint_flags: Vec<String>,
    /// `--check-cfg` values from `lints.rust.unexpected_cfgs.check-cfg`.
    pub lint_check_cfgs: Vec<String>,
    /// Target names declared with `harness = false`.
    pub no_harness: Vec<String>,
}

fn read(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    text.parse::<Value>().map_err(|e| format!("parsing {}: {e}", path.display()))
}

/// Compute extras for every local package. `ws_manifest` supplies `[workspace.lints]`.
pub fn extras(ws_manifest: &Path, pkgs: &[(String, &Path)]) -> Result<HashMap<String, PkgExtra>, String> {
    let ws = read(ws_manifest).ok();
    let ws_lints = ws.as_ref().and_then(|w| w.get("workspace")).and_then(|w| w.get("lints")).cloned();
    let mut out = HashMap::new();
    for (id, manifest) in pkgs {
        let m = read(manifest)?;
        let mut ex = PkgExtra::default();
        let lints = match m.get("lints") {
            Some(Value::Table(t)) if t.get("workspace").and_then(|v| v.as_bool()) == Some(true) => {
                ws_lints.clone().ok_or_else(|| format!("{}: lints.workspace without [workspace.lints]", manifest.display()))?
            }
            Some(v) => v.clone(),
            None => Value::Table(Default::default()),
        };
        lint_flags(&lints, &mut ex)?;
        for section in ["lib", "bin", "test", "bench", "example"] {
            let entries: Vec<&Value> = match m.get(section) {
                Some(Value::Array(a)) => a.iter().collect(),
                Some(v @ Value::Table(_)) => vec![v],
                _ => vec![],
            };
            for e in entries {
                if e.get("harness").and_then(|h| h.as_bool()) == Some(false) {
                    let name = e
                        .get("name")
                        .and_then(|n| n.as_str())
                        .map(String::from)
                        .or_else(|| if section == "lib" { pkg_name(&m) } else { None })
                        .ok_or_else(|| format!("{}: unnamed harness=false target", manifest.display()))?;
                    ex.no_harness.push(name.replace('-', "_"));
                    ex.no_harness.push(name);
                }
            }
        }
        out.insert(id.clone(), ex);
    }
    Ok(out)
}

fn pkg_name(m: &Value) -> Option<String> {
    m.get("package")?.get("name")?.as_str().map(String::from)
}

/// Mirrors cargo's `lints_to_rustflags`: sort by (priority, Reverse(name)).
fn lint_flags(lints: &Value, ex: &mut PkgExtra) -> Result<(), String> {
    let Value::Table(tools) = lints else { return Err("[lints] is not a table".into()) };
    let mut flags: Vec<(i64, std::cmp::Reverse<String>, String)> = vec![];
    for (tool, table) in tools {
        let Value::Table(table) = table else { return Err(format!("[lints.{tool}] is not a table")) };
        if tool == "cargo" {
            // cargo's own lints (e.g. unused_dependencies) are evaluated by cargo, never passed to rustc.
            continue;
        }
        for (name, cfg) in table {
            let (level, priority) = match cfg {
                Value::String(l) => (l.clone(), 0),
                Value::Table(t) => {
                    let level = t.get("level").and_then(|l| l.as_str()).ok_or("lint without level")?.to_string();
                    let prio = t.get("priority").and_then(|p| p.as_integer()).unwrap_or(0);
                    if tool == "rust" && name == "unexpected_cfgs" {
                        if let Some(Value::Array(cc)) = t.get("check-cfg") {
                            for c in cc {
                                ex.lint_check_cfgs.push(c.as_str().ok_or("check-cfg entry is not a string")?.to_string());
                            }
                        }
                    }
                    (level, prio)
                }
                _ => return Err(format!("unsupported lint config for {name}")),
            };
            if !matches!(level.as_str(), "forbid" | "deny" | "warn" | "allow" | "expect") {
                return Err(format!("unknown lint level {level}"));
            }
            let opt = if tool == "rust" { format!("--{level}={name}") } else { format!("--{level}={tool}::{name}") };
            flags.push((priority, std::cmp::Reverse(name.clone()), opt));
        }
    }
    flags.sort();
    ex.lint_flags = flags.into_iter().map(|(_, _, f)| f).collect();
    Ok(())
}

// ---------- cfg() evaluation for `[target.'cfg(..)']` config tables ----------

/// Parse `rustc --print cfg` output into name -> values.
pub fn cfg_map(cfgs: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut m: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in cfgs {
        match line.split_once('=') {
            Some((k, v)) => m.entry(k.to_string()).or_default().push(v.trim_matches('"').to_string()),
            None => {
                m.entry(line.clone()).or_default();
            }
        }
    }
    m
}

/// Evaluate a `cfg(...)` expression. Returns None if it cannot be parsed (caller delegates).
pub fn eval_cfg(expr: &str, cfgs: &BTreeMap<String, Vec<String>>) -> Option<bool> {
    let inner = expr.trim().strip_prefix("cfg(")?.strip_suffix(')')?;
    let toks = tokenize(inner)?;
    let mut pos = 0;
    let v = parse_pred(&toks, &mut pos, cfgs)?;
    (pos == toks.len()).then_some(v)
}

#[derive(Debug, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    LParen,
    RParen,
    Comma,
    Eq,
}

fn tokenize(s: &str) -> Option<Vec<Tok>> {
    let mut out = vec![];
    let mut it = s.chars().peekable();
    while let Some(&c) = it.peek() {
        match c {
            ' ' | '\t' | '\n' => {
                it.next();
            }
            '(' => {
                it.next();
                out.push(Tok::LParen)
            }
            ')' => {
                it.next();
                out.push(Tok::RParen)
            }
            ',' => {
                it.next();
                out.push(Tok::Comma)
            }
            '=' => {
                it.next();
                out.push(Tok::Eq)
            }
            '"' => {
                it.next();
                let mut v = String::new();
                loop {
                    match it.next()? {
                        '"' => break,
                        ch => v.push(ch),
                    }
                }
                out.push(Tok::Str(v));
            }
            c if c.is_alphanumeric() || c == '_' => {
                let mut v = String::new();
                while let Some(&ch) = it.peek() {
                    if ch.is_alphanumeric() || ch == '_' {
                        v.push(ch);
                        it.next();
                    } else {
                        break;
                    }
                }
                out.push(Tok::Ident(v));
            }
            _ => return None,
        }
    }
    Some(out)
}

fn parse_pred(t: &[Tok], pos: &mut usize, cfgs: &BTreeMap<String, Vec<String>>) -> Option<bool> {
    let Tok::Ident(name) = t.get(*pos)? else { return None };
    *pos += 1;
    match (name.as_str(), t.get(*pos)) {
        ("all" | "any" | "not", Some(Tok::LParen)) => {
            *pos += 1;
            let mut vals = vec![];
            while t.get(*pos) != Some(&Tok::RParen) {
                vals.push(parse_pred(t, pos, cfgs)?);
                if t.get(*pos) == Some(&Tok::Comma) {
                    *pos += 1;
                }
            }
            *pos += 1;
            match name.as_str() {
                "all" => Some(vals.iter().all(|v| *v)),
                "any" => Some(vals.iter().any(|v| *v)),
                _ => (vals.len() == 1).then(|| !vals[0]),
            }
        }
        (_, Some(Tok::Eq)) => {
            *pos += 1;
            let Tok::Str(v) = t.get(*pos)? else { return None };
            *pos += 1;
            Some(cfgs.get(name).map(|vs| vs.contains(v)).unwrap_or(false))
        }
        _ => Some(cfgs.contains_key(name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cfg_eval() {
        let c = cfg_map(&["unix".into(), "target_os=\"linux\"".into(), "target_env=\"gnu\"".into()]);
        assert_eq!(eval_cfg(r#"cfg(all(target_os = "windows", target_env = "msvc"))"#, &c), Some(false));
        assert_eq!(eval_cfg(r#"cfg(any(windows, target_os = "linux"))"#, &c), Some(true));
        assert_eq!(eval_cfg("cfg(not(unix))", &c), Some(false));
        assert_eq!(eval_cfg("cfg(unix)", &c), Some(true));
        assert_eq!(eval_cfg("cfg(", &c), None);
    }

    #[test]
    fn lint_order_matches_cargo() {
        let v: Value = r#"
            [rust]
            unsafe_code = "forbid"
            unused = { level = "allow", priority = -1 }
            unexpected_cfgs = { level = "warn", check-cfg = ['cfg(foo)'] }
            [clippy]
            pedantic = { level = "warn", priority = -1 }
            needless_return = "allow"
        "#
        .parse()
        .unwrap();
        let mut ex = PkgExtra::default();
        lint_flags(&v, &mut ex).unwrap();
        // Observed from `cargo build -v` (cargo 1.99).
        assert_eq!(
            ex.lint_flags,
            ["--allow=unused", "--warn=clippy::pedantic", "--forbid=unsafe_code", "--warn=unexpected_cfgs", "--allow=clippy::needless_return"]
        );
        assert_eq!(ex.lint_check_cfgs, ["cfg(foo)"]);
    }
}
