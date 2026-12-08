//! `test` and `run`: executing built artifacts the way cargo does.

use crate::graph::Unit;
use crate::plan::{Done, Planner, crate_name};
use crate::util;
use anyhow::{Result, bail};
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn dylib_path(pl: &Planner, done: &[Done], idxs: &[usize]) -> String {
    let mut dirs: Vec<String> = vec![];
    for &i in idxs {
        for n in &done[i].native_dirs {
            let d = n.split_once('=').map(|(_, v)| v.to_string()).unwrap_or(n.clone());
            if !dirs.contains(&d) {
                dirs.push(d);
            }
        }
    }
    dirs.push(pl.deps_dir.to_string_lossy().into_owned());
    dirs.push(pl.ctx.sysroot.join("lib").join("rustlib").join(&pl.ctx.host).join("lib").to_string_lossy().into_owned());
    let var = crate::platform::dylib_path_var(&pl.ctx.host);
    if let Ok(old) = std::env::var(var) {
        dirs.push(old);
    }
    dirs.extend(crate::platform::dylib_path_defaults(&pl.ctx.host));
    dirs.join(":")
}

fn run_env(pl: &Planner, u: &Unit, cmd: &mut Command) {
    let p = pl.pkg(u);
    cmd.env("CARGO", &pl.cargo)
        .env("CARGO_MANIFEST_DIR", p.root())
        .env("CARGO_MANIFEST_PATH", &p.manifest_path)
        .env("CARGO_PKG_NAME", &p.name)
        .env("CARGO_PKG_VERSION", &p.version)
        .env("CARGO_CRATE_NAME", crate_name(&u.target.name));
}

/// `cargo run`: exec the selected binary.
pub fn run(pl: &Planner, done: &[Done], trailing: &[String]) -> Result<()> {
    let roots = &pl.ctx.graph.roots;
    let bins: Vec<usize> =
        roots.iter().copied().filter(|&r| pl.unit(r).target.kind.iter().any(|k| k == "bin" || k == "example")).collect();
    let pick = if bins.len() == 1 {
        bins[0]
    } else {
        let default_run = bins.iter().copied().find(|&b| {
            let u = pl.unit(b);
            pl.pkg(u).default_run.as_deref() == Some(u.target.name.as_str())
        });
        match default_run {
            Some(b) => b,
            None if bins.is_empty() => bail!("a bin target must be available for `cargo run`"),
            None => {
                let names: Vec<_> = bins.iter().map(|&b| pl.unit(b).target.name.clone()).collect();
                bail!(
                    "`cargo run` could not determine which binary to run. Use the `--bin` option to specify a binary, or the `default-run` manifest key.\navailable binaries: {}",
                    names.join(", ")
                );
            }
        }
    };
    let u = pl.unit(pick);
    let is_example = u.target.kind.iter().any(|k| k == "example");
    let exe = if is_example { pl.prof_dir.join("examples").join(&u.target.name) } else { pl.prof_dir.join(&u.target.name) };
    let shown = exe.strip_prefix(std::env::current_dir()?).map(|p| p.to_path_buf()).unwrap_or(exe.clone());
    let mut disp = util::shell_quote(&shown.to_string_lossy());
    for a in trailing {
        disp.push(' ');
        disp.push_str(&util::shell_quote(a));
    }
    util::status("Running", &format!("`{disp}`"));
    let mut cmd = Command::new(&exe);
    cmd.args(trailing);
    run_env(pl, u, &mut cmd);
    cmd.env(crate::platform::dylib_path_var(&pl.ctx.host), dylib_path(pl, done, &[pick]));
    use std::os::unix::process::CommandExt;
    let err = cmd.exec();
    bail!("could not execute process `{}`: {err}", exe.display())
}

struct TestJob {
    idx: usize,
    exe: PathBuf,
    label: String,
    selector: String,
    doctest: bool,
}

