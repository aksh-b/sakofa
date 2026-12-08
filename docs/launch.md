# Launch drafts (not posted)

Drafts for Show HN, r/rust and X. Numbers are from the 2026-12-07 run of
`docs/scoreboard.md` and `scripts/h2h.sh`, and the 2026-12-08 `scripts/fleet.sh` run (`docs/fleet.md`). Nothing here should be posted until the scoreboard,
macOS CI and the fallback list are checked.

---

## Show HN

**Title:** Show HN: sakofa – run 5 coding agents on one Rust repo without 5 full builds

**Body:**

Coding agents work in parallel, one git worktree each. With Rust, every new worktree compiles
the whole project from scratch, so five agents means five full builds fighting for the same
cores. On bottom (a Rust system monitor), five agents that each build, edit a line and build
again take 508 s with cargo. With sakofa they take 4.3 s, on 45% less disk.

⟨Optional, only if it is true for you: "I hit this every day running parallel agent sessions."⟩

In Akan, *Sankofa* means "go back and fetch it." sakofa does that for Rust. It's a drop-in for
`cargo build/check/test/run`: before compiling a crate it asks whether that exact crate, with
exactly the same inputs, was already built anywhere on this machine (or in your team's cache).
If so, it fetches it instead. "Same inputs" means the full rustc invocation, the content of every
file rustc read (from rustc's own dep-info, so `include_str!`, `#[path]` and generated files
count), the env vars it read, and the exact identity of every dependency.

Three worktrees, each tool with its defaults (`scripts/h2h.sh`), seconds,
cargo / sccache / kache / sakofa:

| | ripgrep | nushell | typst |
|---|---|---|---|
| new worktree | 9.8 / 6.9 / 0.46 / **0.29** | 198 / 167 / 61 / **20** | 367 / 263 / 34 / **3.5** |
| edit seconds after the restore | 0.74 / **0.71** / 2.5 / 2.6 | **8.3** / 10.2 / 15.6 / 9.9 | **5.9** / 9.0 / 17.8 / 9.8 |
| edit after 20 s idle | 0.54 / 0.79 / 1.9 / **0.52** | 8.5 / 8.8 / 9.1 / 8.5 | **6.3** / 6.7 / 13.8 / 19.6 |
| first edit to a library | 0.84 / 0.91 / 2.1 / **0.83** | **37** / 42 / 85 / 86 | **22** / 25 / 65 / 71 |
| cold build | 10.4 / 11.4 / 9.9 / 10.4 | 199 / 222 / 192 / 199 | 365 / 388 / 375 / 376 |

The losing rows are real: rustc's incremental state can't move between checkouts, so sakofa
recompiles restored crates in the background at idle priority, pausing whenever you build. An
edit before that finishes compiles the crate from scratch. On ripgrep that window is seconds; on
nushell and typst it's minutes, so the first library edit costs 2–3× cargo (kache pays the same).
Cold builds are about 3% slower (hashing and cache writes).

Across 20 popular repos, medians vs cargo: new worktree 40×, no-op 4.0×, one-line edit 1.09×,
disk 1.27× smaller, cold 0.97×; vs sccache, new worktree 13×; vs kache, new worktree 1.8× and edit
3.5×. Every row, including the ones sakofa loses (kache restores starship and difftastic faster;
typst edits are 30% slower than cargo), is in the scoreboard.

Design choices I'd like feedback on:

- **It never guesses.** cargo still resolves dependencies, features and profiles
  (`--unit-graph`), so sakofa compiles exactly the units cargo would. Anything it doesn't
  reproduce exactly goes to the real cargo: cross-compilation, LTO, `RUSTC_WRAPPER`, unusual
  config. If a crates.io crate ever fails to compile under sakofa (cargo never fails there), it
  treats that as its own bug and reruns the command with cargo.
- **Content, not mtimes.** Restores are verified by blake3 hashes of every input. Remote
  entries are untrusted until every blob matches.
- **Hardlinks, not copies.** The cache and each `target/` share bytes, so N worktrees cost
  about one for dependencies.

Two things you should know up front:

- **The plan comes from an unstable cargo interface:** `cargo --unit-graph -Z unstable-options`,
  with `RUSTC_BOOTSTRAP=1` set for that one call only (never for compiling your code). If cargo
  changes the format, sakofa stops being used and runs cargo instead: slower, not wrong.
- **The fallback catches failures, not stale results.** A restore can only be wrong through an
  input rustc doesn't report: a proc-macro or build script reading files undeclared, or (through
  a remote cache shared across machines) a different host C compiler used by a build script.
  cargo has the same blind spot for rebuilds. The exact key and everything outside it:
  https://github.com/aksh-b/sakofa/blob/main/docs/architecture.md

What it is not: not a faster compiler, not a new resolver, not Windows-native yet (it passes
through to cargo there). Prior art I learned from: sccache, kache, ccache's direct mode, Bazel
and Nix-style content addressing.

Repo, benchmark scripts and the full scoreboard: https://github.com/aksh-b/sakofa

---

## r/rust

