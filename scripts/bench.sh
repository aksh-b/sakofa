#!/usr/bin/env bash
# sakofa scoreboard: compares sakofa against cargo and any installed competitor on one project.
#
#   scripts/bench.sh <project-dir> [runs=3] [checkouts=3]
#
# Scenarios: cold build, warm-cache cold-target, no-op, leaf edit, check no-op,
# disk for N checkouts. Competitors are included only when found in PATH
# (sccache, kache as rustc wrappers; blaze, rune, mitts as cargo replacements).
# Writes a markdown table to stdout and raw numbers to bench-results.json.
set -euo pipefail

PROJ=$(cd "${1:?usage: bench.sh <project-dir> [runs] [checkouts]}" && pwd)
RUNS=${2:-3}
CHECKOUTS=${3:-3}
SAKOFA=${SAKOFA:-$(cd "$(dirname "$0")/.." && pwd)/target/release/sakofa}
case $SAKOFA in /*) ;; *) SAKOFA="$PWD/$SAKOFA" ;; esac   # scripts cd into temp projects
[ -x "$SAKOFA" ] || SAKOFA=$(cd "$(dirname "$0")/.." && pwd)/target/debug/sakofa
WORK=$(mktemp -d "${TMPDIR:-/tmp}/sakofa-bench.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
LEAF=${LEAF:-}
[ -n "$LEAF" ] || LEAF=$(find "$PROJ" -path "$PROJ/target" -prune -o -name main.rs -print | head -1)
[ -n "$LEAF" ] || LEAF=$(find "$PROJ" -path "$PROJ/target" -prune -o -name lib.rs -print | head -1)

now() { perl -MTime::HiRes=time -e 'printf "%.6f\n", time'; }
# median of RUNS timings of "$@"
timeit() {
  local ts=() i s e
  for ((i = 0; i < RUNS; i++)); do
    [ -n "${PREP:-}" ] && eval "$PREP"
    s=$(now); "$@" >/dev/null 2>&1 || { echo "FAIL"; return; }; e=$(now)
    ts+=("$(echo "$e - $s" | bc)")
  done
  printf '%s\n' "${ts[@]}" | sort -n | awk '{a[NR]=$1} END{printf "%.3f", a[int((NR+1)/2)]}'
}

# Wait (max 15 min) until no sakofa background prewarm is alive, without touching target/.
settle() {
  local i f pid
  sleep 2  # a prewarm starts just after the build returns: give it time to take its lock
  for ((i = 0; i < 900; i++)); do
    pid=""; for f in "$SAKOFA_CACHE_DIR"/locks/*.pid; do [ -f "$f" ] || continue
      kill -0 "$(cat "$f" 2>/dev/null)" 2>/dev/null && pid=1; done
    [ -z "$pid" ] && return 0; sleep 1
  done
  echo "warning: sakofa prewarm still running after 15 min" >&2
}

# Tool table: name | build command | needs-env
declare -a NAMES=(cargo sakofa) CMDS=("cargo build" "$SAKOFA build")
command -v sccache >/dev/null && NAMES+=(sccache) && CMDS+=("env RUSTC_WRAPPER=sccache cargo build")
command -v kache >/dev/null && NAMES+=(kache) && CMDS+=("env RUSTC_WRAPPER=kache cargo build")
command -v blaze >/dev/null && NAMES+=(blaze) && CMDS+=("blaze build")
command -v rune >/dev/null && NAMES+=(rune) && CMDS+=("rune build")
command -v mitts >/dev/null && NAMES+=(mitts) && CMDS+=("mitts build")

cd "$PROJ"
export SAKOFA_CACHE_DIR="$WORK/sakofa-cache" SCCACHE_DIR="$WORK/sccache" KACHE_CACHE_DIR="$WORK/kache" KACHE_RUNTIME_DIR="$WORK/kache-run"
declare -A R
for k in "${!NAMES[@]}"; do
  n=${NAMES[$k]}; c=${CMDS[$k]}
  echo "benchmarking $n ..." >&2
  # sccache keeps a server holding its cache open: restart it so "cold" is really cold.
  STOP=""; [ "$n" = sccache ] && STOP="sccache --stop-server >/dev/null 2>&1;"
  # sakofa may have a background prewarm writing into target/: stop it before deleting target/.
  SETTLE=""; [ "$n" = sakofa ] && SETTLE="$SAKOFA clean -q >/dev/null 2>&1;"
  [ "$n" = kache ] && STOP="kache daemon stop >/dev/null 2>&1;"
  # 1. cold: empty target and empty caches
  PREP="$STOP $SETTLE rm -rf target '$WORK/sakofa-cache' '$WORK/sccache' '$WORK/kache'" R[$n,cold]=$(timeit $c)
  # 2. warm cache, cold target (second checkout / CI / branch switch)
  $c >/dev/null 2>&1 || true
  PREP="$SETTLE rm -rf target" R[$n,warm]=$(timeit $c)
  # 3. no-op, once background work (sakofa's prewarm) has finished: a settled checkout
  $c >/dev/null 2>&1 || true
  WAIT=""; [ "$n" = sakofa ] && WAIT="settle;"
  PREP="$WAIT" R[$n,noop]=$(timeit $c)
  # 4. leaf edit
  cp "$LEAF" "$WORK/leaf.bak"
  PREP="$WAIT echo '// bench edit' >> '$LEAF'" R[$n,edit]=$(timeit $c)
  cp "$WORK/leaf.bak" "$LEAF"
  $c >/dev/null 2>&1 || true
  # 5. disk for N checkouts sharing one cache
  eval "$SETTLE"; rm -rf target
  for ((i = 0; i < CHECKOUTS; i++)); do
    rm -rf "$WORK/co$i"; mkdir -p "$WORK/co$i"
    (cd "$PROJ" && tar --exclude=./target -cf - .) | (cd "$WORK/co$i" && tar -xf -)
    (cd "$WORK/co$i" && $c >/dev/null 2>&1) || true
  done
  sleep 2  # let background work (sakofa prewarm, kache daemon) settle before measuring disk
  [ "$n" = sakofa ] && settle
  R[$n,disk]=$({ du -scm "$WORK"/co* "$WORK/sakofa-cache" "$WORK/sccache" "$WORK/kache" 2>/dev/null || true; } | tail -1 | cut -f1)
  rm -rf "$WORK"/co*
done

best() { # lowest value among tools for scenario $1
  local b="" v
  for n in "${NAMES[@]}"; do v=${R[$n,$1]}; [ "$v" = FAIL ] && continue
    if [ -z "$b" ] || (( $(echo "$v < $b" | bc) )); then b=$v; fi; done; echo "$b"
}
echo
echo "| scenario | $(IFS='|'; echo "${NAMES[*]}" | sed 's/|/ | /g') |"
echo "|---|$(for _ in "${NAMES[@]}"; do printf -- '---|'; done)"
for s in cold warm noop edit disk; do
  unit=s; [ $s = disk ] && unit=MB
  b=$(best $s); row="| $s ($unit) |"
  for n in "${NAMES[@]}"; do v=${R[$n,$s]}; [ "$v" = "$b" ] && v="**$v**"; row+=" $v |"; done
  echo "$row"
done
missing=(); for t in sccache kache blaze rune mitts; do command -v $t >/dev/null || missing+=($t); done
[ ${#missing[@]} -gt 0 ] && echo && echo "_not installed (not measured): ${missing[*]}_"
{
  echo "{"; first=1
  for key in "${!R[@]}"; do [ $first = 1 ] || echo ","; first=0; printf '  "%s": "%s"' "$key" "${R[$key]}"; done
  echo; echo "}"
} > "${RESULTS_JSON:-$OLDPWD/bench-results.json}" 2>/dev/null || true
command -v sccache >/dev/null && sccache --stop-server >/dev/null 2>&1 || true
command -v kache >/dev/null && kache daemon stop >/dev/null 2>&1 || true
