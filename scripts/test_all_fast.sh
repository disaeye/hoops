#!/usr/bin/env bash
# Fast workspace test runner: uses [profile.test-fast] (opt-level=2, debug=0, cgu=16, incremental=true),
# toolchain bundled ld.lld when available, isolated target dir, and full multi-core test execution.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

mode="all"
if [[ "${1:-}" == "--quick" ]]; then
  mode="quick"
  shift
elif [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
  echo "Usage: bash scripts/test_all_fast.sh [--quick] [extra cargo args...]"
  echo "  (default)  Full workspace: --workspace --all-targets --all-features --no-fail-fast"
  echo "  --quick    Fast core gate: hoops-spec + hoops-core lib + core invariants"
  exit 0
fi

# Prefer Rust toolchain's bundled ld.lld on GNU/Linux for 5x-10x faster linking.
# Use an isolated target dir so rustflags never invalidate ordinary Cargo caches.
lld_args=()
host=$(rustc -vV | awk '/^host: / {print $2}')
case "$host" in
  aarch64-unknown-linux-gnu|x86_64-unknown-linux-gnu)
    lld_dir="$(rustc --print sysroot)/lib/rustlib/$host/bin/gcc-ld"
    if [[ -x "$lld_dir/ld.lld" && -z "${RUSTFLAGS:-}" && -z "${CARGO_ENCODED_RUSTFLAGS:-}" ]]; then
      export PATH="$lld_dir:$PATH"
      export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/test-fast-lld}"
      lld_args=(--config "target.$host.rustflags=[\"-C\",\"link-arg=-fuse-ld=lld\"]")
    fi
    ;;
esac

if [[ "$mode" == "quick" ]]; then
  exec cargo "${lld_args[@]}" test --locked --profile test-fast \
    -p hoops-spec -p hoops-core --lib \
    --test architecture_boundaries \
    --test physics_and_rules \
    --test physics_budget \
    --test slice_and_protocol \
    --test basketball_realism_invariants \
    "$@"
fi

if command -v cargo-nextest >/dev/null 2>&1; then
  exec cargo "${lld_args[@]}" nextest run --locked --cargo-profile test-fast \
    --workspace --all-targets --all-features --no-fail-fast \
    "$@"
else
  exec cargo "${lld_args[@]}" test --locked --profile test-fast \
    --workspace --all-targets --all-features --no-fail-fast \
    "$@"
fi
