#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

target=${CARGO_TARGET_DIR:-target}
out="$target/verify"
guard=(bash scripts/target_guard.sh)
# Refuse expensive work before compilation; a post-check catches outputs created by this run.
"${guard[@]}" check
finish_guard() {
  local status=$?
  trap - EXIT
  local post_status=0
  "${guard[@]}" check || post_status=$?
  if (( status == 0 && post_status != 0 )); then status=$post_status; fi
  exit "$status"
}
trap finish_guard EXIT

case "${1:-}" in
  lint)
    cargo fmt --all -- --check
    # hoops-core/Cargo.toml enforces determinism lints; general Clippy findings stay visible.
    cargo clippy --locked --workspace --all-targets --all-features
    npm test
    ;;
  rust)
    # Full-game tests are substantially slower in debug; doctests are not included in --all-targets.
    cargo test --locked --release --workspace --all-targets --all-features -- --test-threads=1
    cargo test --locked --release --workspace --doc --all-features
    ;;
  wasm)
    cargo build --locked --release -p hoops-cli
    cargo build --locked --release -p hoops-core --target wasm32-unknown-unknown
    mkdir -p "$out/wasm"
    for matchup in nba:42 fiba:7; do
      rule=${matchup%:*}
      seed=${matchup#*:}
      spec="$out/wasm/$rule.spec.bin"
      htr="$out/wasm/$rule.native.htr"
      "$target/release/hoops-cli" trace-hashes --rule "$rule" --seed "$seed" \
        --ticks 200000 --require-finished --out-spec "$spec" --out-htr "$htr"
      node scripts/verify_wasm.mjs "$spec" "$htr" --require-finished \
        --wasm "$target/wasm32-unknown-unknown/release/hoops_core.wasm"
    done
    ;;
  browser)
    cargo build --locked --release -p hoops-server
    npm run test:browser
    ;;
  perf)
    if [[ $(uname -s) != Linux ]]; then
      echo 'perf requires Linux (/proc/self/status VmHWM)' >&2
      exit 2
    fi
    export HOOPS_ASSERT_WALL_TIME=1
    cargo test --locked --release -p hoops-core --test physics_budget -- --test-threads=1 --nocapture
    cargo test --locked --release -p hoops-core --lib -- \
      --exact physics::shot::tests::terminal_sweep_with_five_hand_contact_queries_respects_budget --nocapture
    # Do not let exploratory small-load settings satisfy the full 100-match acceptance test.
    HOOPS_LIVE_MEMORY_GAMES=100 HOOPS_LIVE_MEMORY_TARGET_TICK=900 \
      cargo test --locked --release -p hoops-server --test server_integration -- \
      --ignored --exact bench_live_100_concurrent_memory_footprint --nocapture
    ;;
  calibration)
    cargo run --locked --release -p hoops-cli -- calibrate --rule nba \
      --home boston_five_out --away mile_high_hub --games 50 --exp-id 11 --seed 42
    ;;
  *)
    echo "Usage: bash scripts/check.sh {lint|rust|wasm|browser|perf|calibration}" >&2
    exit 2
    ;;
esac
