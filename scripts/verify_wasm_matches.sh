#!/usr/bin/env bash
# Execute both full-match parity checks against already built production artifacts.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

if (( $# > 1 )) || [[ $# == 1 && $1 != --serial ]]; then
  echo "Usage: bash scripts/verify_wasm_matches.sh [--serial]" >&2
  exit 2
fi

# Prefix relative paths with ./ so binaries never resolve via PATH, even for a
# single target directory name. With an absolute target, preserve it as-is.
target=${CARGO_TARGET_DIR:-target}
[[ $target == /* ]] || target=./$target
out="$target/verify/wasm"
wasm="$target/wasm32-unknown-unknown/release/hoops_core.wasm"
mkdir -p -- "$out"

run_match() {
  local rule=$1 seed=$2 status
  local spec="$out/$rule.spec.bin" htr="$out/$rule.native.htr" journal="$out/$rule.commands.json"
  # A failure must not leave previous-run spec/HTR files looking current.
  command rm -f -- "$spec" "$htr" "$journal" || return "$?"
  printf '%s\n' "[$rule:$seed] Generate full native reference"
  "$target/release/hoops-cli" trace-hashes --rule "$rule" --seed "$seed" \
    --ticks 200000 --require-finished --out-spec "$spec" --out-htr "$htr" --out-commands "$journal" || {
      status=$?
      printf '[%s:%s] Native trace failed (exit %s)\n' "$rule" "$seed" "$status" >&2
      return "$status"
    }
  printf '%s\n' "[$rule:$seed] Verify full match against production WASM"
  node scripts/verify_wasm.mjs "$spec" "$htr" --require-finished --wasm "$wasm" --commands "$journal" || {
    status=$?
    printf '[%s:%s] WASM verification failed (exit %s)\n' "$rule" "$seed" "$status" >&2
    return "$status"
  }
}

nba_log="$out/nba.log"
fiba_log="$out/fiba.log"
nba_status=0
fiba_status=0
if [[ ${1:-} == --serial ]]; then
  run_match nba 42 > "$nba_log" 2>&1 || nba_status=$?
  run_match fiba 7 > "$fiba_log" 2>&1 || fiba_status=$?
else
  run_match nba 42 > "$nba_log" 2>&1 &
  nba_pid=$!
  run_match fiba 7 > "$fiba_log" 2>&1 &
  fiba_pid=$!
  # Wait for both jobs even on failure, before reporting or running the disk guard.
  wait "$nba_pid" || nba_status=$?
  wait "$fiba_pid" || fiba_status=$?
fi

report() {
  local rule=$1 log=$2 status=$3
  printf '\n=== %s: exit %s (%s) ===\n' "$rule" "$status" "$log"
  if [[ -f $log ]]; then
    cat -- "$log"
  fi
}
report nba "$nba_log" "$nba_status"
report fiba "$fiba_log" "$fiba_status"
if (( nba_status != 0 )); then
  exit "$nba_status"
fi
exit "$fiba_status"
