#!/usr/bin/env bash
# The performance harness, in one command (#743).
#
#     crates/fieldglass-perf/run.sh                 # gate: every deterministic tier
#     crates/fieldglass-perf/run.sh --write         # gate, then re-record docs/performance.md
#     crates/fieldglass-perf/run.sh --report        # gate, then the timed and real-data report
#     crates/fieldglass-perf/run.sh --only io,heap  # a subset of the gated tiers
#                                                   # (io, heap, instructions, wasm, fuel)
#     crates/fieldglass-perf/run.sh --clean         # empty the real-data cache and the outputs
#
#     --prebuilt-wasm   measure the wasm bundles already in crates/fieldglass-wasm/pkg
#                       rather than building them (for a CI job that just did)
#
# The corpus is generated into a temporary directory and removed on exit, so
# nothing this writes lands in the repository; the measurements go to this
# crate's `target/perf/`, which is ignored.
#
# Every prerequisite is checked up front and a missing one is a failure, never a
# skipped tier: a gate that passes because Valgrind was not installed has
# measured nothing. docs/performance.md lists what to install.
set -euo pipefail

CRATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$CRATE_DIR/../.." && pwd)"
OUT="$CRATE_DIR/target/perf"

ALL="io,heap,instructions,wasm,fuel"
ONLY="$ALL"
WRITE=0
REPORT=0
BUILD_WASM=1
while [ "$#" -gt 0 ]; do
  case "$1" in
    --write) WRITE=1 ;;
    --report) REPORT=1 ;;
    --prebuilt-wasm) BUILD_WASM=0 ;;
    --only)
      [ "$#" -ge 2 ] || { echo "--only wants a comma-separated list of tiers" >&2; exit 2; }
      ONLY="$2"
      shift
      ;;
    --clean)
      python3 -I "$REPO_ROOT/tools/fetch_perf_data.py" --clean
      rm -rf "$OUT" "$CRATE_DIR/target/gungraun"
      echo "removed $OUT and the Gungraun summaries"
      exit 0
      ;;
    *) sed -n '2,20p' "${BASH_SOURCE[0]}" >&2; exit 2 ;;
  esac
  shift
done

# The pinned compiler, for the harness and for the wasm bundles it measures:
# `cargo --manifest-path` from the repository root would not read the toolchain
# file beside the crate on its own.
TOOLCHAIN="$(sed -n 's/^channel = "\(.*\)"$/\1/p' "$CRATE_DIR/rust-toolchain.toml")"
[ -n "$TOOLCHAIN" ] || { echo "error: no channel in $CRATE_DIR/rust-toolchain.toml" >&2; exit 1; }
export RUSTUP_TOOLCHAIN="$TOOLCHAIN"

has_tier() { case ",$ONLY," in *",$1,"*) return 0 ;; *) return 1 ;; esac; }

fail() { echo "error: $*" >&2; exit 1; }

# `tools/check_perf_gate.py` gates every tier but fuel, which the `fuel` binary
# gates. The io and heap tiers are measured on every run, so they stand in when
# `--only fuel` leaves the checker nothing else to read.
GATE_ONLY=""
for tier in ${ONLY//,/ }; do
  case "$tier" in
    io|heap|instructions|wasm) GATE_ONLY="${GATE_ONLY:+$GATE_ONLY,}$tier" ;;
    fuel) ;;
    *) fail "--only names an unknown tier '$tier'; the tiers are $ALL" ;;
  esac
done
GATE_ONLY="${GATE_ONLY:-io,heap}"

# ── Prerequisites ─────────────────────────────────────────────────────────────
command -v python3 >/dev/null || fail "python3 is required (the corpus generator)"
rustc --version 2>/dev/null | grep -q "^rustc $TOOLCHAIN " \
  || fail "the harness is pinned to Rust $TOOLCHAIN: rustup toolchain install $TOOLCHAIN -t wasm32-unknown-unknown"
if has_tier instructions; then
  command -v valgrind >/dev/null \
    || fail "the instructions tier needs Valgrind (apt install valgrind); it runs on Linux only"
  command -v cc >/dev/null \
    || fail "the instructions tier needs a C compiler as cc, for benches/fixed_seed.c (apt install gcc)"
  want="$(grep -A1 '^name = "gungraun"$' "$CRATE_DIR/Cargo.lock" | sed -n 's/^version = "\(.*\)"$/\1/p')"
  have="$(gungraun-runner --version 2>/dev/null | awk '{print $2}' || true)"
  [ "$want" = "$have" ] \
    || fail "the instructions tier needs gungraun-runner $want (have: ${have:-none}): cargo install gungraun-runner --version $want --locked"
