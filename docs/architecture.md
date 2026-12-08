# How sakofa works, and what it trusts

This page is for the people who decide whether a build tool may run on their team's machines
and CI. It states exactly what sakofa compares before it reuses a build, what it does not
compare, what it trusts, how it fails, and what it runs in the background. If anything here
disagrees with the code, the code wins and this page has a bug.

## In one paragraph

cargo decides **what** to build: sakofa asks it for its unit graph and never resolves
dependencies, features or profiles itself. sakofa decides **how**: for each unit it computes a
key from everything rustc will see, looks the key up in a machine-wide content-addressed cache,
and either hardlinks the cached outputs into `target/` or runs rustc itself and stores the
result. Whenever it can't reproduce cargo's behavior for a command, it hands the whole command
to the real cargo.

## The pipeline

```mermaid
flowchart LR
    A["sakofa build"] --> B{"preflight:<br/>supported setup?"}
    B -- no --> Z["exec real cargo<br/>(same arguments)"]
    B -- yes --> C["cargo --unit-graph<br/>(cached on disk)"]
    C --> D["for each unit,<br/>dependencies first"]
    D --> E{"fresh in target/?<br/>(fingerprint)"}
    E -- yes --> J["done"]
    E -- no --> F["compute key"]
    F --> G{"in cache and<br/>verified?"}
    G -- yes --> H["hardlink outputs<br/>into target/"]
    G -- no --> I["run rustc / build script,<br/>store outputs"]
    H --> J
    I --> J
    I -. "registry crate fails to compile" .-> Z
```

In text: preflight → unit graph → per unit: fingerprint check → key → cache lookup → restore or
compile → record fingerprint. Units run in parallel under a jobserver, critical path first, with
dependents starting as soon as a dependency's metadata (`.rmeta`) exists.

## Where the plan comes from, and the interface that is not stable

sakofa runs `cargo build --unit-graph -Z unstable-options` (or `check`/`test`) with
`RUSTC_BOOTSTRAP=1`. That is an **unstable cargo interface used on stable cargo**:

- The JSON format can change in any cargo release. It already did once: cargo older than 1.77
  prints package ids in a different format, which sakofa now translates.
- `RUSTC_BOOTSTRAP=1` is applied only to that one planning call, never to rustc invocations
  that compile your code.
- If the call fails, or the output has a version or shape sakofa doesn't know, sakofa runs the
  whole command with cargo. A format change makes sakofa slower (it stops being used), not
  wrong.

The graph is cached under `<cache>/graphs/`, keyed by working directory, command, flags and
relevant environment variables, and invalidated when any `.cargo/config*` or `rust-toolchain*` file, `Cargo.lock`, a
local `Cargo.toml`, the `src`/`tests`/`examples`/`benches` directory listings, rustup's settings
or the rustc binary change. `SAKOFA_NO_GRAPH_CACHE=1` disables it.

## When sakofa runs at all (preflight)

The whole command goes to cargo when any of these is true:

- Environment: `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER`, `CARGO_LOG`,
  any `CARGO_BUILD_*` override listed in `preflight.rs`, any `CARGO_TARGET_*` other than
  `CARGO_TARGET_DIR`, any `CARGO_ENV_*` or `CARGO_UNSTABLE_*`. (`CARGO_INCREMENTAL` is fine: cargo applies it to
  the unit graph, and the cache key ignores it, so CI and laptops share entries.)
- Config: a `.cargo/config.toml` table or key outside the allow-list (for example
  `build.rustflags`), or a `[target.…]` section that applies to the host.
- Manifests of local packages mentioning `trim-paths`, `cargo-features` or `rustflags`.
- Units that are cross-compiled, use LTO, a custom codegen backend, rpath, a panic strategy other
  than `unwind`/`abort`, or a crate type or unit mode sakofa doesn't implement.
- Subcommands other than `build`, `check`, `test`, `run`, and flags it doesn't parse (for example
  `--message-format=json`).

`SAKOFA_LOG=1` prints the reason. `SAKOFA_DISABLE=1` sends everything to cargo.

## The cache key: exactly what "every input" means

**Every unit's key** is a blake3 hash of:

1. `rustc -vV` (version, commit, host) and the rustc path,
2. the full command line sakofa will run (every flag, including `--cfg`, `--extern`, `-L`,
   codegen options and the linker arguments), with machine-specific path prefixes (target dir,
   workspace root, cargo home, home dir) replaced by placeholders so keys match across checkouts,
3. the environment it sets for the process (`CARGO_PKG_*`, `CARGO_CFG_*`, `OUT_DIR`, …),
4. the package id and unit mode (path package ids always in the `#name@version` form: cargo
   drops the name when the folder is named like the package, which would keep a checkout called
   `ripgrep` from sharing with a worktree called `rg-2`),
5. the **content key of every dependency** (below), so a change anywhere upstream changes the key
   of everything downstream.

Then it depends on where the crate comes from:

