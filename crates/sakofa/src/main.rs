//! sakofa — a fail-safe, cargo-compatible Rust build tool.
//!
//! Fail-safe rule: whenever sakofa is not certain it reproduces cargo exactly, the whole
//! command is handed to the real cargo.

#[cfg(unix)]
mod buildscript;
#[cfg(unix)]
mod cache;
#[cfg(unix)]
mod cli;
#[cfg(unix)]
mod exec;
#[cfg(unix)]
mod fallback;
#[cfg(unix)]
mod fingerprint;
#[cfg(unix)]
mod gc;
#[cfg(unix)]
mod graph;
#[cfg(unix)]
mod link;
#[cfg(unix)]
mod manifest;
#[cfg(unix)]
mod plan;
#[cfg(unix)]
mod platform;
#[cfg(unix)]
mod preflight;
#[cfg(unix)]
mod prewarm;
#[cfg(unix)]
mod runner;
#[cfg(unix)]
mod util;

#[cfg(unix)]
use cli::Cmd;
#[cfg(unix)]
use fallback::exec_cargo;
#[cfg(unix)]
use std::time::Instant;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Non-Unix hosts (Windows): sakofa is a transparent passthrough to cargo, so scripts and shims
/// that call `sakofa` keep working everywhere.
#[cfg(not(unix))]
fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(|a| a == "sakofa").unwrap_or(false) {
        args.remove(0);
    }
    let cargo = std::env::var_os("SAKOFA_CARGO").unwrap_or_else(|| "cargo".into());
    let code = std::process::Command::new(cargo).args(&args).status().ok().and_then(|s| s.code()).unwrap_or(101);
    std::process::exit(code);
}

#[cfg(unix)]
fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let invoked_as_cargo =
        argv.first().map(|a| std::path::Path::new(a).file_name().map(|n| n == "cargo").unwrap_or(false)).unwrap_or(false);
    let mut args: Vec<String> = argv[1..].to_vec();
    // `cargo sakofa ...` (as a cargo subcommand) passes "sakofa" as the first argument.
    if !invoked_as_cargo && args.first().map(|a| a == "sakofa").unwrap_or(false) {
        args.remove(0);
    }

    // Kill switch, and recursion guard when installed as a `cargo` shim.
    if util::env_flag("SAKOFA_DISABLE") || (invoked_as_cargo && std::env::var_os("SAKOFA_ACTIVE").is_some()) {
        exec_cargo(&args, "disabled");
    }

    let Some(first) = args.first().cloned() else { exec_cargo(&args, "no subcommand") };
    if first == "clean" {
        // A background prewarm may be writing into target/: stop it before cargo deletes the dir.
        let _held = target_dir_from_cargo().map(|t| prewarm::stop_all(&t));
        exec_cargo(&args, "clean is cargo's job (background prewarm stopped first)");
    }
    if !invoked_as_cargo {
        match first.as_str() {
            "gc" => return cmd_gc(&args[1..]),
            "du" => {
                gc::du();
                return;
            }
            "shim" => return cmd_shim(&args[1..]),

            "--sakofa-version" | "--about" => {
                print_about();
                return;
            }
            _ => {}
        }
    }
    let Some(cmd) = Cmd::from_str(&first) else { exec_cargo(&args, &format!("`{first}` is not handled natively")) };
    std::process::exit(native(cmd, &args));
}

/// `target_directory` as cargo reports it (honors `CARGO_TARGET_DIR` and `build.target-dir`).
#[cfg(unix)]
fn target_dir_from_cargo() -> Option<std::path::PathBuf> {
    let out = std::process::Command::new(fallback::real_cargo())
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .env("SAKOFA_ACTIVE", "1")
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    v.get("target_directory")?.as_str().map(std::path::PathBuf::from)
}

/// Branded version banner: the crate-with-check mark in Tide teal when colors are on.
#[cfg(unix)]
fn print_about() {
    use std::io::IsTerminal;
    let color = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let (t, g, d, b, r) = if color {
        ("\x1b[38;2;45;212;191m", "\x1b[38;2;94;234;212m", "\x1b[2m", "\x1b[1m", "\x1b[0m")
    } else {
        ("", "", "", "", "")
    };
    println!("{g} ┌╌╌╌╌╌┐{r}");
    println!("{g} ╎{t}▄▀▀▀▀▀▄{r}   {b}sakofa {VERSION}{r}");
    println!("{g} └{t}█  ✓  █{r}   Your machine already built this. Go back and get it.");
    println!("{t}   ▀▄▄▄▄▄▀{r}  {d}a cargo drop-in · restored only when every input matches · unsure? runs cargo{r}");
}

