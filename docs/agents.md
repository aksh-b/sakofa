# sakofa for AI coding agents and parallel worktrees

Agent workflows (Claude Code, Cursor, Codex, Aider, your own scripts) give each task its own
`git worktree` or fresh clone, so several sessions can work at once without stepping on each
other. With plain cargo, every worktree starts with an empty `target/` and recompiles the whole
project, including every dependency, before the agent can run a single test.

sakofa removes that cost. A worktree's first build restores every crate whose inputs already exist
in the machine-wide cache, verified by hashing every file rustc read. It compiles only what the
task actually changed.

Five agents started together on bottom, each building, editing a line and building again
([`docs/fleet.md`](fleet.md)): **508 s with cargo, 4.3 s with sakofa**, on 3.7 GB of disk instead
of 6.7 GB. sccache: 222 s. kache: 44.7 s.

| ripgrep, 8 threads | cargo | sakofa |
|---|---|---|
| first build in a new worktree | 9.7 s | 0.26 s |
| disk for 2 worktrees | 792 MB | 546 MB |

## Setup (once per machine)

```bash
cargo install --locked --git https://github.com/aksh-b/sakofa sakofa
sakofa shim install ~/.local/bin       # `cargo` now routes through sakofa
export PATH="$HOME/.local/bin:$PATH" # put this before ~/.cargo/bin in your shell profile
```

The shim is the important part. Agents run `cargo build` and `cargo test` on their own; with the
shim they get sakofa without any prompt changes. Anything sakofa doesn't handle natively (`cargo
clippy`, `cargo fmt`, `cargo add`, plugins, `--message-format=json` from editors) goes straight to
the real cargo, unchanged. Remove the shim with `rm ~/.local/bin/cargo`.

All worktrees share one cache automatically (`~/.cache/sakofa`, override with `SAKOFA_CACHE_DIR`).
There's nothing to configure per worktree.

## Without the shim: tell the agent

If you'd rather not shadow `cargo`, add this to the repo's agent instructions (`CLAUDE.md`,
`AGENTS.md`, `.cursorrules`, ...):

```markdown
## Building
Use `sakofa` instead of `cargo` for `build`, `check`, `test` and `run` (same flags). It restores
anything already compiled in another worktree. All other cargo commands work through `sakofa` too.
```

## Recommended settings for many parallel sessions

- **Cache budget:** each version of each crate is stored once, with at most 4 versions kept per
  crate. Set the total budget with `SAKOFA_CACHE_MAX` (default `20G`). Least-recently-used entries
  are pruned automatically. Check usage with `sakofa du`.
- **Clean up old worktrees:** `sakofa gc --older-than 7d` also sweeps stale artifacts in the current
  project's `target/`.
- **Concurrency:** sessions building at the same time is fine. Cache entries are written
  atomically (temp dir + rename), and a crate being built in two worktrees at once is simply
  stored by whichever finishes first.
- **Team / CI:** point `SAKOFA_REMOTE` at a shared `file://` path or an HTTP(S) endpoint so agent
  sandboxes on other machines start warm. Only trusted CI should set `SAKOFA_REMOTE_WRITE=1`.

## What to expect

- The first build of a **new worktree** is near-instant for code that exists elsewhere on the
  machine. Build scripts of your own crates still run (usually milliseconds).
- An agent's **edit-test loop** inside a worktree runs at cargo speed. sakofa doesn't make a fresh
  compile faster.
- After a build that restored workspace crates, sakofa recompiles them in the background at low
  priority so rustc has incremental state for this worktree (ripgrep: about 5 s). Agents usually
  spend that long reading code before the first edit; an edit after it costs the same as with
  cargo (ripgrep 0.54 s vs 0.55 s). An edit made sooner compiles the restored crate from scratch
  once (ripgrep 2.7 s vs 0.56 s). kache 2.5 measures the same 2.6 s right after a restore and
  1.9 s after 20 s idle (`scripts/h2h.sh`).
- Many sessions at once: sakofa builds of the same `target/` dir take turns (like cargo's lock); a
  build stops any background prewarm there first. `SAKOFA_PREWARM=0` turns prewarming off.
- If anything about the project is outside what sakofa reproduces exactly (cross-compilation, LTO,
  `RUSTC_WRAPPER`, unusual config), sakofa runs cargo instead. `SAKOFA_LOG=1` prints why.

## Verifying it's working

```bash
SAKOFA_STATS=1 cargo build   # with the shim; otherwise `sakofa build`
#    Finished `dev` profile [...] in 0.26s [sakofa: 2 built, 0 fresh, 61 from cache (0 remote)]
```
