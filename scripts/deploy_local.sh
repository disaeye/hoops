#!/usr/bin/env bash
# Local deployment of hoops-server as a transient systemd --user unit.
#
# Follows the convention already used on this machine:
#   data/hoops-local-dev/releases/<short-sha>/{REVISION,hoops-server,configs/,viewer/}
#   unit hoops-local-<port>.service — "Hoops local development (<short-sha>, port <port>)"
#   GET /api/v1/health → data/hoops-local-dev/health.json
#
# Usage: scripts/deploy_local.sh [--port 31110] [--skip-build]
# The binary is taken from cargo's own target directory, so CARGO_TARGET_DIR
# (for example a clean target that the official gates ran in) is honoured instead
# of copying a stale target/release/hoops-server from a shared default target.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

port=31110
build=1
while (($#)); do
  case "$1" in
    --port) port=$2; shift 2 ;;
    --skip-build) build=0; shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

sha="$(git rev-parse HEAD)"
short="${sha:0:7}"
if [[ -n "$(git status --porcelain --untracked-files=no)" ]]; then
  echo "refusing to deploy: tracked files are modified; commit or stash first" >&2
  exit 1
fi

if ((build)); then
  cargo build --release --locked -p hoops-server
fi
target_dir="$(cargo metadata --format-version 1 --no-deps --offline \
  | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>process.stdout.write(JSON.parse(s).target_directory))')"

root="$PWD"
data_root="$root/data/hoops-local-dev"
server_data="$root/data/hoops-server"
release="$data_root/releases/$short"
rm -rf "$release"
mkdir -p "$release"
cp "$target_dir/release/hoops-server" "$release/hoops-server"
cp -R configs "$release/configs"
cp -R viewer "$release/viewer"
printf '%s\n' "$sha" > "$release/REVISION"

unit="hoops-local-${port}"
if systemctl --user is-active --quiet "$unit.service"; then
  systemctl --user stop "$unit.service"
fi
# The unit is transient with CollectMode=inactive-or-failed: wait until it is gone.
for _ in $(seq 1 50); do
  systemctl --user status "$unit.service" &>/dev/null || break
  sleep 0.2
done

systemd-run --user --unit="$unit" --collect \
  -p "Description=Hoops local development ($short, port $port)" \
  -p Restart=on-failure \
  -p RestartSec=2s \
  --working-directory="$release" \
  "$release/hoops-server" --bind "127.0.0.1:$port" --data-dir "$server_data"

for _ in $(seq 1 100); do
  if body="$(curl -fsS -m 2 "http://127.0.0.1:$port/api/v1/health" 2>/dev/null)"; then
    printf '%s\n' "$body" > "$data_root/health.json"
    echo "deployed $short -> $unit.service (http://127.0.0.1:$port)"
    printf '%s\n' "$body"
    exit 0
  fi
  sleep 0.2
done

echo "server did not become healthy within 20s" >&2
systemctl --user status "$unit.service" --no-pager >&2 || true
exit 1
