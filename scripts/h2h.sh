#!/usr/bin/env bash
# Head-to-head on the parallel-worktree workflow (what agents do), every tool with its defaults
# and its own empty cache:
#
#   scripts/h2h.sh <project-dir> <leaf-file> <lib-file> [tools...]
#
# Sequence per tool, timing each step:
#   cold      build in checkout A (empty target, empty cache)
#   worktree  build in a new checkout B (empty target, warm cache)
#   edit-now  unique edit to <leaf-file> in B, build immediately
#   idle      wait 20 s (background work such as sakofa's prewarm may run)
#   edit-idle a new checkout C, build, wait 20 s, then a unique edit to <leaf-file>
#   lib-edit  unique edit to <lib-file> in C, build (crates downstream must recompile)
#   lib-edit2 a second unique edit to <lib-file>
#   noop      build again
#   disk      A + B + C + cache, MB
# Tools: cargo sccache kache sakofa (default: those installed).
set -uo pipefail
PROJ=$(cd "${1:?usage: h2h.sh <project> <leaf> <lib> [tools]}" && pwd); LEAF=$2; LIB=$3; shift 3
ROOT=$(cd "$(dirname "$0")/.." && pwd)
SAKOFA=${SAKOFA:-$ROOT/target/release/sakofa}
case $SAKOFA in /*) ;; *) SAKOFA="$PWD/$SAKOFA" ;; esac   # scripts cd into temp projects
TOOLS=("$@"); [ ${#TOOLS[@]} -gt 0 ] || { TOOLS=(cargo); for t in sccache kache; do command -v $t >/dev/null && TOOLS+=($t); done; TOOLS+=(sakofa); }
W=$(mktemp -d "${TMPDIR:-/tmp}/sakofa-h2h.XXXXXX"); trap 'rm -rf "$W"' EXIT
IDLE=${IDLE:-20}

now() { perl -MTime::HiRes=time -e 'printf "%.6f\n", time'; }
t() { local s e; s=$(now); "$@" >/dev/null 2>&1 || { echo FAIL; return; }; e=$(now); printf '%.2f' "$(echo "$e - $s" | bc)"; }
uedit() { echo "fn _h2h_$(date +%s%N)() {}" >> "$1"; }
checkout() { mkdir -p "$1"; (cd "$PROJ" && tar --exclude=./target -cf - .) | (cd "$1" && tar -xf -); }

declare -A R
for tool in "${TOOLS[@]}"; do
  echo "== $tool" >&2
  C="$W/$tool"; mkdir -p "$C"
  case $tool in
    cargo) B=(cargo build) ;;
    sccache) B=(env RUSTC_WRAPPER=sccache SCCACHE_DIR="$C/cache" cargo build); sccache --stop-server >/dev/null 2>&1 ;;
    kache) B=(env RUSTC_WRAPPER=kache KACHE_CACHE_DIR="$C/cache" KACHE_RUNTIME_DIR="$C/run" cargo build) ;;
    sakofa) B=(env SAKOFA_CACHE_DIR="$C/cache" "$SAKOFA" build) ;;
  esac
  checkout "$C/a"; checkout "$C/b"; checkout "$C/c"
  cd "$C/a"; R[$tool,cold]=$(t "${B[@]}")
  cd "$C/b"; R[$tool,worktree]=$(t "${B[@]}")
  uedit "$LEAF"; R[$tool,edit-now]=$(t "${B[@]}")
  cd "$C/c"; "${B[@]}" >/dev/null 2>&1; sleep "$IDLE"
  uedit "$LEAF"; R[$tool,edit-idle]=$(t "${B[@]}")
  uedit "$LIB"; R[$tool,lib-edit]=$(t "${B[@]}")
  uedit "$LIB"; R[$tool,lib-edit2]=$(t "${B[@]}")
  R[$tool,noop]=$(t "${B[@]}")
  sleep 2
  R[$tool,disk]=$(du -scm "$C" 2>/dev/null | tail -1 | cut -f1)
  [ "$tool" = sccache ] && sccache --stop-server >/dev/null 2>&1
  [ "$tool" = kache ] && KACHE_RUNTIME_DIR="$C/run" kache daemon stop >/dev/null 2>&1
  [ "$tool" = sakofa ] && for d in a b c; do (cd "$C/$d" && "$SAKOFA" clean -q >/dev/null 2>&1); done
  cd "$W"; rm -rf "$C"
done

S=(cold worktree edit-now edit-idle lib-edit lib-edit2 noop disk)
echo "| step | ${TOOLS[*]} |" | sed 's/ /\ |\ /g; s/| step |/| step |/' | sed 's/|\ |/|/g'
printf '|---|'; for _ in "${TOOLS[@]}"; do printf -- '---|'; done; echo
for s in "${S[@]}"; do
  row="| $s |"
  for tool in "${TOOLS[@]}"; do row+=" ${R[$tool,$s]} |"; done
  echo "$row"
done