**Title:** sakofa: every new worktree starts already built (a cargo drop-in for parallel
agents, branches and clones)

**Body:**

Five agents, five worktrees, one Rust repo: cargo compiles the project five times. In Akan,
*Sankofa* means "go back and fetch it"; sakofa does that for Rust, restoring any crate whose
inputs exactly match something already built.

Five agents on bottom (build, one-line edit, build), cargo / sccache / kache / **sakofa**:
508 / 222 / 44.7 / **4.3 s**; disk 6.7 / 6.9 / 6.1 / **3.7 GB** (`docs/fleet.md`, one run).

New worktree, cargo / sccache / kache / **sakofa**: ripgrep 9.8 / 6.9 / 0.46 / **0.29 s**, nushell
198 / 167 / 61 / **20 s**, typst 367 / 263 / 34 / **3.5 s**.

- `sakofa shim install` puts a `cargo` shim first in PATH, so agents and tools get it without
  prompt changes. `cargo clippy`, `fmt` and plugins still go straight to real cargo.
- vs sccache: sakofa also restores your workspace crates, final binaries and build-script
  results, keyed by exact source content, and hardlinks instead of copying.
- vs kache: faster new worktrees on 17 of 20 scoreboard repos (median 1.8×), edits at cargo
  speed once its background prewarm has run (median 3.5× faster than kache), less disk on most
  repos (kache wins on typst and nushell). kache is more mature and has S3/GCS remotes and
  C/C++ support.
- Known costs: an edit within seconds of a restore compiles that crate from scratch once (2.6 s
  vs cargo's 0.74 s on ripgrep; kache: 2.5 s). On big workspaces the prewarm takes minutes, so the
  first library edit is 2–3× cargo on nushell and typst. Cold builds about 3% slower. Cache size is
  bounded (versions per crate, LRU budget, `sakofa gc`).
- Up front: planning uses `cargo --unit-graph` (unstable, via `RUSTC_BOOTSTRAP=1` for that call
  only; a format change means fallback to cargo). And the fallback catches failures, not stale
  restores: inputs rustc doesn't report (undeclared file reads in proc-macros/build scripts, the
  host C compiler through a shared remote) are outside the key. Full list in
  `docs/architecture.md`.

Ask: try it on your repo and run `SAKOFA_LOG=1 sakofa build`. If it falls back to cargo, the
reason it prints is the most useful bug report.

---

## X (thread)

Post with the replay as a video: screen-record the 5-agent race on the website at real speed
(sakofa's agents finish at 4.3 s while cargo's bars barely move), about 15 s, then cut.

**1/** Five coding agents, five git worktrees, one Rust repo.

cargo: 508 seconds. Every worktree compiles everything again.
sakofa: 4.3 seconds.

sakofa is a drop-in for cargo that compiles each crate once and restores it everywhere.
⟨video⟩

**2/** How: before running rustc, sakofa hashes the exact invocation, every file rustc read (from
its own dep-info), the env it read and every dependency's identity. A match anywhere on the
machine is restored by hardlink. Any doubt, and it runs real cargo.

**3/** Same run, other tools: sccache 222 s, kache 44.7 s. Disk for the main checkout, five
worktrees and the cache: 3.7 GB vs cargo's 6.7 GB.

**4/** The honest part: the first edit right after a restore costs 2.6 s vs cargo's 2.1 s
(rustc's incremental state can't move between folders), and cold builds are about 3% slower.
Every number, including the losses: ⟨scoreboard link⟩

**5/** One command, and every agent gets it without prompt changes:
`cargo install --locked --git https://github.com/aksh-b/sakofa sakofa && sakofa shim install`
https://aksh-b.github.io/sakofa/

Rules for the X launch: post from your own account, reply to people's questions with numbers, no
paid boosts, no asking friends to like or repost en masse, no tagging people who haven't engaged.

## Pre-launch checklist

- [x] `docs/scoreboard.md` regenerated on the final code (2026-12-07); medians filled
- [ ] Optional first-person line in the Show HN draft: keep only if true, otherwise delete
- [x] First edit after a restore: background prewarm at idle priority, yielding to foreground
  builds (ties cargo 20 s after a restore on ripgrep and nushell; typst still 19.6 s vs 6.3 s)
- [x] Head-to-head vs kache 2.5 (`scripts/h2h.sh`, README table)
- [x] Library edits no longer drop downstream incremental state (was 6–9 s on ripgrep)
- [x] Partial warm hits investigated: starship rebuilds its own crate because shadow-rs writes the build time into it on every script run (cargo does the same; restoring it would ship a stale timestamp). difftastic: cc-rs output order and folder-named package ids fixed (8.5 s → 3.7 s); its own C build script still runs.
- [ ] macOS job green in CI
- [ ] Fallback reasons on the scoreboard reviewed (each is either intended or a filed issue)
- [ ] Prebuilt binaries for Linux x86_64/aarch64 and macOS (so trying it doesn't need a build)
- [ ] Repo social preview set to `assets/social-card.png`
- [ ] README "Where sakofa helps, and where it doesn't" reviewed: no claim beyond the numbers
