#!/usr/bin/env bash
# Build and install (or update) Server Manager on this Ubuntu machine.
#
# Run it as your normal sudoer user from the source folder:
#   ./tools/install.sh            build + install/update (asks for sudo once)
#   ./tools/install.sh --deps     also install build dependencies first
#   ./tools/install.sh --tls /etc/ssl/ssl.pem [--tls-key /path/key.pem]
#                                 use your own certificate (a combined cert+key PEM, or a
#                                 cert plus --tls-key); remembered for later updates
#   ./tools/install.sh --tls self-signed   go back to the generated certificate
#
# Updating is the same command: builds are incremental, binaries are swapped
# atomically, and only services whose binary changed are restarted.
# Restarting the web service keeps everyone logged in (sessions live in the agent);
# restarting the agent signs everyone out.
set -euo pipefail

cd "$(dirname "$0")/.."
SRC=$PWD
PREFIX=/usr/lib/server-manager
ETC=/etc/server-manager

say() { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

[ "$(uname -s)" = Linux ] || die "install.sh runs on the Ubuntu server; from your Mac use tools/deploy.sh"
[ "$(id -u)" -ne 0 ] || die "run as your normal user, not root (it uses sudo for the install step)"

DEPS=0
TLS_CERT=""
TLS_KEY=""
while [ $# -gt 0 ]; do
  case "$1" in
    --deps) DEPS=1 ;;
    --tls) TLS_CERT=${2:?--tls needs a path (or 'self-signed')}; shift ;;
    --tls-key) TLS_KEY=${2:?--tls-key needs a path}; shift ;;
    *) die "unknown option: $1" ;;
  esac
  shift
done
[ -z "$TLS_KEY" ] || [ -n "$TLS_CERT" ] || die "--tls-key needs --tls"
case "$TLS_CERT" in ""|self-signed|/*) ;; *) die "--tls needs an absolute path" ;; esac
case "$TLS_KEY" in ""|/*) ;; *) die "--tls-key needs an absolute path" ;; esac

if [ "$DEPS" = 1 ]; then
  say "Installing build dependencies"
  sudo apt-get update -q
  sudo apt-get install -y -q build-essential pkg-config libpam0g-dev openssl rsync curl xz-utils smartmontools
  if ! command -v cargo >/dev/null && [ ! -x "$HOME/.cargo/bin/cargo" ]; then
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
  fi
fi
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || die "cargo not found; run with --deps"
[ -e /usr/include/security/pam_appl.h ] || die "libpam0g-dev missing; run with --deps"

# Node is only needed to build the UI. Distro packages can be too old for Vite and the
# npm lockfile format, so use a pinned official build kept in our own folder (never
# installed system-wide). Bump NODE_MAJOR to move to a newer LTS line.
NODE_MAJOR=24
NODE_ROOT="$HOME/.local/share/server-manager/node"
ensure_node() {
  local arch
  case "$(uname -m)" in
    x86_64) arch=x64 ;;
    aarch64) arch=arm64 ;;
    *) die "unsupported CPU architecture: $(uname -m)" ;;
  esac
  if [ -x "$NODE_ROOT/bin/node" ] && [[ "$("$NODE_ROOT/bin/node" -v)" == "v$NODE_MAJOR."* ]]; then
    return
  fi
  say "Downloading Node.js $NODE_MAJOR LTS (build-time only)"
  local base="https://nodejs.org/dist/latest-v$NODE_MAJOR.x" tmp
  tmp=$(mktemp -d)
  curl --proto '=https' --tlsv1.2 -fsSL "$base/SHASUMS256.txt" -o "$tmp/SHASUMS256.txt"
  local file
  file=$(grep -oE "node-v[0-9.]+-linux-$arch\.tar\.xz" "$tmp/SHASUMS256.txt" | head -1)
  [ -n "$file" ] || die "could not find a Node.js $NODE_MAJOR build for linux-$arch"
  curl --proto '=https' --tlsv1.2 -fsSL "$base/$file" -o "$tmp/$file"
  (cd "$tmp" && grep " $file\$" SHASUMS256.txt | sha256sum -c --quiet -) || die "Node.js checksum mismatch"
  rm -rf "$NODE_ROOT"
  mkdir -p "$NODE_ROOT"
  tar -xJf "$tmp/$file" -C "$NODE_ROOT" --strip-components=1
  rm -rf "$tmp"
}
ensure_node
export PATH="$NODE_ROOT/bin:$PATH"
# Own npm cache, so a ~/.npm left root-owned by an earlier `sudo npm` can't break builds.
export npm_config_cache="$HOME/.cache/server-manager/npm"
export npm_config_update_notifier=false

# Anything root-owned in the build tree (e.g. from running this script with sudo) would
# make the build fail halfway; catch it up front with the fix.
if [ -n "$(find "$SRC" "$npm_config_cache" -maxdepth 4 ! -user "$(id -u)" -print -quit 2>/dev/null)" ]; then
  die "some files under $SRC or $npm_config_cache are not owned by you; fix with:
  sudo chown -R $(id -un): $SRC $HOME/.cache/server-manager"
fi

# ---------- build (as you) ----------
say "Building UI"
(
  cd ui
  # Reinstall node modules only when the lockfile changed.
  stamp=node_modules/.lock-sha
  want=$(sha256sum package-lock.json | cut -d' ' -f1)
  if [ ! -f "$stamp" ] || [ "$(cat "$stamp")" != "$want" ]; then
    # Start clean: a previous failed install can leave a half-written node_modules.
    rm -rf node_modules
    npm ci --no-audit --no-fund
    echo "$want" > "$stamp"
  fi
  npm run build --silent
)

say "Building binaries (release)"
cargo build --release --locked -p server-manager-agent -p server-manager-web

# ---------- install (as root) ----------
say "Installing (sudo)"
sudo BIN="$SRC/target/release" PREFIX="$PREFIX" ETC="$ETC" TLS_CERT="$TLS_CERT" TLS_KEY="$TLS_KEY" bash "$SRC/packaging/install-root.sh"

port=$(grep -E '^SM_LISTEN=' "$ETC/web.env" 2>/dev/null | sed 's/.*://' || echo 9443)
say "Open https://$(hostname -I | awk '{print $1}'):${port:-9443}  (log in with your sudoer account)"
