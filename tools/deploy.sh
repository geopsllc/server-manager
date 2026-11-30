#!/usr/bin/env bash
# Push your local changes to the server and install them, in one command:
#
#   tools/deploy.sh nas                 # host from ~/.ssh/config, or user@host
#   tools/deploy.sh nas --deps          # first time: also install build tools there
#   tools/deploy.sh nas --tls /etc/ssl/ssl.pem   # use your certificate (path on the server)
#   SM_REMOTE_DIR=src/sm tools/deploy.sh nas
#
# It rsyncs the working tree (uncommitted changes included) to the server and
# runs tools/install.sh there. The server keeps its own target/ and node_modules,
# so rebuilds are incremental: a UI-only change takes a few seconds and restarts
# only the web service, which keeps you logged in.
set -euo pipefail

HOST=${1:?usage: tools/deploy.sh <ssh-host> [--deps] [--tls /path/on/server.pem [--tls-key /path]]}
shift
REMOTE_DIR=${SM_REMOTE_DIR:-server-manager-src}

cd "$(dirname "$0")/.."

printf '\033[1;34m==>\033[0m Syncing to %s:~/%s\n' "$HOST" "$REMOTE_DIR"
rsync -az --delete \
  --exclude '/target/' --exclude '/dev/' --exclude '/.git/' \
  --exclude '/ui/node_modules/' --exclude '/ui/dist/' --exclude '.DS_Store' \
  ./ "$HOST:$REMOTE_DIR/"

# -t gives sudo a terminal for its password prompt.
# Quote options for the remote shell (printf with no arguments would still emit '').
args=""
[ $# -eq 0 ] || args=$(printf '%q ' "$@")
ssh -t "$HOST" "cd ~/$REMOTE_DIR && ./tools/install.sh $args"
