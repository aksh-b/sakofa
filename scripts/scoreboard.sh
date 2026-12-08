#!/usr/bin/env bash
# Public scoreboard: run scripts/bench.sh on many popular repos and render docs/scoreboard.md.
#
#   scripts/scoreboard.sh [repos-file] [runs=1] [checkouts=2]
#
# For every repo it records: cold / warm-cache / no-op / edit times and disk for cargo, sakofa and
# every competitor installed (sccache, kache, ...), plus whether sakofa ran natively or fell back to
# cargo (and why). Work happens under $SCOREBOARD_DIR (default ~/.cache/sakofa-scoreboard).
set -uo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
REPOS=${1:-$ROOT/scripts/scoreboard-repos.txt}
RUNS=${2:-1}
CHECKOUTS=${3:-2}
SAKOFA=${SAKOFA:-$ROOT/target/release/sakofa}
case $SAKOFA in /*) ;; *) SAKOFA="$PWD/$SAKOFA" ;; esac   # scripts cd into temp projects
DIR=${SCOREBOARD_DIR:-$HOME/.cache/sakofa-scoreboard}
OUT=$ROOT/docs
mkdir -p "$DIR/repos" "$DIR/results" "$DIR/work" "$OUT"
export SAKOFA

while read -r repo leaf; do
  [[ -z "$repo" || "$repo" == \#* ]] && continue
  name=${repo#*/}; src="$DIR/repos/$name"; res="$DIR/results/$name"
  if [ -f "$res.json" ] && [ -z "${FORCE:-}" ]; then echo "skip $repo (done)"; continue; fi
  echo "=== $repo"
  [ -d "$src" ] || git clone -q --depth 1 "https://github.com/$repo" "$src" || { echo "clone failed" > "$res.err"; continue; }
  (cd "$src" && rev=$(git rev-parse --short HEAD) && echo "$rev" > "$res.rev")
  (cd "$src" && [ -f Cargo.lock ] || cargo generate-lockfile -q)
  # Native or fallback? (fallback = sakofa handed the whole command to cargo; never worse, never faster)
  (cd "$src" && rm -rf target && SAKOFA_LOG=1 SAKOFA_CACHE_DIR="$DIR/work/probe-cache" "$SAKOFA" build -q > "$res.probe" 2>&1; echo "exit=$?" >> "$res.probe")
  rm -rf "$DIR/work/probe-cache" "$src/target"
  LEAF=${leaf:+$src/$leaf} RESULTS_JSON="$res.json" TMPDIR="$DIR/work" \
    "$ROOT/scripts/bench.sh" "$src" "$RUNS" "$CHECKOUTS" > "$res.md" 2> "$res.log"
  rm -rf "$src/target"
done < "$REPOS"

python3 - "$DIR/results" "$OUT" "$REPOS" <<'PY'
import json, os, re, statistics, sys, datetime
res_dir, out_dir, repos_file = sys.argv[1:4]
repos = [l.split()[0] for l in open(repos_file) if l.strip() and not l.startswith('#')]
rows, ratios = [], {}
tools_seen = ['cargo', 'sakofa']
scen = ['cold', 'warm', 'noop', 'edit', 'disk']
native_n = 0
for repo in repos:
    name = repo.split('/')[1]
    p = os.path.join(res_dir, name)
    if not os.path.exists(p + '.json'):
        rows.append((repo, None, 'not run', ''))
        continue
    r = json.load(open(p + '.json'))
    probe = open(p + '.probe').read() if os.path.exists(p + '.probe') else ''
    m = re.search(r'delegating to cargo: (.*)', probe)
    mode = 'fallback: ' + m.group(1) if m else ('native' if 'exit=0' in probe else 'build failed')
    # Never publish this machine's paths.
    mode = mode.replace(os.path.join(os.path.dirname(res_dir), 'repos') + '/', '').replace(os.path.expanduser('~'), '~')
    native_n += mode == 'native'
    rev = open(p + '.rev').read().strip() if os.path.exists(p + '.rev') else ''
    for k in r:
        t = k.split(',')[0]
        if t not in tools_seen: tools_seen.append(t)
    rows.append((repo, r, mode, rev))
    for s in scen:
        for t in tools_seen:
            if t == 'sakofa': continue
            try:
                a, g = float(r[f'{t},{s}']), float(r[f'sakofa,{s}'])
                if g > 0: ratios.setdefault((t, s), []).append(a / g)
            except (KeyError, ValueError):
                pass

def cell(r, t, s):
    v = r.get(f'{t},{s}', '–') if r else '–'
    return v

L = []
L.append('# sakofa scoreboard\n')
L.append(f'Generated {datetime.date.today()} by `scripts/scoreboard.sh` on one Linux machine '
         f'({os.cpu_count()} threads), dev profile, default features. Times in seconds, disk in MB. '
         'Every number is reproducible: rerun the script.\n')
L.append('Scenarios: **cold** = empty target and caches · **warm** = empty `target/` but caches '
         'kept (new worktree, fresh clone, CI with cache) · **noop** = nothing changed · '
         '**edit** = one-line edit to the leaf file listed in `scripts/scoreboard-repos.txt` · '
         '**disk** = total for 2 checkouts plus caches.\n')
L.append('## Summary\n')
L.append(f'sakofa ran **natively on {native_n} of {sum(1 for r in rows if r[1])}** repos; the rest '
         'were handed to cargo by the fail-safe (same speed as cargo, listed below with the reason).\n')
L.append('Median speedup of sakofa (other tool time ÷ sakofa time; >1 means sakofa is faster, '
         'for disk: other size ÷ sakofa size):\n')
L.append('| vs | ' + ' | '.join(scen) + ' |')
L.append('|---|' + '---|' * len(scen))
for t in tools_seen:
    if t == 'sakofa': continue
    vals = []
    for s in scen:
        x = ratios.get((t, s))
        vals.append(f'{statistics.median(x):.2f}× (n={len(x)})' if x else '–')
    L.append(f'| {t} | ' + ' | '.join(vals) + ' |')
missing = [t for t in ['sccache', 'kache', 'blaze', 'rune', 'mitts'] if t not in tools_seen]
if missing:
    L.append(f'\nNot installed, not measured: {", ".join(missing)}. CI caches such as '
             'Swatinem/rust-cache only exist inside GitHub Actions and are not comparable locally.\n')
L.append('\n## Per repository\n')
for s in scen:
    L.append(f'\n### {s}\n')
    L.append('| repo | ' + ' | '.join(tools_seen) + ' | sakofa mode |')
    L.append('|---|' + '---|' * (len(tools_seen) + 1))
    for repo, r, mode, rev in rows:
        vals = [cell(r, t, s) for t in tools_seen]
        try:
            nums = [float(v) for v in vals]
            b = min(nums)
            vals = [f'**{v}**' if float(v) == b else v for v in vals]
        except ValueError:
            pass
        L.append(f'| [{repo}](https://github.com/{repo}) {("@" + rev) if rev else ""} | ' + ' | '.join(vals) + f' | {mode} |')
open(os.path.join(out_dir, 'scoreboard.md'), 'w').write('\n'.join(L) + '\n')
json.dump({repo: {'mode': mode, 'rev': rev, 'results': r} for repo, r, mode, rev in rows},
          open(os.path.join(out_dir, 'scoreboard.json'), 'w'), indent=1)
print('\n'.join(L[:20]))
PY
