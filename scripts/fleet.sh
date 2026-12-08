#!/usr/bin/env bash
# Agent fleet: N coding agents, each in its own git worktree of one repo, all started at once.
# This is what parallel agent tools do (one worktree per agent), measured end to end.
#
#   scripts/fleet.sh <git-repo> <leaf-file> [agents] [tools...]
#
# Per tool, with its own empty cache:
#   main     cold build of your main checkout (you have been working here; it is built)
#   fleet    N `git worktree add` checkouts, started together. Each agent builds, makes a
#            one-line edit to <leaf-file> and builds again ("first green build after an edit").
#            Reported: wall time until every agent is done, the median agent, the slowest agent.
#   disk     main + all worktrees + the tool's cache, MB (hardlinks counted once)
#
# Every tool runs with its defaults. Nothing else should be building on the machine.
# Tools: cargo sccache kache sakofa (default: those installed). Results: markdown on stdout,
# JSON to $RESULTS_JSON if set.
set -uo pipefail
PROJ=$(cd "${1:?usage: fleet.sh <git-repo> <leaf-file> [agents] [tools...]}" && pwd); LEAF=${2:?leaf file}
N=${3:-5}; shift $(($# < 3 ? $# : 3))
ROOT=$(cd "$(dirname "$0")/.." && pwd)
SAKOFA=${SAKOFA:-$ROOT/target/release/sakofa}
case $SAKOFA in /*) ;; *) SAKOFA="$PWD/$SAKOFA" ;; esac   # scripts cd into temp projects
TOOLS=("$@"); [ ${#TOOLS[@]} -gt 0 ] || { TOOLS=(cargo); for t in sccache kache; do command -v $t >/dev/null && TOOLS+=($t); done; TOOLS+=(sakofa); }
W=$(mktemp -d "${TMPDIR:-/tmp}/sakofa-fleet.XXXXXX"); trap 'rm -rf "$W"' EXIT

now() { perl -MTime::HiRes=time -e 'printf "%.3f\n", time'; }
sub() { echo "$1 - $2" | bc; }
# Wait for sakofa's background prewarm (if any) so disk is measured on settled checkouts.
settle() {
  local i f pid; sleep 2
  for ((i = 0; i < 900; i++)); do
    pid=""; for f in "$1"/locks/*.pid; do [ -f "$f" ] || continue
      kill -0 "$(cat "$f" 2>/dev/null)" 2>/dev/null && pid=1; done
    [ -z "$pid" ] && return 0; sleep 1
  done
}

declare -A R
for tool in "${TOOLS[@]}"; do
  echo "== $tool ($N agents)" >&2
  C="$W/$tool"; mkdir -p "$C"
  case $tool in
    cargo) B=(cargo build) ;;
    sccache) B=(env RUSTC_WRAPPER=sccache SCCACHE_DIR="$C/cache" cargo build); sccache --stop-server >/dev/null 2>&1 ;;
    kache) B=(env RUSTC_WRAPPER=kache KACHE_CACHE_DIR="$C/cache" KACHE_RUNTIME_DIR="$C/run" cargo build) ;;
    sakofa) B=(env SAKOFA_CACHE_DIR="$C/cache" SAKOFA_STATS=1 "$SAKOFA" build) ;;
  esac
  git clone -q "$PROJ" "$C/main"
  cd "$C/main"
  s=$(now); "${B[@]}" >"$C/main.log" 2>&1 && R[$tool,main]=$(sub "$(now)" "$s") || R[$tool,main]=FAIL
  [ "$tool" = sakofa ] && settle "$C/cache"
  for ((i = 1; i <= N; i++)); do git -C "$C/main" worktree add -q --detach "$C/agent-$i"; done

  s0=$(now)
  for ((i = 1; i <= N; i++)); do
    (
      cd "$C/agent-$i"; s=$(now)
      if "${B[@]}" >"$C/agent-$i.log" 2>&1; then
        b=$(sub "$(now)" "$s")
        echo "fn _fleet_edit_$i() {}" >> "$LEAF"
        if "${B[@]}" >>"$C/agent-$i.log" 2>&1; then echo "$b $(sub "$(now)" "$s")" > "$C/r$i"
        else echo "$b FAIL" > "$C/r$i"; fi
      else echo "FAIL FAIL" > "$C/r$i"; fi
    ) &
  done
  wait
  R[$tool,wall]=$(sub "$(now)" "$s0")

  # Median and slowest agent, for the first build and for first-build-after-edit.
  read -r R[$tool,build_med] R[$tool,build_max] R[$tool,ready_med] R[$tool,ready_max] R[$tool,fails] < <(
    cat "$C"/r[0-9]* | python3 -c '
import sys, statistics as st
rows = [l.split() for l in sys.stdin if l.strip()]
ok = [r for r in rows if "FAIL" not in r]
f = sum(1 for r in rows if "FAIL" in r)
if not ok: print("FAIL FAIL FAIL FAIL", f); sys.exit()
b = [float(r[0]) for r in ok]; d = [float(r[1]) for r in ok]
print(f"{st.median(b):.2f} {max(b):.2f} {st.median(d):.2f} {max(d):.2f} {f}")')
  # Per agent [first build, build + edit + build], for replays.
  R[$tool,per]=$(for ((i = 1; i <= N; i++)); do read -r a b < "$C/r$i"; printf '[%s,%s]' "${a/FAIL/null}" "${b/FAIL/null}"; done | sed 's/\]\[/],[/g')

  [ "$tool" = sakofa ] && settle "$C/cache"
  sync; R[$tool,disk]=$(du -scm "$C" 2>/dev/null | tail -1 | cut -f1)
  [ "$tool" = sakofa ] && grep -ho 'sakofa: [^]]*' "$C"/agent-*.log | sort | uniq -c | sed 's/^/   /' >&2
  [ "${R[$tool,fails]}" != 0 ] && echo "   $tool: ${R[$tool,fails]} agent(s) failed; logs in $C (kept)" >&2 && trap - EXIT
  [ "$tool" = sccache ] && sccache --stop-server >/dev/null 2>&1
  [ "$tool" = kache ] && KACHE_RUNTIME_DIR="$C/run" kache daemon stop >/dev/null 2>&1
  cd "$W"; [ "${R[$tool,fails]}" = 0 ] && rm -rf "$C"
done

ROWS=(main wall build_med build_max ready_med ready_max disk)
declare -A LABEL=([main]="main checkout, cold build (s)" [wall]="fleet: all $N agents done (s)"
  [build_med]="agent first build, median (s)" [build_max]="agent first build, slowest (s)"
  [ready_med]="agent build + edit + build, median (s)" [ready_max]="agent build + edit + build, slowest (s)"
  [disk]="disk: main + $N worktrees + cache (MB)")
printf '| %s |' "$(basename "$PROJ"), $N agents"; for t in "${TOOLS[@]}"; do printf ' %s |' "$t"; done; echo
printf '|---|'; for _ in "${TOOLS[@]}"; do printf -- '---|'; done; echo
for r in "${ROWS[@]}"; do
  printf '| %s |' "${LABEL[$r]}"; for t in "${TOOLS[@]}"; do printf ' %s |' "${R[$t,$r]}"; done; echo
done
if [ -n "${RESULTS_JSON:-}" ]; then
  { echo "{\"repo\":\"$(basename "$PROJ")\",\"commit\":\"$(git -C "$PROJ" rev-parse --short HEAD)\",\"agents\":$N,\"threads\":$(nproc),\"tools\":{"
    sep=""; for t in "${TOOLS[@]}"; do printf '%s"%s":{' "$sep" "$t"; s2=""
      for r in "${ROWS[@]}"; do v=${R[$t,$r]}; [[ $v =~ ^[0-9.]+$ ]] || v="\"$v\""; printf '%s"%s":%s' "$s2" "$r" "$v"; s2=","; done
      printf ',"per_agent":[%s]}' "${R[$t,per]}"; sep=","; done; echo "}}"; } > "$RESULTS_JSON"
fi