| crate | how it's matched | why that's enough |
|---|---|---|
| **crates.io / registry** | the unit key, plus the values of env vars the crate read at compile time (`env!`, `option_env!`), checked on restore | registry sources are immutable: cargo verifies their checksum against `Cargo.lock` |
| **your workspace / path crates** | the unit key selects candidates; a candidate is used only if the **blake3 of every file rustc listed in its dep-info** (`#[path]`, `include_str!`, generated files, files outside the package) equals the current file, and every env var rustc read has the same value | it's the exact set of files rustc itself reported reading |
| **git dependencies locked to a full commit hash** | same as registry crates | cargo checks out one directory per commit; a git source without a full commit hash is never cached |
| **crates using proc-macros known to read undeclared state** (`sqlx-macros`, `rust-embed-impl`, `dotenv_codegen`, …: a fixed list in `exec.rs`) | never cached | their inputs are invisible to rustc's dep-info |

**A dependency's content key**, the thing downstream keys include:

- any library (registry, git or workspace): a hash of its key (the source key for workspace
  crates) **and of the `.rmeta` actually on disk** (the `.so`/`.dylib` for proc-macros). rustc's
  crate hash can differ between two compiles of the same sources (it depends on the working
  directory), so a dependency compiled in this checkout is a different crate to rustc than the
  one a cached dependent was built against. Including the metadata bytes makes dependents
  restore only against the exact build that is on disk. A restored dependency has the same
  bytes everywhere, so this costs nothing when everything comes from the cache;
- binary: its key;
- build-script run: its unit key plus the directives that reach rustc or other build scripts
  (`rustc-cfg`, `rustc-env`, link libraries, search paths and arguments, `metadata`), each kind
  in the order printed. Debug output and the order of interleaved lines don't count: `cc` prints
  from parallel compiles in a different order each run. For a script of your own crates (or
  any non-registry source) it also includes the **content of every file or directory it
  declared with `rerun-if-changed`** and the value of every `rerun-if-env-changed` variable; a
  script that declares nothing contributes the content of its `OUT_DIR`. This matters for
  native libraries: a static library the script builds into `OUT_DIR` is in no dep-info, so
  without the declared inputs an edit to a vendored C file would rerun the script and still
  restore the previous binary.

**Build scripts** of registry crates are cached only when they look hermetic: they declared
`rerun-if-changed`/`rerun-if-env-changed`, reported no errors, all `rustc-link-search` paths are
inside `OUT_DIR` or the package, and no `rerun-if-changed` path points outside them. The values
of every `rerun-if-env-changed` variable are re-checked on restore. Build scripts of your own
crates always run (usually milliseconds).