fi
if has_tier wasm; then
  command -v node >/dev/null || fail "the wasm tier needs Node.js"
  if [ "$BUILD_WASM" -eq 1 ]; then
    "$REPO_ROOT/crates/fieldglass-wasm/build.sh" nodejs
    "$REPO_ROOT/crates/fieldglass-wasm/build.sh" nodejs --simd
  fi
  for pkg in nodejs nodejs-simd; do
    [ -f "$REPO_ROOT/crates/fieldglass-wasm/pkg/$pkg/fieldglass_wasm_bg.wasm" ] \
      || fail "no wasm bundle at crates/fieldglass-wasm/pkg/$pkg; build it (or drop --prebuilt-wasm)"
  done
fi
if has_tier fuel; then
  # Wasmtime is the `wasmtime` crate, pinned in Cargo.toml and built with the
  # harness, so it cannot be missing. The guest's target can.
  [ -d "$(rustc --print sysroot)/lib/rustlib/wasm32-unknown-unknown/lib" ] \
    || fail "the fuel tier needs the wasm32-unknown-unknown target for Rust $TOOLCHAIN: rustup target add wasm32-unknown-unknown --toolchain $TOOLCHAIN"
  # The guest goes through `wasm-opt -Oz` as the shipped module does, and a
  # different binaryen rewrites it differently, so the version is the one CI
  # pins for every wasm build.
  want="$(sed -n 's/^ *BINARYEN_VERSION: *version_\([0-9]*\) *$/\1/p' "$REPO_ROOT/.github/workflows/perf.yml")"
  [ -n "$want" ] || fail "no BINARYEN_VERSION in .github/workflows/perf.yml"
  have="$(wasm-opt --version 2>/dev/null | awk '{print $3}' || true)"
  [ "$want" = "$have" ] \
    || fail "the fuel tier needs wasm-opt from binaryen $want (have: ${have:-none}): https://github.com/WebAssembly/binaryen/releases/tag/version_$want"
fi

CORPUS="$(mktemp -d "${TMPDIR:-/tmp}/fieldglass-perf.XXXXXX")"
trap 'rm -rf "$CORPUS"' EXIT
mkdir -p "$OUT"

echo "── corpus"
python3 -I "$CRATE_DIR/corpus/generate.py" "$CORPUS/inputs"
export FIELDGLASS_PERF_CORPUS="$CORPUS/inputs"

echo "── io + heap"
cargo run --manifest-path "$CRATE_DIR/Cargo.toml" --locked --release -q --bin measure >"$OUT/measured.json"

gate=(python3 -I "$REPO_ROOT/tools/check_perf_gate.py" --measured "$OUT/measured.json")

if has_tier instructions; then
  echo "── instructions (Callgrind)"
  # Stale summaries from an older catalog would be read as this run's.
  rm -rf "$CRATE_DIR/target/gungraun"
  # A fixed `getrandom`, preloaded into the command Gungraun spawns, so the
  # hash seed and with it the heap layout are the same on every run (#2634).
  # The bench fails when the seed it sees is not this one.
  cc -shared -fPIC -O2 -Wall -Werror -o "$OUT/fixed_seed.so" "$CRATE_DIR/benches/fixed_seed.c"
  FIELDGLASS_PERF_FIXED_SEED="$OUT/fixed_seed.so" \
    cargo bench --manifest-path "$CRATE_DIR/Cargo.toml" --locked -q --bench instructions -- \
      --save-summary=json >"$OUT/instructions.log"
  gate+=(--instructions "$CRATE_DIR/target/gungraun")
fi

if has_tier wasm; then
  echo "── wasm memory"
  node "$CRATE_DIR/wasm/measure.mjs" --corpus "$CORPUS/inputs" \
    --pkg crates/fieldglass-wasm/pkg/nodejs --label baseline >"$OUT/wasm.json"
  node "$CRATE_DIR/wasm/measure.mjs" --corpus "$CORPUS/inputs" \
    --pkg crates/fieldglass-wasm/pkg/nodejs-simd --label +simd128 >"$OUT/wasm-simd.json"
  gate+=(--wasm "baseline=$OUT/wasm.json" --wasm "+simd128=$OUT/wasm-simd.json")
fi

