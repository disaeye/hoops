#!/usr/bin/env bash
# Fast, filtered feedback on current sources. Full release/CI gates are unchanged.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

if (( $# < 4 )) || [[ $1 != --package || $3 != --target ]]; then
  echo 'Usage: bash scripts/test_fast.sh --package PACKAGE --target lib|TEST_TARGET [TEST_FILTER] [-- LIBTEST_ARGS...]' >&2
  exit 2
fi
package=$2
target=$4
shift 4
if [[ -z $package || -z $target || $package == -* || $target == -* ]]; then
  echo 'PACKAGE and TEST_TARGET must be non-empty and must not start with -' >&2
  exit 2
fi

cargo_args=(test --locked --package "$package")
if [[ $target == lib ]]; then
  cargo_args+=(--lib)
  # Cargo --lib selects a library test target in every selected package. Keep
  # exactly the requested package to avoid running another package's tests or
  # compiling multiple giant test harnesses merely to unify features.
else
  # Select a shared feature-union for workspace integration tests. Cargo skips
  # packages without the named target, so check the conventional target exists
  # only under the requested package before widening the selection. Otherwise a
  # typo could silently run another package's test.
  case "$package" in
    hoops-core|hoops-config|hoops-output|hoops-audit|hoops-server|hoops-cli)
      if [[ ! $target =~ ^[A-Za-z0-9_-]+$ ]]; then
        echo 'TEST_TARGET must be a test target name, not a path' >&2
        exit 2
      fi
      if [[ ! -f crates/$package/tests/$target.rs && ! -f crates/$package/tests/$target/main.rs ]]; then
        echo "TEST_TARGET must exist under crates/$package/tests/: $target" >&2
        exit 2
      fi
      for selected in hoops-core hoops-audit hoops-server; do
        if [[ $selected != "$package" && ( -f crates/$selected/tests/$target.rs || -f crates/$selected/tests/$target/main.rs ) ]]; then
          echo "ambiguous TEST_TARGET also exists in crates/$selected/tests/: $target" >&2
          exit 2
        fi
        [[ $selected == "$package" ]] || cargo_args+=(--package "$selected")
      done
      ;;
  esac
  cargo_args+=(--test "$target")
fi
if (( $# )) && [[ $1 != -- ]]; then
  cargo_args+=("$1")
  shift
fi
if (( $# )); then
  if [[ $1 != -- ]]; then
    echo 'Additional test-harness arguments must follow --' >&2
    exit 2
  fi
  shift
  for arg in "$@"; do
    case "$arg" in
      --list|--help|-h|--format|--format=*|--logfile|--logfile=*)
        echo "Unsupported test-harness option: $arg" >&2
        exit 2
        ;;
    esac
  done
  cargo_args+=(-- "$@")
fi

# The opt-in fast native profile keeps the same target selection, filter and
# zero-test guard; it does not replace the normal release/CI checks.
cargo_cmd=(cargo)
case "${HOOPS_FAST_DEV:-0}" in
  0) ;;
  1) cargo_cmd=(bash scripts/cargo_dev.sh) ;;
  *) echo 'HOOPS_FAST_DEV must be 0 or 1' >&2; exit 2 ;;
esac

# Keep libtest's summary in its stable human-readable form for the zero-test guard.
export RUST_TEST_FORMAT=pretty
printf '%s\n' 'Fast feedback: Cargo test/dev profile; not a release, WASM, browser or full-workspace gate.' >&2
printf '%s\n' 'First builds, changed dependencies, full-game tests and contended build locks may exceed 10 seconds.' >&2
# A misspelled filter otherwise exits successfully with "running 0 tests". Capture the
# human-readable libtest summary, preserve Cargo's failure status, and reject zero-run
# or missing summaries instead of reporting a false green. The file is removed on exit.
output=$(mktemp "${TMPDIR:-/tmp}/hoops-fast.XXXXXXXX")
trap 'rm -f -- "$output"' EXIT
set +e
"${cargo_cmd[@]}" "${cargo_args[@]}" 2>&1 | tee "$output"
statuses=("${PIPESTATUS[@]}")
set -e
if (( statuses[0] != 0 )); then
  exit "${statuses[0]}"
fi
if (( statuses[1] != 0 )); then
  echo 'Fast feedback failed: unable to capture the test summary.' >&2
  exit "${statuses[1]}"
fi
if ! grep -Eq '^test result: ok\. [1-9][0-9]* passed;' "$output"; then
  echo 'Fast feedback failed: no passing test result was reported (check the target and filter).' >&2
  exit 1
fi