#[cfg(unix)]
fn native(cmd: Cmd, args: &[String]) -> i32 {
    let opts = match cli::parse(cmd, &args[1..]) {
        Ok(o) => o,
        Err(reason) => exec_cargo(args, &reason),
    };
    util::init_shell(opts.quiet, opts.verbose, opts.color.as_deref());
    // Strip sakofa-only flags before any delegation.
    let cargo_args: Vec<String> = args.iter().filter(|a| *a != "--turbo" && *a != "--verify").cloned().collect();
    let cwd = match std::env::current_dir() {
        Ok(c) => c,
        Err(_) => exec_cargo(&cargo_args, "no cwd"),
    };
    if let Err(reason) = preflight::check_env(&cwd) {
        exec_cargo(&cargo_args, &reason);
    }
    let start = Instant::now();
    let mut ctx = match graph::load(&opts) {
        Ok(c) => c,
        Err(e) => exec_cargo(&cargo_args, &format!("{e:#}")),
    };
    if prewarm::is_child() {
        // Take the build-dir lock first, then read the graph again: what it builds must match
        // the tree as of now, not as of before the lock.
        let gdir = ctx.meta.target_directory.join("sakofa").join(&opts.profile_dir);
        if !prewarm::enter(&gdir) {
            util::log("prewarm: build dir busy; not starting");
            return 0;
        }
        util::log(&format!("prewarm: started (pid {})", std::process::id()));
        ctx = match graph::load(&opts) {
            Ok(c) => c,
            Err(_) => return 0,
        };
    }
    if let Some(reason) = &ctx.unsupported {
        exec_cargo(&cargo_args, reason);
    }
    if !ctx.cargo_stderr.is_empty() && !opts.quiet {
        use std::io::Write;
        let _ = std::io::stderr().write_all(&ctx.cargo_stderr);
    }
    if opts.turbo {
        util::warn_line("turbo tier (daemon, patch linking, public cache) is not available in this build; using the stable tier");
    }

    let jobs = opts.jobs.unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4));
    let link_args = link::link_args(&ctx);
    // Fail-safe: a sakofa panic (an internal bug) must never fail a build cargo would pass.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|info| {
        if util::env_flag("SAKOFA_LOG") {
            eprintln!("[sakofa] internal error: {info}");
        }
    }));
    let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let pl = plan::Planner::new(&ctx, &opts, jobs, link_args);
        exec::build(&ctx, pl)
    }));
    std::panic::set_hook(default_hook);
    let built = match built {
        Ok(r) => r,
        Err(_) => {
            util::warn_line("sakofa: internal error; re-running with cargo (SAKOFA_LOG=1 shows details)");
            exec_cargo(&cargo_args, "sakofa panicked");
        }
    };
    let (eng, out) = match built {
        Ok(r) if prewarm::is_child() => {
            prewarm::complete(&r.0.pl.gdir);
            util::log(&format!("prewarm: complete ({} built)", r.1.built));
            return 0;
        }
        Err(e) if prewarm::is_child() => {
            util::log(&format!("prewarm: stopped: {e:#}"));
            return 1;
        }
        Ok(r) => r,
        Err(e) => {
            let msg = e.to_string();
            if let Some(reason) = msg.strip_prefix(exec::FALLBACK_PREFIX) {
                util::warn_line(&format!("sakofa: {reason}; re-running with cargo"));
                exec_cargo(&cargo_args, reason);
            }
            return 101;
        }
    };
    let stats = format!(
        "{} built, {} fresh, {} from cache ({} remote)",
        out.built,
        out.fresh,
        out.cached,
        eng.cache.remote_hits.load(std::sync::atomic::Ordering::Relaxed)
    );
    util::log(&stats);

    let root_prof = ctx.graph.roots.first().map(|&r| &ctx.graph.units[r].profile);
    if let Some(p) = root_prof {
        let opt = if p.opt_level == "0" { "unoptimized" } else { "optimized" };
        let dbg = if p.debuginfo_arg().is_some() { " + debuginfo" } else { "" };
        let extra = if util::shell().verbose > 0 || util::env_flag("SAKOFA_STATS") { format!(" [sakofa: {stats}]") } else { String::new() };
        util::status(
            "Finished",
            &format!("`{}` profile [{opt}{dbg}] target(s) in {:.2}s{extra}", p.name, start.elapsed().as_secs_f64()),
        );
    }
    gc::maybe_auto_gc();

    if util::env_flag("SAKOFA_SHADOW") && matches!(cmd, Cmd::Build | Cmd::Check) {
        shadow(&cargo_args, &ctx);
    }

    let pl = &eng.pl;
    let want_prewarm = prewarm::enabled() && (out.restored_local > 0 || prewarm::interrupted(&pl.gdir));
    if want_prewarm && matches!(cmd, Cmd::Run) {
        // `run` replaces this process with the program. Rebuilding its executable in place does
        // not affect the running process (the old inode stays alive).
        prewarm::spawn(&cargo_args, &pl.gdir);
    }
    let code = finish(cmd, pl, &out, &opts);
    // After tests ran: a prewarm rewrites test executables in place.
    if code == 0 && want_prewarm && !matches!(cmd, Cmd::Run) {
        prewarm::spawn(&cargo_args, &pl.gdir);
    }
    code
}

