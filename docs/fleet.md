# Agent fleet benchmark

What parallel coding agents do: one `git worktree` per agent, all started at once, on a repo
whose main checkout is already built. Measured with [`scripts/fleet.sh`](../scripts/fleet.sh).

```bash
scripts/fleet.sh <git-repo> <leaf-file> [agents] [tools...]
RESULTS_JSON=fleet.json scripts/fleet.sh ~/src/bottom src/bin/main.rs 5
```

Per tool, each with its defaults and its own empty cache:

1. Clone the repo and build it cold (your main checkout).
2. `git worktree add` five checkouts and start five agents together. Each one builds, appends a
   one-line function to the leaf file and builds again.
3. Record the wall time until every agent is done, each agent's times, and the disk used by the
   main checkout, the worktrees and the tool's cache (hardlinks counted once).

## bottom, 5 agents (2026-12-08)

[ClementTsang/bottom](https://github.com/ClementTsang/bottom) @e77a635, one run, 8-thread Linux
machine, dev profile, nothing else building.

| bottom, 5 agents | cargo | sccache | kache | sakofa |
|---|---|---|---|---|
| main checkout, cold build | 107.9 s | 106.9 s | 114.2 s | 107.3 s |
| all 5 agents done | 508.0 s | 222.1 s | 44.7 s | **4.3 s** |
| agent first build, median | 505.8 s | 220.8 s | 38.5 s | **1.5 s** |
| edit + rebuild, per-agent median | 2.1 s | **0.9 s** | 6.1 s | 2.6 s |
| disk: main + 5 worktrees + cache | 6.7 GB | 6.9 GB | 6.1 GB | **3.7 GB** |

Reading it:

- **cargo:** five worktrees are five full builds sharing eight threads, so the fleet takes about
  as long as five builds in a row (5 × 108 s = 540 s).
- **sakofa:** each agent restores 167 units built by the main checkout and runs 5 build scripts
  (first build 1.5 s). The edit then recompiles the edited crate from scratch, because rustc's
  incremental state can't move between checkouts and the background prewarm hasn't run yet:
  2.6 s against cargo's 2.1 s.
- **kache** restores most crates but serializes on its daemon (four agents waited 38 s, one got
  through in 3.5 s), and its edits are the slowest.
- **sccache** caches registry crates only, so each agent still compiles bottom's own crates.

Raw per-agent times, `[first build, build + edit + build]` in seconds:

```json
{"cargo":  [[505.77,507.89],[506.33,507.91],[506.11,507.90],[505.76,507.87],[505.22,507.94]],
 "sccache":[[220.20,221.46],[221.26,222.07],[213.78,220.25],[220.81,221.74],[221.40,222.08]],
 "kache":  [[38.45,44.55],[38.45,44.35],[38.45,44.36],[3.51,12.60],[38.37,44.68]],
 "sakofa": [[1.67,4.29],[1.45,3.81],[1.59,4.18],[1.45,4.09],[1.52,4.16]]}
```

One run, not a median: the gaps are far larger than run-to-run noise, but rerun it on your
machine before quoting a ratio as exact.
