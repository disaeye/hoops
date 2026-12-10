#!/usr/bin/env bash
# Foreground, loopback-only development service. Never uses deployment WAL data
# or replaces a systemd unit. A fresh data directory is used on each start.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

port=31111
binary=
while (( $# )); do
  case "$1" in
    --port|--binary)
      if (( $# < 2 )) || [[ -z $2 || $2 == --* ]]; then
        printf 'dev_local.sh: missing value for %s\n' "$1" >&2
        exit 2
      fi
      if [[ $1 == --port ]]; then port=$2; else binary=$2; fi
      shift 2 ;;
    *) echo 'Usage: bash scripts/dev_local.sh [--port PORT] [--binary PATH]' >&2; exit 2 ;;
  esac
done
if [[ ! $port =~ ^[0-9]{1,5}$ ]] || (( 10#$port > 65535 )); then
  echo 'dev_local.sh: port must be 0..65535 (0 picks a free port)' >&2
  exit 2
fi
if [[ -z $binary ]]; then
  # Keep the foreground development data separate from both deployment and its build cache.
  export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-target/dev-fast}
  bash scripts/cargo_dev.sh build --locked -p hoops-server
  binary=$CARGO_TARGET_DIR/debug/hoops-server
fi
[[ $binary == /* ]] || binary="$PWD/$binary"
if [[ ! -f $binary || ! -x $binary ]]; then
  printf 'dev_local.sh: not an executable server binary: %s\n' "$binary" >&2
  exit 2
fi

root="$PWD/data/hoops-dev-sessions"
mkdir -p -- "$root"
data=$(mktemp -d "$root/run.XXXXXXXX")
printf 'Dev PID %s; isolated data: %s\n' "$$" "$data" >&2
printf 'Reload validated configs: kill -HUP %s\n' "$$" >&2
exec "$binary" --bind "127.0.0.1:$((10#$port))" --data-dir "$data" \
  --configs-dir "$PWD/configs" --viewer-dir "$PWD/viewer" --dev-reload