/// `cargo test`: run test binaries in parallel (output kept in cargo's order), then doctests.
pub fn test(pl: &Planner, done: &[Done], filter: &[String], trailing: &[String], no_fail_fast: bool) -> Result<()> {
    let mut jobs: Vec<TestJob> = vec![];
    let cwd = std::env::current_dir()?;
    for &r in &pl.ctx.graph.roots {
        let u = pl.unit(r);
        let kind0 = u.target.kind.first().map(|s| s.as_str()).unwrap_or("");
        let selector = match kind0 {
            "lib" | "rlib" | "proc-macro" | "cdylib" | "staticlib" => "--lib".to_string(),
            "bin" => format!("--bin {}", u.target.name),
            "test" => format!("--test {}", u.target.name),
            "bench" => format!("--bench {}", u.target.name),
            "example" => format!("--example {}", u.target.name),
            _ => String::new(),
        };
        if u.mode == "test" {
            let exe = done[r].exe.clone().unwrap_or_default();
            let src = pl.ws_rel(&u.target.src_path);
            let rel_exe = exe.strip_prefix(&cwd).map(|p| p.to_path_buf()).unwrap_or(exe.clone());
            let label = if matches!(kind0, "lib" | "bin" | "rlib" | "proc-macro") {
                format!("unittests {src} ({})", rel_exe.display())
            } else {
                format!("{src} ({})", rel_exe.display())
            };
            jobs.push(TestJob { idx: r, exe, label, selector, doctest: false });
        } else if u.mode == "doctest" {
            jobs.push(TestJob { idx: r, exe: PathBuf::new(), label: u.target.name.clone(), selector: "--doc".into(), doctest: true });
        }
    }
    // Doctests run after all unit/integration tests, like cargo.
    jobs.sort_by_key(|j| j.doctest);

    let mut args: Vec<String> = filter.to_vec();
    args.extend(trailing.iter().cloned());
    let par = pl.jobs.max(1);
    let results: Vec<std::sync::Mutex<Option<(bool, Vec<u8>)>>> = jobs.iter().map(|_| std::sync::Mutex::new(None)).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let cv = std::sync::Condvar::new();
    let gate = std::sync::Mutex::new(());
    let mut failures: Vec<String> = vec![];

    std::thread::scope(|s| {
        for _ in 0..par {
            s.spawn(|| {
                loop {
                    let k = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if k >= jobs.len() {
                        break;
                    }
                    let j = &jobs[k];
                    let r = if j.doctest { run_doctest(pl, done, j.idx, &args) } else { run_test_bin(pl, done, j, &args) };
                    *results[k].lock().unwrap() = Some(r);
                    let _g = gate.lock().unwrap();
                    cv.notify_all();
                }
            });
        }
        // Print in order as results become available.
        for (k, j) in jobs.iter().enumerate() {
            let mut g = gate.lock().unwrap();
            loop {
                if results[k].lock().unwrap().is_some() {
                    break;
                }
                g = cv.wait(g).unwrap();
            }
            drop(g);
            let (ok, out) = results[k].lock().unwrap().take().unwrap();
            if j.doctest {
                util::status("Doc-tests", &j.label);
            } else {
                util::status("Running", &j.label);
            }
            use std::io::Write;
            let _ = std::io::stdout().write_all(&out);
            let _ = std::io::stdout().flush();
            if !ok {
                failures.push(j.selector.clone());
                if !no_fail_fast {
                    // Stop remaining jobs from starting.
                    next.store(usize::MAX / 2, std::sync::atomic::Ordering::SeqCst);
                    break;
                }
            }
        }
    });

    if failures.is_empty() {
        return Ok(());
    }
    if no_fail_fast {
        let list: Vec<String> = failures.iter().map(|f| format!("    `{f}`")).collect();
        bail!("{} targets failed:\n{}", failures.len(), list.join("\n"));
    }
    bail!("test failed, to rerun pass `{}`", failures[0])
}

