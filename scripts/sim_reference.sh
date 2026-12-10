#!/usr/bin/env bash
# Differential reference harness for hoops-core changes. Produces every comparable
# artifact of two full matches with one hoops-cli binary, then prints a sorted
# SHA-256 list. Run it with the previous binary and the new binary into two
# fresh directories; compare digest.sha256 and exit-status.tsv. An unexpected
# command failure fails the harness; it is never made equivalent by || true.
#
#   bash scripts/sim_reference.sh <hoops-cli> <out-dir>
# Not a merge gate; the gates stay in scripts/check.sh.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
[[ $# == 2 ]] || { echo 'Usage: bash scripts/sim_reference.sh <hoops-cli> <out-dir>' >&2; exit 2; }
cli=$(realpath "$1")
out=$(realpath -m "$2")
mkdir -p "$out"
[[ -z $(find "$out" -mindepth 1 -maxdepth 1 -print -quit) ]] || { echo "output directory is not empty: $out" >&2; exit 2; }
cd "$out"
sha256sum "$cli" > "$out/cli.sha256"
policy="$root/configs/policies/scripted_on_ball.toml"
: > "$out/exit-status.tsv"
# The CLI resolves `configs/` relative to the working directory.
cli() { "$cli" --configs-dir "$root/configs" "$@"; }
# A slice comparison may legitimately exit 3 for unavailable slices; the
# calibration reports existing target misses with exit 1. Reject all other
# failures and keep their exact codes for differential comparison.
expect_status() {
  local name=$1 allowed=$2 code=0
  shift 2
  "$@" || code=$?
  printf '%s\t%s\n' "$name" "$code" >> "$out/exit-status.tsv"
  if [[ ! ",$allowed," == *",$code,"* ]]; then
    echo "$name failed unexpectedly with exit $code (allowed: $allowed)" >&2
    return "$code"
  fi
}
for m in nba:42 fiba:7; do
  rule=${m%:*}; seed=${m#*:}
  cli trace-hashes --rule "$rule" --seed "$seed" --ticks 200000 --require-finished \
    --out-htr "./$rule.htr" --out-spec "./$rule.spec" > "$out/$rule.trace.json"
  cli run --rule "$rule" --seed "$seed" --hash-chain --max-ticks 200000 --out-dir "./run-$rule" > "$out/$rule.run.json"
  cli slice-export --rule "$rule" --seed "$seed" --out "./$rule.hpsx" > "$out/$rule.slice.json"
  cli lint --rule "$rule" --seed "$seed" --max-ticks 200000 --require-finished > "$out/$rule.lint.json"
  expect_status "$rule.slice-diff" '0,3' cli slice-diff --input "./$rule.hpsx" --all-slices --policy "$policy" \
    --right home:OnBallAction:home_shoot_first > "$out/$rule.diff.json"
  cli slice-diff --input "./$rule.hpsx" --all-slices --right home:OnBallAction:heuristic_v1 > "$out/$rule.diff-identity.json"
  cli verify-chain --input "./$rule.hpsx" > "$out/$rule.verify.json"
  cli audit --rule "$rule" --games 2 --seed 42 --exp-id 11 > "$out/$rule.audit.json"
done
expect_status calibrate '0,1' cli calibrate --rule nba --home boston_five_out --away mile_high_hub --games 50 --exp-id 11 --seed 42 > "$out/calibrate.json"
find . -type f ! -name '*.sha256' ! -name 'digest.sha256' | sort | xargs sha256sum > "$out/digest.sha256"