fuel=(cargo run --manifest-path "$CRATE_DIR/Cargo.toml" --locked --release -q --bin fuel)
if has_tier fuel; then
  echo "── fuel (Wasmtime)"
  # The guest is this crate built for wasm32 under the `fuel` profile, then
  # `wasm-opt -Oz` with the features the target enables, as
  # crates/fieldglass-wasm/build.sh does for the shipped module. Source paths
  # are remapped so the checkout's path is not compiled into panic locations.
  # That does not make the module the same bytes everywhere: built elsewhere,
  # it has come out a few hundred bytes different and moved some rows by a few
  # tenths of a percent, which the 2% tolerance covers (docs/performance.md).
  RUSTFLAGS="--remap-path-prefix=$REPO_ROOT=/fieldglass" \
    cargo build --manifest-path "$CRATE_DIR/Cargo.toml" --locked -q \
    --profile fuel --target wasm32-unknown-unknown --bin fuel_guest
  features=()
  while read -r feature; do
    case "$feature" in
      nontrapping-fptoint) feature=nontrapping-float-to-int ;;
      simd128)             feature=simd ;;
      atomics)             feature=threads ;;
    esac
    features+=("--enable-$feature")
  done < <(rustc --target wasm32-unknown-unknown --print cfg | sed -n 's/^target_feature="\(.*\)"$/\1/p')
  [ "${#features[@]}" -gt 0 ] || fail "rustc named no target features for wasm32; refusing to guess"
  wasm-opt -Oz "${features[@]}" "$CRATE_DIR/target/wasm32-unknown-unknown/fuel/fuel_guest.wasm" \
    -o "$OUT/fuel_guest.wasm"
  FIELDGLASS_PERF_FUEL=measure FIELDGLASS_PERF_FUEL_GUEST="$OUT/fuel_guest.wasm" \
    "${fuel[@]}" >"$OUT/fuel.json" 2>"$OUT/fuel.log" \
    || { cat "$OUT/fuel.log" >&2; fail "the fuel tier failed"; }
fi

echo "── gate"
if [ "$WRITE" -eq 1 ]; then
  [ "$ONLY" = "$ALL" ] || fail "--write re-records every tier; drop --only"
  "${gate[@]}" --write
  # After the instruction table: the fuel table shows its counts beside fuel.
  FIELDGLASS_PERF_FUEL=write FIELDGLASS_PERF_FUEL_MEASURED="$OUT/fuel.json" \
    FIELDGLASS_PERF_DOC="$REPO_ROOT/docs/performance.md" "${fuel[@]}"
elif [ "$ONLY" = "$ALL" ]; then
  # What --write would record from this run, as a patch against the doc. The
  # table is re-recorded from CI, and the gate below prints only the numbers
  # outside their tolerance, so this is where CI's log shows every measured
  # value. Written to a copy; the doc itself is untouched.
  cp "$REPO_ROOT/docs/performance.md" "$OUT/performance.md"
  env -u GITHUB_STEP_SUMMARY "${gate[@]}" --doc "$OUT/performance.md" --write >/dev/null
  FIELDGLASS_PERF_FUEL=write FIELDGLASS_PERF_FUEL_MEASURED="$OUT/fuel.json" \
    FIELDGLASS_PERF_DOC="$OUT/performance.md" "${fuel[@]}" >/dev/null
  echo "── what --write would record (apply with: patch -p1)"
  diff -u --label a/docs/performance.md --label b/docs/performance.md \
    "$REPO_ROOT/docs/performance.md" "$OUT/performance.md" || true
fi
status=0
"${gate[@]}" --only "$GATE_ONLY" || status=1
if has_tier fuel; then
  FIELDGLASS_PERF_FUEL=gate FIELDGLASS_PERF_FUEL_MEASURED="$OUT/fuel.json" \
    FIELDGLASS_PERF_DOC="$REPO_ROOT/docs/performance.md" "${fuel[@]}" || status=1
fi
[ "$status" -eq 0 ] || exit 1

if [ "$REPORT" -eq 1 ]; then
  has_tier wasm || fail "--report prints wasm beside native, so it needs the wasm tier"
  echo "── report: real data"
  MANIFEST="$CRATE_DIR/manifests/era5.json"
  CACHE="$(python3 -I "$REPO_ROOT/tools/fetch_perf_data.py" --print-dir)"
  # Fetch what is missing, then prove the cache is whole without the network:
  # the report reads only what the second call verified.
  python3 -I "$REPO_ROOT/tools/fetch_perf_data.py" --manifest "$MANIFEST" --cache "$CACHE"
  python3 -I "$REPO_ROOT/tools/fetch_perf_data.py" --manifest "$MANIFEST" --cache "$CACHE" --offline
  echo "── report: wall time"
  FIELDGLASS_PERF_MANIFEST="$MANIFEST" FIELDGLASS_PERF_CACHE="$CACHE" \
    cargo run --manifest-path "$CRATE_DIR/Cargo.toml" --locked --release -q --bin report >"$OUT/native.json"
  python3 -I "$CRATE_DIR/report.py" --corpus "$CORPUS/inputs" --native "$OUT/native.json" \
    --wasm "$OUT/wasm.json" --wasm-simd "$OUT/wasm-simd.json" \
    --manifest "$MANIFEST" --cache "$CACHE" | tee "$OUT/report.md"
fi
