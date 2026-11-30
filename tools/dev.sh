#!/usr/bin/env bash
# Local development (macOS or Linux, no root): mock agent + web server on
# http://127.0.0.1:9443 serving the built UI. Any username with any non-empty
# password logs in; username "viewer" gets the read-only role.
#
# For hot-reloading UI work, also run `npm run dev` in ui/ and open
# http://localhost:5173 (it proxies /api to this server).
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p dev

if [ "${SKIP_UI:-}" != 1 ]; then
  (cd ui && { [ -d node_modules ] || npm ci --no-audit --no-fund; } && npm run build --silent)
fi
cargo build -q -p server-manager-agent -p server-manager-web

SOCK="$PWD/dev/agent.sock"
target/debug/server-manager-agent --mock --socket "$SOCK" &
AGENT=$!
trap 'kill $AGENT 2>/dev/null || true' EXIT INT TERM
for _ in $(seq 50); do [ -S "$SOCK" ] && break; sleep 0.1; done

target/debug/server-manager-web --listen 127.0.0.1:9443 --agent-socket "$SOCK"
