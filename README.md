<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
    <img src="assets/logo.svg" alt="sakofa" width="300">
  </picture>
</p>

<h3 align="center">Every new worktree starts already built.</h3>

<p align="center">
  A drop-in for Rust's <code>cargo build · check · test · run</code>.<br>
  Restored only when every input matches, verified by content hash. Unsure? It just runs cargo.
</p>

<p align="center">
  <a href="https://aksh-b.github.io/sakofa/">Website</a> ·
  <a href="docs/scoreboard.md">Scoreboard</a> ·
  <a href="docs/architecture.md">How it works</a> ·
  <a href="docs/agents.md">Agents and worktrees</a>
</p>

---

Coding agents work in parallel, one `git worktree` each. cargo compiles every one of them from
scratch, so five agents means five full builds fighting for the same cores.

In Akan, *Sankofa* means "go back and fetch it." **sakofa** (*sah-KOH-fah*; the name also carries
Sanskrit *sakṛt*, "once") compiles each crate once and fetches it into every worktree, branch
switch or fresh clone that needs it, when every input matches. If it isn't sure, it runs cargo.

Five agents on [bottom](https://github.com/ClementTsang/bottom), each in a new worktree: build,
one-line edit, build ([`scripts/fleet.sh`](scripts/fleet.sh), one run, 8 threads,
[details](docs/fleet.md)):

| 5 agents | cargo | sccache | kache | sakofa |
|---|---|---|---|---|
| all five done | 508 s | 222 s | 44.7 s | **4.3 s** |
| edit + rebuild, per agent | 2.1 s | **0.9 s** | 6.1 s | 2.6 s |
| disk: main + 5 worktrees + cache | 6.7 GB | 6.9 GB | 6.1 GB | **3.7 GB** |

One new worktree, first build (`scripts/h2h.sh`):

| new worktree, first build | cargo | sccache | kache | sakofa |
|---|---|---|---|---|
| ripgrep | 9.8 s | 6.9 s | 0.46 s | **0.29 s** |
| nushell | 198 s | 167 s | 61 s | **20 s** |
| typst | 367 s | 263 s | 34 s | **3.5 s** |

Type `sakofa` where you would type `cargo`, or install the shim and change nothing.

**Fail-safe rule:** when sakofa is not certain it reproduces cargo exactly, it runs the real
cargo with your exact arguments. A build cargo would pass never fails because of sakofa.
Exactly what "every input" means, what sakofa doesn't compare, and what it trusts:
[docs/architecture.md](docs/architecture.md).

## What it does differently

| | cargo | sakofa |
|---|---|---|
| Dependency artifacts | rebuilt in every project, branch and worktree | built once per machine in a content-addressed cache and hardlinked into each `target/` |
| Your workspace crates | rebuilt in every worktree / CI run / after switching back to a branch | restored by the exact content of every file rustc read: a new worktree or a branch switch back compiles nothing that already exists |
| Build scripts | rerun per project | hermetic registry build scripts are cached too (sccache doesn't) |
| No-op build | runs resolver + fingerprints (~30 ms) | cached unit graph + stat checks (~3–8 ms) |
| CI | full rebuild or a tarball of `target/` | read-only remote CAS by default, write-behind uploads, every blob hash-verified |
| Disk | N copies of every dependency | one copy plus hardlinks; `sakofa gc` (LRU) and `sakofa du` |

Resolution, feature unification and profile computation are **delegated to cargo**
(`--unit-graph`), so sakofa compiles exactly the units cargo would. sakofa then schedules rustc
itself, with jobserver-limited parallelism, rmeta pipelining, critical-path-first ordering and
the shared cache.

## Measured: ripgrep (63 units, 8 threads, dev profile, median of 3)

From the [scoreboard](docs/scoreboard.md):

| moment | cargo | sccache | kache | sakofa |
|---|---|---|---|---|
| new worktree / fresh clone, cache already has this code | 9.64 s | 4.85 s | 0.56 s | **0.30 s** (33×) |
| nothing changed | 0.050 s | 0.051 s | 0.051 s | **0.014 s** |
| one-line edit in `main.rs` | 0.523 s | 0.553 s | 2.50 s | **0.521 s** (tie) |
| cold: empty `target/` and empty caches | **9.75 s** | 11.98 s | 9.79 s | 10.26 s (5% slower) |
| disk, 2 checkouts + caches | 792 MB | 831 MB | **671 MB** | 845 MB (7% more) |

### Head-to-head on the agent workflow: three worktrees, each tool with its defaults

`scripts/h2h.sh`: build in checkout A, then a new checkout B, edit, then checkout C with 20 s of
idle time before editing (time an agent spends reading code), then two edits to a library that
other crates depend on. Seconds, except disk; cargo / sccache / kache / sakofa.

| step | ripgrep | nushell | typst |
|---|---|---|---|
| cold | 10.4 / 11.4 / 9.9 / 10.4 | 199 / 222 / 192 / 199 | 365 / 388 / 375 / 376 |
| new worktree | 9.75 / 6.88 / 0.46 / **0.29** | 198 / 167 / 61 / **20** | 367 / 263 / 34 / **3.5** |
| edit right after the restore | 0.74 / **0.71** / 2.54 / 2.60 | **8.3** / 10.2 / 15.6 / 9.9 | **5.9** / 9.0 / 17.8 / 9.8 |
| edit after 20 s idle | 0.54 / 0.79 / 1.88 / **0.52** | 8.5 / 8.8 / 9.1 / 8.5 | **6.3** / 6.7 / 13.8 / 19.6 |
| first edit to a library | 0.84 / 0.91 / 2.07 / **0.83** | **37** / 42 / 85 / 86 | **22** / 25 / 65 / 71 |
| second edit to a library | **0.81** / 0.83 / 0.84 / 0.86 | 43 / 47 / 46 / **38** | 28 / 32 / **27** / 32 |
| no-op | 0.05 / 0.05 / 0.05 / **0.02** | 3.2 / 3.7 / 3.6 / **0.16** | **1.2** / 1.5 / 1.8 / 1.4 |
| disk, 3 checkouts + cache (MB) | 1249 / 1288 / 1185 / **1066** | 24226 / 25133 / 21112 / **20739** | 20908 / 21874 / **16612** / 18145 |

The [scoreboard](docs/scoreboard.md) repeats the first table on 20 popular repositories. Medians
vs cargo: new worktree **40×**, no-op **4.0×**, one-line edit 1.09×, disk **1.27×** smaller, cold
0.97×. vs sccache: new worktree 13×. vs kache: new worktree 1.8×, edit 3.5×. sakofa runs natively
on 19 of 20 (nextest delegates because of its `build.rustflags` config). Where it loses there:
kache restores starship and difftastic faster (starship writes its build time into a
source file, so its own crate always recompiles, as with cargo), edits are 30% slower than cargo
on typst, and nushell, starship and typst use more disk than cargo.

## Where sakofa helps, and where it doesn't

sakofa makes **repeat** compiles disappear. It does **not** make a single compile faster:

- **Faster:** new worktrees and fresh clones (agents, reviews, bisects), switching between
  branches, CI with a shared cache, many projects sharing dependencies, no-op builds.
- **A tie:** your edit-compile loop, including edits to libraries other crates depend on. sakofa
  runs the same rustc with the same incremental state, so a fresh edit costs what it costs with
  cargo. Making that faster needs a faster linker (mold/wild, used automatically when installed),
  Cranelift, or a resident compiler. None of these are on by default yet.
- **Slower, if you edit within seconds of a restore.** rustc's incremental state can't move
  between checkouts (its crate hash includes the working directory), so a restored crate has
  none. After a build that restored workspace crates, sakofa recompiles them in the background at
  idle priority, pausing whenever any foreground build runs on the machine (`SAKOFA_PREWARM=0`
  turns it off, CI never runs it). An edit after that costs the same as with cargo. An edit before
  it finishes compiles that crate from scratch once: ripgrep 2.6 s instead of 0.74 s, the same as
  kache. On big workspaces the prewarm takes minutes: the first edit to a library is 2–3× cargo on
  nushell and typst (kache pays the same), and typst is still slower 20 s after a restore. A build
  in the same checkout while the prewarm runs stops it and restores whatever it had rewritten.
- **Disk per worktree:** prewarmed workspace crates are this worktree's own files, not
  hardlinks into the cache. Dependencies stay shared.
- **About 3% slower:** truly cold builds of code nobody has built before (median 0.97×). The
  compiler does the same work; sakofa adds hashing and cache writes.

## Install

```bash
cargo install --locked --git https://github.com/aksh-b/sakofa sakofa
# or, from a clone: cargo install --path crates/sakofa
```

Optional: make `cargo` itself route through sakofa, so every tool and agent that calls `cargo`
benefits (it detects the shim and never recurses). Using sakofa with AI coding agents and
worktrees: see [docs/agents.md](docs/agents.md).

```bash
sakofa shim install ~/.local/bin   # put ~/.local/bin before ~/.cargo/bin in PATH
```

## Commands

- `sakofa build | check | test | run` run natively, with cargo's flags (`-p`, `--features`,
  `--release`, `--bin`, `--tests`, `-j`, `--manifest-path`, `--locked`, ...).
- Every other command (`doc`, `publish`, `add`, `clippy`, `fmt`, `cargo-*` plugins, ...) execs cargo.
- `sakofa clean` stops a running background prewarm, then runs `cargo clean` with your arguments.
- `sakofa gc [--max-size 20G] [--older-than 30d] [--dry-run]` prunes the shared cache (LRU) and
  sweeps stale artifacts from the current project.
- `sakofa du` shows where the bytes are.
- `--verify` rebuilds cached units and compares them against the cache.

## Configuration (environment)

| variable | effect |
|---|---|
| `SAKOFA_CACHE_DIR` | cache location (default `~/.cache/sakofa`) |
| `SAKOFA_CACHE_MAX` | cache budget for auto-GC (default `20G`) |
| `SAKOFA_REMOTE` | `file:///path` or `https://host/prefix` (GET/PUT `<key>.tar.gz`) |
| `SAKOFA_REMOTE_WRITE=1` | allow uploads (give this only to trusted CI) |
| `SAKOFA_CACHE_VERIFY=0` | skip blake3 re-hashing on local hits (size check only) |
| `SAKOFA_NO_CACHE=1` | disable the shared cache |
| `SAKOFA_LINKER=default` | skip the mold/wild probe |
| `SAKOFA_SHADOW=1` | also run real cargo into `target/sakofa-shadow` and report disagreement |
| `SAKOFA_PREWARM=0` | no background recompile of restored workspace crates (log: `target/sakofa/<profile>/prewarm.log`) |
| `SAKOFA_DISABLE=1` | kill switch: everything goes to cargo |
| `SAKOFA_STATS=1`, `SAKOFA_LOG=1` | cache statistics / debug log (including why something was delegated) |

## Safety model

The full version, including the exact cache key, what is **not** in it, the trust model and the
background processes, is in [docs/architecture.md](docs/architecture.md).

- **Registry crates** (immutable, checksum-verified by cargo) and **git crates locked to a full
  commit** are keyed by their full invocation.
- **Dependents see the exact bytes of their dependencies:** every library's identity includes its
  `.rmeta` on disk, so a crate is never restored against a different build of a dependency.
- **Workspace crates** are keyed two-phase (like ccache's direct mode): invocation + dependency
  content keys select candidates; a candidate only hits if *every file rustc read* (from dep-info,
  so `include!`, `include_str!`, `#[path]` and generated `OUT_DIR` files are covered, inside or
  outside the package) hashes identically in this checkout, and every env var it read matches.
  Content keys chain through the graph, so any upstream change invalidates everything downstream.
  A source edited while rustc runs disables cache writes for that session. In-place edits still use
  rustc incremental and mtime fingerprints, like cargo.
- **Keys cover what rustc sees:** the full rustc argv and env, `rustc -vV`, dependency keys (a
  Merkle chain) and build-script output. Env vars read at compile time (`env!`, `option_env!`, from
  dep-info) and `rerun-if-env-changed` values are rechecked on every hit.
- **Not in the key:** files a proc-macro or build script reads without telling rustc; the host C
  compiler and system headers used by build scripts (matters for a remote cache shared across
  machines); env vars a build script reads without `rerun-if-env-changed`. Details and
  mitigations (`--verify`, `SAKOFA_SHADOW=1`) in the architecture doc.
- **Build-script results are shared only when hermetic:** the script emits rerun directives, and
  every link-search path is inside `OUT_DIR` or the package. Scripts that probe the system
  (pkg-config into `/usr/lib`, ...) rerun per project.
- Proc-macros known to read external state (sqlx, rust-embed, dotenv) disable caching for
  crates that use them.
- Cache blobs are read-only and verified by blake3 on use; remote entries are fully hashed before
  use. That detects corruption, not tampering: **a remote cache is as trustworthy as everyone who
  can write to it**, so give write access (`SAKOFA_REMOTE_WRITE=1`) only to trusted CI. A
  rerunning build script gets private copies of any shared files.
- **Planning uses an unstable cargo interface:** `cargo --unit-graph -Z unstable-options` with
  `RUSTC_BOOTSTRAP=1` set for that one call only. If its format changes, sakofa falls back to cargo.
- **Preflight delegates to cargo** for: `--message-format`, `--target` (cross), `--timings`,
  `-Z`, custom profiles, LTO, `trim-paths`, profile `rustflags`, `RUSTC_WRAPPER`,
  `CARGO_BUILD_*` and `CARGO_TARGET_*` env, `.cargo/config` keys outside an allowlist
  (`[build] rustflags`, `[env]`, `[target]` tables that apply to the host, ...), dylib crates, and
  unit-graph failures. `[lints]` (with workspace inheritance), `harness = false`, and `[target]`
  tables for other platforms are handled natively.
- If a registry crate ever fails to compile under sakofa (cargo never fails there), sakofa treats it as
  its own bug and silently re-runs the whole command with cargo.

## Status

Implemented (stable tier): cargo-exact unit graph with on-disk cache; native rustc scheduler
with pipelining; build scripts (`links`/`DEP_*`, cfgs, check-cfgs, env, link args); proc-macros;
bins, examples, cdylib and staticlib; uplifting to `target/<profile>/`; `test` (parallel test
binaries, integration tests, doctests, `--no-run`, `--no-fail-fast`); `run`; local CAS with
hardlink materialization; remote CAS (`file://`, HTTP); gc/du; probe-gated mold/wild; shadow
mode; `--verify`; background prewarm of restored workspace crates, with a per-build-dir lock
(sakofa builds of one target dir are serialized, like cargo's).

Platforms: Linux and macOS run natively (macOS dylib naming, `DYLD_FALLBACK_LIBRARY_PATH` and
cargo's `split-debuginfo=unpacked` default; checked in CI). On Windows sakofa is a transparent
passthrough to cargo, so scripts that call `sakofa` work everywhere.

Not implemented yet (these delegate to cargo or are absent):
- **Turbo tier:** persistent rustc daemon, Cranelift for members, patch linking / `run --hot`,
  public prebuilt cache. `--turbo` currently prints a notice and uses the stable tier.
- Native resolver and fetcher (cargo does resolution and download through `--unit-graph`).
- Native S3/GCS clients (use an HTTP gateway or presigned prefix), `cache warm`.
- Per-test-process (nextest-style) isolation; test binaries run in parallel instead.
- Native acceleration on Windows.

## Development

```bash
cargo test                      # unit tests
scripts/compat.sh               # 57 end-to-end cargo-compatibility checks
scripts/bench.sh <project-dir>  # scoreboard vs cargo + any installed competitor
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT),
at your option. Unless you explicitly state otherwise, any contribution you submit for inclusion
in sakofa shall be dual licensed as above, without any additional terms or conditions.
