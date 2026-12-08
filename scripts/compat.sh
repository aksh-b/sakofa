#!/usr/bin/env bash
# Compatibility suite: builds fixture projects with sakofa and asserts cargo-identical behaviour
# (outputs, rebuild triggers, exit codes, fallback routing, cache sharing, remote integrity).
#
#   scripts/compat.sh            # uses target/debug/sakofa (or $SAKOFA)
set -uo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
SAKOFA=${SAKOFA:-$ROOT/target/debug/sakofa}
case $SAKOFA in /*) ;; *) SAKOFA="$PWD/$SAKOFA" ;; esac   # scripts cd into temp projects
W=$(mktemp -d "${TMPDIR:-/tmp}/sakofa-compat.XXXXXX")
trap 'rm -rf "$W"' EXIT
export SAKOFA_CACHE_DIR="$W/cache"
export SAKOFA_PREWARM=0   # background prewarm is tested in its own section only
PASS=0; FAIL=0
# Portable helpers (GNU and BSD/macOS userlands).
sedi() { if sed --version >/dev/null 2>&1; then sed -i "$@"; else sed -i '' "$@"; fi; }
now_ms() { perl -MTime::HiRes=time -e 'printf "%d\n", time * 1000'; }
check() { # name expected actual
  if [ "$2" == "$3" ]; then PASS=$((PASS + 1)); echo "ok   $1"
  else FAIL=$((FAIL + 1)); echo "FAIL $1"; echo "     expected: $2"; echo "     actual:   $3"; fi
}

# ---------- fixture: workspace with path dep, build script, features, integration test ----------
mkdir -p "$W/ws/app/src" "$W/ws/app/tests" "$W/ws/util/src" && cd "$W/ws"
cat > Cargo.toml <<'E'
[workspace]
members = ["app", "util"]
resolver = "2"
E
cat > util/Cargo.toml <<'E'
[package]
name = "util"
version = "0.2.0"
edition = "2021"
[features]
loud = []
E
cat > util/build.rs <<'E'
fn main() {
    println!("cargo::rerun-if-changed=data.txt");
    println!("cargo::rerun-if-env-changed=UTIL_MSG");
    println!("cargo::rustc-check-cfg=cfg(from_build)");
    println!("cargo::rustc-cfg=from_build");
    let d = std::fs::read_to_string("data.txt").unwrap();
    let msg = std::env::var("UTIL_MSG").unwrap_or("none".into());
    let out = std::env::var("OUT_DIR").unwrap();
    std::fs::write(format!("{out}/gen.rs"), format!("pub const DATA: &str = {:?}; pub const MSG: &str = {:?};", d.trim(), msg)).unwrap();
}
E
echo v1 > util/data.txt
cat > util/src/lib.rs <<'E'
include!(concat!(env!("OUT_DIR"), "/gen.rs"));
#[cfg(from_build)] pub fn tag() -> &'static str { if cfg!(feature = "loud") { "LOUD" } else { "quiet" } }
/// ```
/// assert_eq!(util::tag().len(), 5);
/// ```
pub fn doc() {}
E
cat > app/Cargo.toml <<'E'
[package]
name = "app"
version = "0.1.0"
edition = "2021"
[dependencies]
util = { path = "../util" }
E
echo 'fn main(){ println!("{} {} {} {}", util::DATA, util::MSG, util::tag(), env!("CARGO_PKG_VERSION")); }' > app/src/main.rs
echo '#[test] fn runs() { let o = std::process::Command::new(env!("CARGO_BIN_EXE_app")).output().unwrap(); assert!(o.stdout.starts_with(b"v")); }' > app/tests/cli.rs
cargo generate-lockfile --offline -q 2>/dev/null || cargo generate-lockfile -q

check "build+run" "v1 none quiet 0.1.0" "$($SAKOFA run -q -p app 2>/dev/null)"
echo v2 > util/data.txt
check "rerun-if-changed" "v2 none quiet 0.1.0" "$($SAKOFA run -q -p app 2>/dev/null)"
check "rerun-if-env-changed" "v2 hey quiet 0.1.0" "$(UTIL_MSG=hey $SAKOFA run -q -p app 2>/dev/null)"
check "env reverted" "v2 none quiet 0.1.0" "$($SAKOFA run -q -p app 2>/dev/null)"
check "feature flag" "v2 none LOUD 0.1.0" "$($SAKOFA run -q -p app --features util/loud 2>/dev/null)"
sedi 's/0.1.0/0.1.1/' app/Cargo.toml
check "manifest version change" "v2 none quiet 0.1.1" "$($SAKOFA run -q -p app 2>/dev/null)"
$SAKOFA build -q 2>/dev/null
check "uplifted binary" "v2 none quiet 0.1.1" "$(./target/debug/app)"
$SAKOFA test -q >/dev/null 2>&1; check "test passes (unit+integration+doc)" "0" "$?"
$SAKOFA test -q -p util --doc >/dev/null 2>&1; check "doctest only" "0" "$?"
echo '#[test] fn bad(){ assert!(false) }' >> app/tests/cli.rs
$SAKOFA test -q -p app >/dev/null 2>&1; check "failing test exit code" "101" "$?"
sedi '/fn bad/d' app/tests/cli.rs
cp app/src/main.rs "$W/main.bak"; echo 'fn main(){ let _x: i32 = "s"; }' > app/src/main.rs
g=$($SAKOFA build -q 2>&1 | grep '^error: could not compile'); c=$(SAKOFA_ACTIVE=1 cargo build -q --target-dir "$W/ct" 2>&1 | grep '^error: could not compile')
check "compile error message matches cargo" "$c" "$g"
$SAKOFA build -q >/dev/null 2>&1; check "compile error exit code" "101" "$?"
cp "$W/main.bak" app/src/main.rs
$SAKOFA build -q 2>/dev/null
s=$(now_ms); $SAKOFA build -q 2>/dev/null; e=$(now_ms)
lim=${SAKOFA_COMPAT_NOOP_MS:-50}   # shared CI runners (macOS especially) are slower
check "no-op under ${lim}ms ($((e - s))ms)" "yes" "$([ $((e - s)) -lt $lim ] && echo yes || echo no)"
check "check mode" "0" "$($SAKOFA check -q >/dev/null 2>&1; echo $?)"
check "release mode" "v2 none quiet 0.1.1" "$($SAKOFA run -q --release -p app 2>/dev/null)"

# ---------- source cache for workspace crates (worktrees, branch switches) ----------
echo shared-1 > shared.txt
cat >> util/src/lib.rs <<'R'
pub const SHARED: &str = include_str!("../../shared.txt");
pub const OPT: Option<&str> = option_env!("SAKOFA_COMPAT_OPT");
R
echo 'fn main(){ println!("{} {} {:?}", util::DATA, util::SHARED.trim(), util::OPT); }' > app/src/main.rs
check "baseline" 'v2 shared-1 None' "$($SAKOFA run -q -p app 2>/dev/null)"
cp -r "$W/ws" "$W/ws-wt" && rm -rf "$W/ws-wt/target" && cd "$W/ws-wt"
out=$(SAKOFA_STATS=1 $SAKOFA build -p app 2>&1 | grep -o '[0-9]* built')
check "worktree copy: only build scripts run, crates restored" "yes" "$([ "${out% built}" -le 2 ] && echo yes || echo "no ($out)")"
check "worktree copy output" 'v2 shared-1 None' "$($SAKOFA run -q -p app 2>/dev/null)"
echo shared-2 > shared.txt
check "file outside package (include_str!) invalidates" 'v2 shared-2 None' "$($SAKOFA run -q -p app 2>/dev/null)"
check "option_env! invalidates" 'v2 shared-2 Some("x")' "$(SAKOFA_COMPAT_OPT=x $SAKOFA run -q -p app 2>/dev/null)"
echo v9 > util/data.txt
check "generated OUT_DIR file invalidates" 'v9 shared-2 None' "$($SAKOFA run -q -p app 2>/dev/null)"
echo shared-1 > shared.txt; echo v2 > util/data.txt
out=$(SAKOFA_STATS=1 $SAKOFA build -p app 2>&1 | grep -o '[0-9]* from cache')
check "switch back to earlier state restores from cache" "yes" "$([ "${out% from cache}" -ge 2 ] && echo yes || echo "no ($out)")"
check "switched-back output" 'v2 shared-1 None' "$($SAKOFA run -q -p app 2>/dev/null)"

# ---------- background prewarm (rustc incremental state for restored crates) ----------
pwwait() { # until the last prewarm spawned here has finished (its log ends with an outcome)
  sleep 0.5
  for _ in $(seq 120); do
    [ -f target/sakofa/debug/prewarm.log ] || return 0
    tail -1 target/sakofa/debug/prewarm.log | grep -qE 'prewarm: (complete|stopped|build dir busy)' && return 0
    sleep 0.5
  done
}
export SAKOFA_PREWARM=1
cp -r "$W/ws" "$W/ws-pw" && rm -rf "$W/ws-pw/target" && cd "$W/ws-pw"
$SAKOFA build -q -p app >/dev/null 2>&1
check "build right after restore (prewarm stopped) is correct" 'v2 shared-1 None' "$($SAKOFA run -q -p app 2>/dev/null)"
pwwait
check "prewarm finishes cleanly" "no" "$([ -e target/sakofa/debug/prewarm.incomplete ] && echo yes || echo no)"
check "after prewarm: nothing to build" "0 built" "$(SAKOFA_STATS=1 $SAKOFA build -p app 2>&1 | grep -o '[0-9]* built')"
# Compare metadata hashes, not file lists: macOS (split-debuginfo=unpacked) also leaves .o files.
hashes() { ls target/debug/deps | grep -o '^app-[0-9a-f]\{16\}' | sort -u | tr '\n' ' '; }
before=$(hashes)
echo 'pub fn extra() {}' >> util/src/lib.rs
check "edit after prewarm" 'v2 shared-1 None' "$($SAKOFA run -q -p app 2>/dev/null)"
check "upstream edit keeps dependent's -C metadata (incremental reuse)" "$before" "$(hashes)"
pwwait
rm -rf target; $SAKOFA build -q -p app >/dev/null 2>&1; sleep 0.3; rm -rf target
check "rm -rf target during a prewarm, then build" 'v2 shared-1 None' "$($SAKOFA run -q -p app 2>/dev/null)"
pwwait
rm -rf target; $SAKOFA build -q -p app >/dev/null 2>&1; sleep 0.3
check "clean while a prewarm runs" "0 gone" "$($SAKOFA clean -q >/dev/null 2>&1; echo $?) $([ -d target ] && echo present || echo gone)"
pwwait; export SAKOFA_PREWARM=0
check "SAKOFA_PREWARM=0 starts nothing" "no" "$(rm -rf target; SAKOFA_PREWARM=0 $SAKOFA build -q -p app >/dev/null 2>&1; sleep 1; [ -e target/sakofa/debug/prewarm.log ] && echo yes || echo no)"
cd "$W/ws"
echo '// comment only' >> util/src/lib.rs
check "edit after restore rebuilds correctly" 'v2 shared-1 None' "$($SAKOFA run -q -p app 2>/dev/null)"
# rustc's crate hash depends on the checkout path: if `util` must be compiled here (its cache
# entries evicted), `app` must not be restored from another checkout's build against it.
grep -rl 'util/src/lib.rs' "$SAKOFA_CACHE_DIR/src-index-v2" | xargs rm -f
cp -r "$W/ws" "$W/ws-wt2" && rm -rf "$W/ws-wt2/target" && cd "$W/ws-wt2"
check "evicted dependency: dependents rebuilt, not mixed" 'v2 shared-1 None' "$($SAKOFA run -q -p app 2>/dev/null)"
cd "$W/ws"

# ---------- fail-safe routing ----------
d() { SAKOFA_LOG=1 "$@" 2>&1 | grep -c 'delegating to cargo'; }
check "unknown flag delegates" "1" "$(d $SAKOFA build -q --message-format=json)"
check "other subcommand delegates" "1" "$(d $SAKOFA metadata --format-version 1 --no-deps)"
check "RUSTC_WRAPPER delegates" "1" "$(RUSTC_WRAPPER=true d $SAKOFA build -q)"
mkdir -p .cargo && printf '[build]\nrustflags = ["-Copt-level=1"]\n' > .cargo/config.toml
check "unsupported config delegates" "1" "$(d $SAKOFA build -q)"
rm -rf .cargo
printf '[lints.rust]\nunsafe_code = "forbid"\n' >> util/Cargo.toml
echo 'pub fn u() { unsafe {} }' >> util/src/lib.rs
check "[lints] handled natively" "0" "$(d $SAKOFA build -q)"
# CI runners set CARGO_INCREMENTAL=0; cargo applies it to the unit graph, so sakofa stays native.
check "CARGO_INCREMENTAL=0 handled natively" "0" "$(CARGO_INCREMENTAL=0 d $SAKOFA build -q)"
$SAKOFA build -q >/dev/null 2>&1; check "[lints] forbid enforced like cargo" "101" "$?"
sedi '/lints/,$d' util/Cargo.toml; sedi '/pub fn u/d' util/src/lib.rs
printf '[lints.cargo]\nimplicit_features = "warn"\n' >> util/Cargo.toml
check "[lints.cargo] stays with cargo (not passed to rustc)" "0" "$($SAKOFA build -q >/dev/null 2>&1; echo $?)"
sedi '/lints/,$d' util/Cargo.toml
printf '[[bench]]\nname = "nb"\nharness = false\n' >> app/Cargo.toml; mkdir -p app/benches
echo 'fn main() { println!("custom-harness {}", cfg!(test)); }' > app/benches/nb.rs
check "harness = false bench" "custom-harness true" "$($SAKOFA test -q -p app --bench nb 2>/dev/null | grep custom-harness)"
mkdir -p .cargo && printf "[target.'cfg(windows)']\nrustflags = [\"-Ctarget-feature=+crt-static\"]\n[target.x86_64-pc-windows-msvc]\nlinker = \"x\"\n" > .cargo/config.toml
check "foreign [target] config ignored (native)" "0" "$(d $SAKOFA build -q)"
rm -rf .cargo
check "SAKOFA_DISABLE delegates" "1" "$(SAKOFA_DISABLE=1 d $SAKOFA build -q)"
# Older cargo (pinned by rust-toolchain.toml) prints unit-graph package ids in the old format.
if rustup toolchain list 2>/dev/null | grep -q '^1\.85'; then
  mkdir -p "$W/old/src" && cd "$W/old"
  printf '[package]\nname="old"\nversion="0.1.0"\nedition="2021"\n' > Cargo.toml
  printf '[toolchain]\nchannel = "1.85.0"\n' > rust-toolchain.toml
  echo 'fn main(){ println!("old-ok"); }' > src/main.rs
  check "pinned old toolchain builds natively" "old-ok 0" "$($SAKOFA run -q 2>/dev/null) $(d $SAKOFA build -q)"
  cd "$W/ws"
fi

# A local build script that links a static library built from a declared C file: the library
# is in no dep-info, so the script's declared inputs must reach the binary's key. Otherwise an
# edit to the C file reruns the script and the binary is restored, stale, from the cache.
if command -v cc >/dev/null && command -v ar >/dev/null; then
  mkdir -p "$W/nat/src" "$W/nat/native" && cd "$W/nat"
  printf '[package]\nname="nat"\nversion="0.1.0"\nedition="2021"\n' > Cargo.toml
  cat > build.rs <<'RS'
use std::process::Command;
fn main() {
    let out = std::env::var("OUT_DIR").unwrap();
    let o = format!("{out}/probe.o");
    assert!(Command::new("cc").args(["-c", "-fPIC", "native/probe.c", "-o", &o]).status().unwrap().success());
    assert!(Command::new("ar").args(["crs", &format!("{out}/libprobe.a"), &o]).status().unwrap().success());
    println!("cargo:rustc-link-search=native={out}");
    println!("cargo:rustc-link-lib=static=probe");
    println!("cargo:rerun-if-changed=native");
}
RS
  echo 'extern "C" { fn probe() -> i32; } fn main(){ println!("{}", unsafe { probe() }); }' > src/main.rs
  echo 'int probe(void) { return 1; }' > native/probe.c
  check "native lib from a local build script" "1" "$($SAKOFA run -q 2>/dev/null)"
  echo 'int probe(void) { return 2; }' > native/probe.c
  check "declared C input edited: binary relinked, not restored" "2" "$($SAKOFA run -q 2>/dev/null)"
  echo 'int probe(void) { return 1; }' > native/probe.c
  check "C input reverted" "1" "$($SAKOFA run -q 2>/dev/null)"
  echo 'int probe(void) { return 2; }' > native/probe.c
  check "C input edited again" "2" "$($SAKOFA run -q 2>/dev/null)"
  cd "$W/ws"
fi

# ---------- shared cache across projects (registry deps) ----------
mkdir -p "$W/r1/src" && cd "$W/r1"
printf '[package]\nname="r1"\nversion="0.1.0"\nedition="2021"\n[dependencies]\nserde={version="1",features=["derive"]}\nserde_json="1"\n' > Cargo.toml
echo '#[derive(serde::Serialize)] struct S{a:u8} fn main(){ println!("{}", serde_json::to_string(&S{a:7}).unwrap()); }' > src/main.rs
(cargo generate-lockfile --offline -q 2>/dev/null || cargo generate-lockfile -q)
check "registry deps build" '{"a":7}' "$($SAKOFA run -q 2>/dev/null)"
cp -r "$W/r1" "$W/r2" && rm -rf "$W/r2/target" && cd "$W/r2"
out=$(SAKOFA_STATS=1 $SAKOFA build 2>&1 | grep -o '[0-9]* built')
# r1's folder is named like its package and r2's isn't: cargo writes the package id differently
# (`…/r1#0.1.0` vs `…/r2#r1@0.1.0`), which must not keep the root crate from being shared.
check "second project, folder named differently: nothing compiles" "0 built" "$out"
check "second project output" '{"a":7}' "$(./target/debug/r1)"
# A dependency compiled here (its cache entry evicted, or never cached) is a different crate to
# rustc than the one a cached workspace library was built against: that library must be rebuilt,
# not restored (E0463 "can't find crate" otherwise, where cargo succeeds).
mkdir -p "$W/g1/gl/src" "$W/g1/gb/src" && cd "$W/g1"
printf '[workspace]\nmembers=["gl","gb"]\nresolver="2"\n' > Cargo.toml
printf '[package]\nname="gl"\nversion="0.1.0"\nedition="2021"\n[dependencies]\nserde_json="1"\n' > gl/Cargo.toml
echo 'pub fn j() -> String { serde_json::json!({"g":1}).to_string() }' > gl/src/lib.rs
printf '[package]\nname="gb"\nversion="0.1.0"\nedition="2021"\n[dependencies]\ngl={path="../gl"}\n' > gb/Cargo.toml
echo 'fn main(){ println!("{}", gl::j()); }' > gb/src/main.rs
(cargo generate-lockfile --offline -q 2>/dev/null || cargo generate-lockfile -q)
check "workspace lib on a registry dep" '{"g":1}' "$($SAKOFA run -q -p gb 2>/dev/null)"
grep -l 'libserde_json-' -r "$SAKOFA_CACHE_DIR/units" --include=meta.json | xargs -r -n1 dirname | xargs -r rm -rf
cp -r "$W/g1" "$W/g2" && rm -rf "$W/g2/target" && cd "$W/g2"
echo 'fn main(){ println!("{}!", gl::j()); }' > gb/src/main.rs
check "dependency recompiled here: dependents rebuilt, not mixed" '{"g":1}!' "$($SAKOFA run -q -p gb 2>/dev/null)"

# ---------- remote cache round trip + tamper detection ----------
cd "$W/r2"
rm -rf target; SAKOFA_CACHE_DIR="$W/ci" SAKOFA_REMOTE="file://$W/remote" SAKOFA_REMOTE_WRITE=1 $SAKOFA build -q 2>/dev/null
rm -rf target; out=$(SAKOFA_CACHE_DIR="$W/dev" SAKOFA_REMOTE="file://$W/remote" SAKOFA_STATS=1 $SAKOFA build 2>&1 | grep -o '([0-9]* remote)')
check "remote pull" "yes" "$([ "$out" != "(0 remote)" ] && [ -n "$out" ] && echo yes || echo no)"
pulled=${out//[^0-9]/}
tampered=0
for f in "$W"/remote/*.tar.gz; do
  rm -rf "$W/t" && mkdir "$W/t" && tar -xzf "$f" -C "$W/t"
  [ -n "$(ls -A "$W/t/f" 2>/dev/null)" ] || continue
  for x in "$W"/t/f/*; do chmod u+w "$x"; echo junk >> "$x"; done
  tar -czf "$f" -C "$W/t" $(cd "$W/t" && ls)
  tampered=$((tampered + 1))
done
rm -rf target; out=$(SAKOFA_CACHE_DIR="$W/dev2" SAKOFA_REMOTE="file://$W/remote" SAKOFA_STATS=1 $SAKOFA build 2>&1 | grep -o '([0-9]* remote)')
check "tampered remote entries rejected" "yes" "$([ "$tampered" -gt 0 ] && [ "${out//[^0-9]/}" -lt "$pulled" ] && echo yes || echo "no (tampered $tampered, pulled ${out} of $pulled)")"
check "build still correct after tampering" '{"a":7}' "$(./target/debug/r1)"

echo; echo "$PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