`-C metadata` (and so output file names and rustc's incremental-state identity) is derived from
the same inputs **without** dependency content, as cargo does, so an upstream edit doesn't
discard downstream incremental state. Dependency content still changes the key and the
fingerprint.

## What is not in the key

These are the ways a restore could be wrong. Each is either outside sakofa's control or a
deliberate trade-off; you should know them before trusting any build cache.

1. **Files read without telling rustc.** A proc-macro or `build.rs` that reads a file rustc
   doesn't list in dep-info. Proc-macros on the known list are excluded; any other one that does
   this can produce a stale restore. cargo has the same blind spot for rebuilds.
2. **The host C toolchain and system libraries used by build scripts.** A registry build script
   that compiles bundled C code (the `cc` crate) is cached by its key and declared env vars
   (`CC`, `CFLAGS`, … which `cc` declares), not by the C compiler binary's version or system
   headers. On one machine that matches cargo's behavior. **Through a shared remote cache**, an
   artifact built by a different C compiler or against different headers can be restored. Build
   scripts that link system libraries from outside the package (`pkg-config`) are not cached.
3. **Environment variables read by build scripts without `rerun-if-env-changed`.** They are not
   observed. Scripts with no rerun directives at all are never cached.
4. **The linker.** sakofa links with `mold` or `wild` when installed and a probe proves they link
   and run a binary with this toolchain (`SAKOFA_LINKER=default` turns this off). The linker
   arguments are part of the key, so caches never mix linkers, but **your final binaries can
   differ from cargo's** (different linker, same compiled code).
5. **Non-reproducible compiler output.** Two builds from identical inputs may differ in bytes
   (rare in Rust). sakofa restores whichever was stored first. `--verify` reports when a fresh
   build differs from the cache.

Everything else rustc sees is in the key.

## What "verified by content hash" proves, and what it doesn't

Two separate checks, and neither is a proof that the output equals what cargo would build:

- **Input match:** a restore happens only if the key matches and, for workspace crates, every
  file rustc read hashes identically. This is what makes reuse safe.
- **Blob integrity:** each stored file's blake3 and size are recorded. Local hits are re-hashed
  before use (`SAKOFA_CACHE_VERIFY=0` reduces this to a size check). Remote entries are always
  fully hashed before they are accepted.

Tools to check the output itself: `--verify` (rebuild and compare against the cache) and
`SAKOFA_SHADOW=1` (also run real cargo into `target/sakofa-shadow` and report disagreement).

## Trust boundaries

| component | trusted because | what an attacker with write access could do |
|---|---|---|
| local cache (`~/.cache/sakofa` or `SAKOFA_CACHE_DIR`) | it belongs to your user account | the same as editing your `target/`: anything |
| remote cache (`SAKOFA_REMOTE`) | **you trust everyone who can write to it** | publish a malicious artifact under a valid key. Hashes are checked against the entry's own manifest, so they detect corruption, **not** tampering by a writer |
| registry sources | cargo's checksum against `Cargo.lock` | nothing new beyond cargo's own trust in the registry |
| build scripts, proc-macros | you already run them with cargo | the same as with cargo |

The remote cache is read-only unless `SAKOFA_REMOTE_WRITE=1`. Give write access only to CI
jobs that build trusted branches; developers and agent sandboxes should read only.

## Failure modes, and what catches each

| failure | what happens |
|---|---|
| unsupported setup (config, flags, env) | preflight sends the command to cargo |
| unit-graph call fails or changes format | command goes to cargo |
| a registry crate fails to compile under sakofa (cargo never fails there) | treated as sakofa's bug: the command reruns with cargo |
| internal panic | caught; the command reruns with cargo |
| cache entry corrupted or missing files | verification fails; the unit compiles normally |
| a source file edited while rustc runs | the unit is recorded as volatile and cache writes stop for that session |
| your own code doesn't compile | the error is shown, exactly as cargo shows it; no fallback |
| a stale restore through an input outside the key | **not caught automatically**; see the list above. `--verify` and shadow mode find it |

## What runs on your machine

- **Fingerprints:** `target/sakofa/<profile>/.fingerprint-v2/` records per-unit command hash,
  unit key, source files (mtime-checked, like cargo), env values and outputs.
- **Build-directory lock:** one sakofa build per `target/<profile>` at a time, like cargo's lock.
  The lock file lives in `<cache>/locks/`, keyed by the build directory's path, so deleting
  `target/` can't bypass it. It is released before `test`/`run` execute your binaries.
- **Background prewarm:** after a build that restored workspace crates, sakofa starts one
  detached, low-priority (`nice 15`) process that recompiles those crates in place so rustc has
  incremental state for this checkout. Rules:
  - any sakofa build of the same directory stops it first (SIGTERM to its process group, then
    waits for every process in the group to exit). The pid file it signals exists only while a
    prewarm holds the lock, so an unrelated process is never signalled;
  - while it runs, `target/sakofa/<profile>/prewarm.incomplete` exists; a build that finds it
    restores whatever the prewarm had rewritten, so an interrupted prewarm never leaves
    mismatched crates;
  - it never writes to the shared cache, never runs cargo, never runs in CI (`CI` set), and logs
    to `target/sakofa/<profile>/prewarm.log`. `SAKOFA_PREWARM=0` turns it off;
  - `sakofa clean` stops it before running `cargo clean`. A plain `rm -rf target` while it runs
    makes it stop at its next crate, but a crate it is compiling at that moment can recreate a few
    files, so `rm` may report "Directory not empty" once; run `sakofa clean` (or repeat the `rm`).
- **Remote uploads** (only with `SAKOFA_REMOTE_WRITE=1`) run in background threads during the
  build and finish before sakofa exits.

## Storage

- Cache entries are **hardlinked** into `target/`, read-only. If the cache and the project are on
  different filesystems, sakofa **copies** instead, and the disk savings are lost: keep
  `SAKOFA_CACHE_DIR` on the same filesystem as your checkouts.
- Because restored files are read-only hardlinks, tools that modify build outputs **in place**
  (for example `strip` or macOS `codesign` on a file under `target/`) fail or must copy first.
  sakofa breaks links before it writes into a directory itself.
- Workspace crates keep at most 4 versions that another checkout has restored, plus 4 versions
  only ever compiled locally (an edit loop's saves); older ones are deleted when replaced.
- Total size is bounded by `SAKOFA_CACHE_MAX` (default `20G`). When it's exceeded, least
  recently used entries are removed down to 80%. `sakofa gc` and `sakofa du` do this by hand.
- Prewarmed workspace crates are the checkout's own files, not hardlinks.

## Interfaces sakofa depends on

| interface | stability | if it changes |
|---|---|---|
| `cargo --unit-graph` JSON | **unstable** (needs `-Z unstable-options`) | sakofa falls back to cargo for every command until updated |
| `cargo metadata` | stable | — |
| rustc command line and dep-info (`--emit=dep-info`) | stable | — |
| rustc `--json=artifacts` notifications (for pipelining) | stable | — |
| cargo's build-script protocol (`cargo::` / `cargo:` directives) | stable | — |
| jobserver protocol | stable | — |

## Format versions

Graph cache, fingerprints, source index and unit keys each carry a version string. A sakofa
upgrade that changes one of them misses the old entries (they age out through GC) rather than
misreading them.
