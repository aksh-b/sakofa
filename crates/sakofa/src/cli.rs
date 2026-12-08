//! Cargo-compatible argument parsing for the natively handled commands.
//! Anything we do not understand is reported as `Err(reason)` so the caller can
//! delegate the *whole* command to real cargo.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    Build,
    Check,
    Test,
    Run,
}

impl Cmd {
    pub fn from_str(s: &str) -> Option<Cmd> {
        Some(match s {
            "build" | "b" => Cmd::Build,
            "check" | "c" => Cmd::Check,
            "test" | "t" => Cmd::Test,
            "run" | "r" => Cmd::Run,
            _ => return None,
        })
    }
    /// The cargo subcommand used to obtain the unit graph.
    pub fn graph_cmd(self) -> &'static str {
        match self {
            Cmd::Build | Cmd::Run => "build",
            Cmd::Check => "check",
            Cmd::Test => "test",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Opts {
    pub cmd: Cmd,
    /// Selection/feature/profile args forwarded verbatim to `cargo <cmd> --unit-graph`.
    pub forward: Vec<String>,
    /// Subset relevant for `cargo metadata`.
    pub meta_forward: Vec<String>,
    pub profile_dir: String,
    pub release_like: bool,
    pub jobs: Option<usize>,
    pub quiet: bool,
    pub verbose: u8,
    pub color: Option<String>,
    pub trailing: Vec<String>,
    pub test_filter: Vec<String>,
    pub no_run: bool,
    pub no_fail_fast: bool,
    pub turbo: bool,
    pub verify: bool,
    pub bins_requested: Vec<String>,
    pub examples_requested: Vec<String>,
}

const VALUE_FLAGS: &[&str] = &[
    "-p", "--package", "--exclude", "-F", "--features", "--bin", "--test", "--example", "--bench",
    "--manifest-path", "--profile", "-j", "--jobs", "--color", "--lockfile-path",
];
const BOOL_FLAGS: &[&str] = &[
    "-r", "--release", "--workspace", "--all", "--lib", "--bins", "--tests", "--examples", "--benches",
    "--all-targets", "--all-features", "--no-default-features", "--locked", "--offline", "--frozen",
    "-q", "--quiet", "-v", "-vv", "--verbose", "--doc", "--no-run", "--no-fail-fast", "--ignore-rust-version",
    "--turbo", "--verify",
];

pub fn parse(cmd: Cmd, args: &[String]) -> Result<Opts, String> {
    let mut o = Opts {
        cmd,
        forward: vec![],
        meta_forward: vec![],
        profile_dir: "debug".into(),
        release_like: false,
        jobs: None,
        quiet: false,
        verbose: 0,
        color: None,
        trailing: vec![],
        test_filter: vec![],
        no_run: false,
        no_fail_fast: false,
        turbo: false,
        verify: crate::util::env_flag("SAKOFA_VERIFY"),
        bins_requested: vec![],
        examples_requested: vec![],
    };
    let mut profile: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        if a == "--" {
            o.trailing = args[i..].to_vec();
            break;
        }
        if !a.starts_with('-') || a == "-" {
            match cmd {
                Cmd::Test => {
                    o.test_filter.push(a.clone());
                    continue;
                }
                _ => return Err(format!("unexpected positional argument `{a}`")),
            }
        }
        // Normalise `--flag=value` and `-pfoo` / `-j8` forms.
        let (flag, inline_val): (String, Option<String>) = if let Some((f, v)) = a.split_once('=') {
            (f.to_string(), Some(v.to_string()))
        } else if !a.starts_with("--") && a.len() > 2 && !a.starts_with("-v") {
            (a[..2].to_string(), Some(a[2..].to_string()))
        } else {
            (a.clone(), None)
        };
        if a == "-vv" || a == "-vvv" {
            o.verbose = o.verbose.saturating_add((a.len() - 1) as u8);
            continue;
        }
        if VALUE_FLAGS.contains(&flag.as_str()) {
            let val = match inline_val {
                Some(v) => v,
                None => {
                    if i >= args.len() {
                        return Err(format!("missing value for {flag}"));
                    }
                    i += 1;
                    args[i - 1].clone()
                }
            };
            match flag.as_str() {
                "-j" | "--jobs" => {
                    o.jobs = Some(val.parse().map_err(|_| format!("bad -j value `{val}`"))?);
                }
                "--color" => {
                    o.color = Some(val.clone());
                    o.forward.push(format!("--color={val}"));
                    o.meta_forward.push(format!("--color={val}"));
                }
                "--profile" => {
                    profile = Some(val.clone());
                    o.forward.push("--profile".into());
                    o.forward.push(val);
                }
                "--manifest-path" | "--lockfile-path" => {
                    o.forward.push(flag.clone());
                    o.forward.push(val.clone());
                    o.meta_forward.push(flag);
                    o.meta_forward.push(val);
                }
                _ => {
                    if flag == "--bin" {
                        o.bins_requested.push(val.clone());
                    }
                    if flag == "--example" {
                        o.examples_requested.push(val.clone());
                    }
                    o.forward.push(flag);
                    o.forward.push(val);
                }
            }
            continue;
        }
        if inline_val.is_some() && !BOOL_FLAGS.contains(&a.as_str()) {
            return Err(format!("unsupported flag `{a}`"));
        }
        if !BOOL_FLAGS.contains(&a.as_str()) {
            return Err(format!("unsupported flag `{a}`"));
        }
        match a.as_str() {
            "-q" | "--quiet" => {
                o.quiet = true;
                o.forward.push("-q".into());
            }
            "-v" | "--verbose" => o.verbose = o.verbose.saturating_add(1),
            "--no-run" => {
                if cmd != Cmd::Test {
                    return Err("--no-run outside test".into());
                }
                o.no_run = true
            }
            "--no-fail-fast" => {
                if cmd != Cmd::Test {
                    return Err("--no-fail-fast outside test".into());
                }
                o.no_fail_fast = true
            }
            "--doc" if cmd != Cmd::Test => return Err("--doc outside test".into()),
            "--turbo" => o.turbo = true,
            "--verify" => o.verify = true,
            "-r" | "--release" => {
                profile = Some("release".into());
                o.forward.push("--release".into());
            }
            "--locked" | "--offline" | "--frozen" => {
                o.forward.push(a.clone());
                o.meta_forward.push(a.clone());
            }
            _ => o.forward.push(a.clone()),
        }
    }
    let prof = profile.unwrap_or_else(|| if cmd == Cmd::Test { "test".into() } else { "dev".into() });
    if prof == "test" && cmd != Cmd::Test || prof == "bench" {
        return Err(format!("profile `{prof}` is delegated"));
    }
    o.profile_dir = match prof.as_str() {
        "dev" | "test" => "debug".into(),
        "release" => "release".into(),
        // Custom profiles need cargo's `inherits` root to derive PROFILE for build scripts.
        other => return Err(format!("custom profile `{other}` is delegated")),
    };
    o.release_like = o.profile_dir == "release";
    if cmd == Cmd::Run && !o.test_filter.is_empty() {
        return Err("unexpected positional".into());
    }
    Ok(o)
}
