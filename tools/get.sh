#!/usr/bin/env bash
# Install or update Server Manager from the latest GitHub release: no build tools needed.
#
#   curl -fsSL https://raw.githubusercontent.com/geopsllc/server-manager/main/tools/get.sh | sudo bash
#
# Options (after `sudo bash -s --`):
#   --version v0.2.0           a specific release instead of the latest
#   --tls /etc/ssl/site.pem    use your certificate (combined cert+key PEM, or add --tls-key)
#   --tls-key /etc/ssl/key.pem
#   --tls self-signed          go back to the generated certificate
#   --uninstall                stop and remove Server Manager (keeps /etc/server-manager)
#   --uninstall --purge        also remove its settings, state, service user and groups
#
# Running it again updates in place: only services whose files changed are restarted.
set -euo pipefail

# Everything is in main(), so `curl | bash` reads the whole script before running any of
# it (a command reading stdin can't swallow the rest).
main() {
  REPO=${SM_REPO:-geopsllc/server-manager}
  RELEASE=latest
  TLS_CERT=""
  TLS_KEY=""
  UNINSTALL=0
  PURGE=0

  say() { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
  die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

  while [ $# -gt 0 ]; do
    case "$1" in
      --version) RELEASE=${2:?--version needs a tag like v0.1.0}; shift ;;
      --tls) TLS_CERT=${2:?--tls needs a path (or 'self-signed')}; shift ;;
      --tls-key) TLS_KEY=${2:?--tls-key needs a path}; shift ;;
      --uninstall) UNINSTALL=1 ;;
      --purge) PURGE=1 ;;
      -h|--help) echo "usage: get.sh [--version vX.Y.Z] [--tls /path [--tls-key /path] | --tls self-signed] | --uninstall [--purge]"; exit 0 ;;
      *) die "unknown option: $1" ;;
    esac
    shift
  done

  [ "$(uname -s)" = Linux ] || die "Server Manager runs on Linux (Ubuntu)"
  [ "$(id -u)" -eq 0 ] || die "run as root: curl -fsSL https://raw.githubusercontent.com/$REPO/main/tools/get.sh | sudo bash"
  [ -d /run/systemd/system ] || die "systemd is required"
  [ "$PURGE" = 0 ] || [ "$UNINSTALL" = 1 ] || die "--purge goes with --uninstall"
  [ -z "$TLS_KEY" ] || [ -n "$TLS_CERT" ] || die "--tls-key needs --tls"
  case "$TLS_CERT" in ""|self-signed|/*) ;; *) die "--tls needs an absolute path" ;; esac
  case "$TLS_KEY" in ""|/*) ;; *) die "--tls-key needs an absolute path" ;; esac

  if [ "$UNINSTALL" = 1 ]; then
    say "Removing Server Manager"
    systemctl disable --now server-manager-web-tls.path server-manager-web server-manager-agent 2>/dev/null || true
    rm -f /etc/systemd/system/server-manager-agent.service /etc/systemd/system/server-manager-web.service \
      /etc/systemd/system/server-manager-web-tls.service /etc/systemd/system/server-manager-web-tls.path \
      /etc/pam.d/server-manager
    rm -rf /etc/systemd/system/server-manager-web.service.d /usr/lib/server-manager /run/server-manager
    systemctl daemon-reload
    if [ "$PURGE" = 1 ]; then
      rm -rf /etc/server-manager /var/lib/server-manager
      userdel server-manager 2>/dev/null || true
      for g in server-manager server-manager-admin server-manager-viewer; do groupdel "$g" 2>/dev/null || true; done
      say "Removed, settings and state included."
    else
      say "Removed. Settings stay in /etc/server-manager (add --purge to remove them too)."
    fi
    exit 0
  fi

  # Read os-release in a subshell: its variables (VERSION, ID…) must not leak in here.
  os=$(. /etc/os-release 2>/dev/null && echo "$ID|$PRETTY_NAME")
  [ "${os%%|*}" = ubuntu ] || printf '\033[1;33mwarning:\033[0m made for Ubuntu; this is %s\n' "${os#*|}"

  case "$(uname -m)" in
    x86_64) arch=x86_64 ;;
    aarch64|arm64) arch=aarch64 ;;
    *) die "no release build for $(uname -m); build from source with tools/install.sh" ;;
  esac
  for c in curl tar sha256sum openssl; do command -v "$c" >/dev/null || die "$c is missing (apt install $c)"; done

  asset="server-manager-linux-$arch.tar.gz"
  if [ "$RELEASE" = latest ]; then
    base="https://github.com/$REPO/releases/latest/download"
  else
    base="https://github.com/$REPO/releases/download/$RELEASE"
  fi

  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  say "Downloading $asset ($RELEASE)"
  curl --proto '=https' --tlsv1.2 -fsSL "$base/$asset" -o "$tmp/$asset" || die "download failed: $base/$asset"
  curl --proto '=https' --tlsv1.2 -fsSL "$base/$asset.sha256" -o "$tmp/$asset.sha256" || die "download failed: $base/$asset.sha256"
  (cd "$tmp" && sha256sum -c --quiet "$asset.sha256") || die "checksum mismatch for $asset"
  tar -xzf "$tmp/$asset" -C "$tmp"
  [ -x "$tmp/server-manager/packaging/install-root.sh" ] || die "unexpected release layout"
  say "Installing $("$tmp/server-manager/server-manager-web" --version 2>/dev/null || echo "$RELEASE")"

  BIN="$tmp/server-manager" TLS_CERT="$TLS_CERT" TLS_KEY="$TLS_KEY" bash "$tmp/server-manager/packaging/install-root.sh"

  port=$(grep -E '^SM_LISTEN=' /etc/server-manager/web.env 2>/dev/null | sed 's/.*://' || true)
  say "Open https://$(hostname -I | awk '{print $1}'):${port:-9443} and log in with a sudoer account"
  echo "    (or one in the server-manager-admin group; server-manager-viewer gets read-only access)"
}

main "$@"