#[cfg(unix)]
fn finish(cmd: Cmd, pl: &plan::Planner, out: &exec::Outcome, opts: &cli::Opts) -> i32 {
    let ctx = pl.ctx;
    match cmd {
        Cmd::Build | Cmd::Check => 0,
        Cmd::Run => match runner::run(pl, &out.done, &opts.trailing) {
            Ok(()) => 0,
            Err(e) => {
                util::error_line(&e.to_string());
                101
            }
        },
        Cmd::Test => {
            if opts.no_run {
                for &r in &ctx.graph.roots {
                    if let Some(e) = &out.done[r].exe {
                        util::status("Executable", &format!("{}", e.display()));
                    }
                }
                return 0;
            }
            match runner::test(pl, &out.done, &opts.test_filter, &opts.trailing, opts.no_fail_fast) {
                Ok(()) => 0,
                Err(e) => {
                    util::error_line(&e.to_string());
                    101
                }
            }
        }
    }
}

/// SAKOFA_SHADOW=1: also run real cargo into a separate target dir and report disagreement.
#[cfg(unix)]
fn shadow(args: &[String], ctx: &graph::Ctx) {
    let dir = ctx.meta.target_directory.join("sakofa-shadow");
    let st = std::process::Command::new(fallback::real_cargo())
        .args(args)
        .arg("--target-dir")
        .arg(&dir)
        .args(if args.iter().any(|a| a == "-q" || a == "--quiet") { None } else { Some("-q") })
        .env("SAKOFA_ACTIVE", "1")
        .status();
    match st {
        Ok(s) if s.success() => util::status("Shadow", "cargo agrees: build succeeded"),
        Ok(s) => util::warn_line(&format!("shadow cargo build disagreed: exited with {s}")),
        Err(e) => util::warn_line(&format!("shadow cargo build could not run: {e}")),
    }
}

#[cfg(unix)]
fn cmd_gc(args: &[String]) {
    util::init_shell(false, 0, None);
    let mut o = gc::GcOpts { max: gc::max_size(), older_than: None, dry_run: false };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dry-run" | "-n" => o.dry_run = true,
            "--max-size" if i + 1 < args.len() => {
                i += 1;
                o.max = util::parse_size(&args[i]).unwrap_or(o.max);
            }
            "--older-than" if i + 1 < args.len() => {
                i += 1;
                let days: u64 = args[i].trim_end_matches('d').parse().unwrap_or(30);
                o.older_than = Some(std::time::Duration::from_secs(days * 86400));
            }
            other => {
                eprintln!("usage: sakofa gc [--max-size 20G] [--older-than 30d] [--dry-run]\nunknown argument {other}");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    gc::gc(&o);
}

#[cfg(unix)]
fn cmd_shim(args: &[String]) {
    let dir = match args {
        [a, d] if a == "install" => std::path::PathBuf::from(d),
        [a] if a == "install" => util::home().join(".local").join("bin"),
        _ => {
            eprintln!("usage: sakofa shim install [DIR]\n  creates DIR/cargo -> sakofa; put DIR before ~/.cargo/bin in PATH");
            std::process::exit(2);
        }
    };
    let me = std::env::current_exe().expect("current exe");
    let link = dir.join("cargo");
    let _ = std::fs::create_dir_all(&dir);
    if link.exists() {
        eprintln!("error: {} already exists; remove it first", link.display());
        std::process::exit(1);
    }
    match std::os::unix::fs::symlink(&me, &link) {
        Ok(()) => println!("installed {} -> {}", link.display(), me.display()),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}
