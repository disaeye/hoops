#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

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

run_g0() {
  cargo test --locked --release -p hoops-core --lib -- --test-threads=1
  cargo test --locked --release -p hoops-core \
    --test architecture_boundaries \
    --test physics_budget \
    --test slice_checkpoint \
    --test slice_runner \
    -- --test-threads=1
}

run_g1() {
  # Full-game tests are substantially slower in debug; doctests are not included in --all-targets.
  cargo test --locked --release --workspace --all-targets --all-features -- --test-threads=1
  cargo test --locked --release --workspace --doc --all-features
}

run_g2() {
  cargo test --locked --release -p hoops-core \
    --test emergence_v2_counterfactuals \
    --test phase2_1v1_duel \
    --test phase3_2v2_pnr \
    --test phase4_3v3_advantage_transfer \
    --test phase5_5v5_team_identity \
    -- --test-threads=1
}

case "${1:-}" in
  lint)
    cargo fmt --all -- --check
    # hoops-core/Cargo.toml enforces determinism lints; general Clippy findings stay visible.
    cargo clippy --locked --workspace --all-targets --all-features
    if [[ -f scripts/verify_param_governance.mjs ]]; then
      node scripts/verify_param_governance.mjs
    fi
    npm test
    ;;
  g0)
    run_g0
    ;;
  g1)
    run_g1
    ;;
  g2)
    run_g2
    ;;
  rust)
    run_g0
    run_g1
    run_g2
    ;;
  g3)
    cargo test --locked --release -p hoops-core --test basketball_realism_invariants -- --test-threads=1 --nocapture
    cargo run --locked --release -p hoops-cli -- calibrate --dataset regression
    ;;
  g3-strict)
    HOOPS_STRICT_G3=1 cargo test --locked --release -p hoops-core --test basketball_realism_invariants -- --test-threads=1 --nocapture
    cargo run --locked --release -p hoops-cli -- calibrate --dataset validation --strict
    ;;
  wasm)
    cargo build --locked --release -p hoops-cli
    cargo build --locked --release -p hoops-core --target wasm32-unknown-unknown
    bash scripts/verify_wasm_matches.sh
    ;;
  browser)
    cargo build --locked --release -p hoops-server
    node scripts/test_dev_local.mjs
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
  calibration-strict)
    cargo run --locked --release -p hoops-cli -- calibrate --rule nba \
      --home boston_five_out --away mile_high_hub --games 50 --exp-id 11 --seed 42 --strict
    ;;
  *)
    echo "Usage: bash scripts/check.sh {lint|g0|g1|g2|rust|g3|g3-strict|wasm|browser|perf|calibration|calibration-strict}" >&2
    exit 2
    ;;
esac
