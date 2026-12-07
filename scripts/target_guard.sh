#!/usr/bin/env bash
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
target_input=${CARGO_TARGET_DIR:-target}
if [[ "$target_input" = /* ]]; then
  target_dir=$target_input
else
  target_dir="$repo_root/$target_input"
fi
if [[ -d "$target_dir" ]]; then
  target_dir=$(cd "$target_dir" && pwd -P)
else
  target_dir=$(cd "$(dirname "$target_dir")" && printf '%s/%s\n' "$PWD" "$(basename "$target_dir")")
fi

usage() {
  echo "Usage: bash scripts/target_guard.sh {report|check|clean-expired [--apply]}" >&2
  exit 2
}

command=${1:-}
case "$command" in
  report|check) [[ $# -eq 1 ]] || usage ;;
  clean-expired)
    [[ $# -le 2 ]] || usage
    apply=false
    if [[ ${2:-} == --apply ]]; then apply=true; elif [[ $# -eq 2 ]]; then usage; fi
    ;;
  *) usage ;;
esac

# Budgets use GiB (1024^3 bytes); du -sk reports KiB.
gib_kib=$((1024 * 1024))
total_soft=$((12 * gib_kib)); total_hard=$((16 * gib_kib))
incremental_soft=$((4 * gib_kib)); incremental_hard=$((6 * gib_kib))
verify_soft=$((1 * gib_kib)); verify_hard=$((2 * gib_kib))
filmroom_soft=$((1 * gib_kib)); filmroom_hard=$((3 * gib_kib))
measure_soft=0; measure_hard=$((1 * gib_kib))

size_kib() {
  local path=$1
  [[ -e "$path" ]] || { printf '0\n'; return; }
  du -sk "$path" 2>/dev/null | awk '{print $1}'
}
format_gib() {
  awk -v kib="$1" 'BEGIN { printf "%.2f GiB", kib / (1024 * 1024) }'
}
report_budget() {
  local label=$1 path=$2 soft=$3 hard=$4 actual state
  actual=$(size_kib "$path")
  state=OK
  if (( actual > hard )); then state=HARD; elif (( actual > soft )); then state=SOFT; fi
  printf '%-22s %8s  soft %s / hard %s  [%s]\n' \
    "$label" "$(format_gib "$actual")" "$(format_gib "$soft")" "$(format_gib "$hard")" "$state"
  if [[ $command == check ]]; then
    if (( actual > hard )); then
      printf 'target_guard: hard budget exceeded for %s (%s > %s)\n' \
        "$label" "$(format_gib "$actual")" "$(format_gib "$hard")" >&2
      return 1
    elif (( actual > soft )); then
      printf 'target_guard: soft budget exceeded for %s (%s > %s)\n' \
        "$label" "$(format_gib "$actual")" "$(format_gib "$soft")" >&2
    fi
  fi
  return 0
}

if [[ $command == report || $command == check ]]; then
  printf 'Artifact budget report (target: %s)\n' "$target_dir"
  failures=0
  report_budget target "$target_dir" "$total_soft" "$total_hard" || failures=1
  report_budget debug/incremental "$target_dir/debug/incremental" "$incremental_soft" "$incremental_hard" || failures=1
  report_budget verify "$target_dir/verify" "$verify_soft" "$verify_hard" || failures=1
  report_budget filmroom "$target_dir/filmroom" "$filmroom_soft" "$filmroom_hard" || failures=1
  report_budget measure "$target_dir/measure" "$measure_soft" "$measure_hard" || failures=1
  if [[ $command == check && $failures -ne 0 ]]; then
    echo 'target_guard: refusing validation before hard-budget cleanup; use report and clean-expired (dry-run first).' >&2
    exit 1
  fi
  exit 0
fi

# Expiration is conservative: direct child dirs only, explicit --apply required,
# and a .keep/.active marker anywhere below a candidate protects it. Recent
# file/directory changes refresh TTL. Incremental caches are never auto-deleted.
printf 'Expired-artifact candidates (dry-run=%s; target: %s)\n' "$([[ $apply == true ]] && echo no || echo yes)" "$target_dir"
for root_name in verify filmroom measure; do
  root="$target_dir/$root_name"
  [[ -d "$root" ]] || continue
  case "$root_name" in
    verify) ttl_days=30 ;;
    filmroom) ttl_days=14 ;;
    measure) ttl_days=1 ;;
  esac
  while IFS= read -r -d '' candidate; do
    [[ -d "$candidate" ]] || continue
    candidate_parent=$(cd "$(dirname "$candidate")" && pwd -P)
    [[ "$candidate_parent" == "$root" && "$candidate" != "$target_dir" ]] || continue
    if find "$candidate" \( -name .keep -o -name .active \) -print -quit 2>/dev/null | grep -q .; then
      printf 'KEEP     %s (contains .keep/.active)\n' "$candidate"
      continue
    fi
    recent=$(find "$candidate" \( -type f -o -type d \) -mmin "-$((ttl_days * 24 * 60))" -print -quit 2>/dev/null || true)
    if [[ -n "$recent" ]]; then
      printf 'RETAIN   %s (modified within %s days)\n' "$candidate" "$ttl_days"
      continue
    fi
    if [[ $apply == true ]]; then
      printf 'REMOVE   %s (expired: %s days; scoped scratch directory)\n' "$candidate" "$ttl_days"
      rm -r -- "$candidate"
    else
      printf 'EXPIRED  %s (eligible after %s days; dry-run only)\n' "$candidate" "$ttl_days"
    fi
  done < <(find "$root" -mindepth 1 -maxdepth 1 -type d -print0 2>/dev/null)
done
