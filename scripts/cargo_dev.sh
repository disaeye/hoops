#!/usr/bin/env bash
# Opt-in fast native development build. Release and WASM use ordinary Cargo.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

case "${1:-}" in
  build|test) ;;
  *) echo 'Usage: bash scripts/cargo_dev.sh {build|test} [Cargo arguments...]' >&2; exit 2 ;;
esac
for arg in "$@"; do
  [[ $arg == -- ]] && break
  case "$arg" in
    --release|-r|--profile|--profile=*|--target|--target=*|--target-dir|--target-dir=*|--config|--config=*)
      echo "cargo_dev.sh: use ordinary Cargo for a custom target, profile or configuration ($arg)" >&2
      exit 2
      ;;
  esac
done
if [[ -n ${RUSTFLAGS:-} || -n ${CARGO_ENCODED_RUSTFLAGS:-} || -n ${CARGO_BUILD_TARGET:-} ]]; then
  echo 'cargo_dev.sh: unset custom Rust flags and build target, or use ordinary Cargo' >&2
  exit 2
fi

host=$(rustc -vV | awk '/^host: / {print $2}')
case "$host" in
  aarch64-unknown-linux-gnu|x86_64-unknown-linux-gnu) ;;
  *) echo "cargo_dev.sh: GNU/Linux host required (found $host); use ordinary Cargo" >&2; exit 2 ;;
esac
lld_dir="$(rustc --print sysroot)/lib/rustlib/$host/bin/gcc-ld"
if [[ ! -x $lld_dir/ld.lld ]]; then
  echo 'cargo_dev.sh: toolchain ld.lld unavailable; use ordinary Cargo' >&2
  exit 2
fi

export PATH="$lld_dir:$PATH"
# Separate artifacts so switching between dev-fast and the normal/debug gate
# does not overwrite the other profile's unqualified native artifacts.
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-target/dev-fast}
exec cargo --config 'profile.dev.debug="line-tables-only"' \
  --config "target.$host.rustflags=[\"-C\",\"link-arg=-fuse-ld=lld\"]" "$@"