fn run_test_bin(pl: &Planner, done: &[Done], j: &TestJob, args: &[String]) -> (bool, Vec<u8>) {
    let u = pl.unit(j.idx);
    let mut cmd = Command::new(&j.exe);
    cmd.args(args).current_dir(pl.pkg(u).root());
    run_env(pl, u, &mut cmd);
    cmd.env(crate::platform::dylib_path_var(&pl.ctx.host), dylib_path(pl, done, &[j.idx]));
    if util::shell().color {
        cmd.env("RUST_TEST_COLOR", "always").arg("--color=always");
    }
    cmd.stdin(Stdio::null());
    match cmd.output() {
        Ok(o) => {
            let mut buf = o.stdout;
            buf.extend_from_slice(&o.stderr);
            (o.status.success(), buf)
        }
        Err(e) => (false, format!("could not execute {}: {e}\n", j.exe.display()).into_bytes()),
    }
}

fn run_doctest(pl: &Planner, done: &[Done], idx: usize, args: &[String]) -> (bool, Vec<u8>) {
    let u = pl.unit(idx);
    let p = pl.pkg(u);
    let ws = &pl.ctx.meta.workspace_root;
    let (src, cwd) = match u.target.src_path.strip_prefix(ws) {
        Ok(rel) if pl.is_local(u) => (rel.to_string_lossy().into_owned(), ws.clone()),
        _ => (u.target.src_path.to_string_lossy().into_owned(), p.root().to_path_buf()),
    };
    let mut cmd = Command::new(&pl.ctx.rustdoc);
    cmd.current_dir(&cwd);
    cmd.args(["--edition", &u.target.edition, "--crate-type", "lib", "--crate-name", &crate_name(&u.target.name), "--test", &src]);
    cmd.arg("-L").arg(format!("dependency={}", pl.deps_dir.display()));
    let mut idxs = vec![idx];
    for d in &u.dependencies {
        let du = pl.unit(d.index);
        let dd = &done[d.index];
        idxs.push(d.index);
        if Planner::is_run(du) {
            if du.pkg_id == u.pkg_id {
                if let Some(od) = &dd.out_dir {
                    cmd.env("OUT_DIR", od);
                }
                if let Some(bo) = &dd.build_output {
                    for c in &bo.cfgs {
                        cmd.arg("--cfg").arg(c);
                    }
                    for c in &bo.check_cfgs {
                        cmd.arg("--check-cfg").arg(c);
                    }
                    for (k, v) in &bo.envs {
                        cmd.env(k, v);
                    }
                }
            }
            continue;
        }
        if !Planner::is_lib(du) || Planner::is_custom_build(du) {
            continue;
        }
        let path = if Planner::is_proc_macro(du) { dd.dylib.clone() } else { dd.rlib.clone() };
        if let Some(path) = path {
            cmd.arg("--extern").arg(format!("{}={}", d.extern_crate_name, path.display()));
        }
        for n in &dd.native_dirs {
            cmd.arg("-L").arg(n);
        }
    }
    let mut feats = u.features.clone();
    feats.sort();
    for f in &feats {
        cmd.arg("--cfg").arg(format!("feature=\"{f}\""));
    }
    cmd.arg("--check-cfg").arg("cfg(docsrs,test)");
    let all: Vec<String> = p.features.keys().map(|f| format!("\"{f}\"")).collect();
    cmd.arg("--check-cfg").arg(format!("cfg(feature, values({}))", all.join(", ")));
    if util::shell().color {
        cmd.arg("--color").arg("always");
    }
    for a in crate::plan::rustdocflags() {
        cmd.arg(a);
    }
    for a in args {
        cmd.arg("--test-args").arg(a);
    }
    run_env(pl, u, &mut cmd);
    cmd.env(crate::platform::dylib_path_var(&pl.ctx.host), dylib_path(pl, done, &idxs));
    cmd.env("RUSTC", &pl.ctx.rustc);
    cmd.stdin(Stdio::null());
    match cmd.output() {
        Ok(o) => {
            let mut buf = o.stdout;
            buf.extend_from_slice(&o.stderr);
            (o.status.success(), buf)
        }
        Err(e) => (false, format!("could not run rustdoc: {e}\n").into_bytes()),
    }
}
