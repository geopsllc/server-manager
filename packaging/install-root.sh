#!/usr/bin/env bash
# The root half of an install or update, shared by tools/install.sh (from source)
# and tools/get.sh (from a release). Run as root:
#
#   BIN=/dir/with/binaries [TLS_CERT=/path|self-signed] [TLS_KEY=/path] packaging/install-root.sh
#
# Installs the binaries, systemd units, PAM file and a TLS certificate, then starts
# the services, or restarts only the ones whose files changed.
set -euo pipefail
PKG=$(cd "$(dirname "$0")" && pwd)
BIN=${BIN:?set BIN to the folder holding server-manager-agent and server-manager-web}
PREFIX=${PREFIX:-/usr/lib/server-manager}
ETC=${ETC:-/etc/server-manager}
TLS_CERT=${TLS_CERT:-}
TLS_KEY=${TLS_KEY:-}
[ "$(id -u)" -eq 0 ] || { echo "install-root.sh must run as root" >&2; exit 1; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }
changed=()

# Runtime dependency: SMART monitoring.
if ! command -v smartctl >/dev/null; then
  echo "Installing smartmontools (disk health)"
  apt-get install -y -q smartmontools </dev/null >/dev/null
fi

# Service account + access groups.
getent group server-manager >/dev/null || groupadd --system server-manager
id server-manager >/dev/null 2>&1 || useradd --system --gid server-manager --no-create-home \
  --home-dir /nonexistent --shell /usr/sbin/nologin server-manager
groupadd --system -f server-manager-admin
groupadd --system -f server-manager-viewer

install -d -m 0755 "$PREFIX"
install -d -m 0755 "$ETC"
install -d -m 0750 -g server-manager "$ETC/tls"

# Binaries: atomic replace, remember which ones changed.
for bin in server-manager-agent server-manager-web; do
  new="$BIN/$bin"
  if ! cmp -s "$new" "$PREFIX/$bin"; then
    install -m 0755 "$new" "$PREFIX/.$bin.new"
    mv -f "$PREFIX/.$bin.new" "$PREFIX/$bin"
    changed+=("${bin}")
  fi
done

# Config files: units and PAM are ours (always refreshed); web.env is yours (only if missing).
for unit in server-manager-agent.service server-manager-web.service server-manager-web-tls.service; do
  if ! cmp -s "$PKG/systemd/$unit" "/etc/systemd/system/$unit"; then
    install -m 0644 "$PKG/systemd/$unit" "/etc/systemd/system/$unit"
    changed+=("${unit%.service}")
  fi
done
install -m 0644 "$PKG/pam/server-manager" /etc/pam.d/server-manager
[ -f "$ETC/web.env" ] || install -m 0644 "$PKG/web.env" "$ETC/web.env"
# The old default listened on IPv4 only; an untouched one becomes the dual-stack default.
if grep -qx 'SM_LISTEN=0.0.0.0:9443' "$ETC/web.env"; then
  sed -i 's/^SM_LISTEN=0\.0\.0\.0:9443$/SM_LISTEN=[::]:9443/' "$ETC/web.env"
  changed+=("server-manager-web")
  echo "web.env: now listening on IPv6 too (SM_LISTEN=[::]:9443)"
fi

# ---- TLS ----
# cert.pem / key.pem are either the generated self-signed pair or symlinks to your own
# files. systemd hands them to the web service (LoadCredential), so they can stay root-only.
if [ "$TLS_CERT" = self-signed ]; then
  if [ -L "$ETC/tls/cert.pem" ]; then
    rm -f "$ETC/tls/cert.pem" "$ETC/tls/key.pem"
    echo "TLS: switching back to a self-signed certificate"
  fi
elif [ -n "$TLS_CERT" ]; then
  key=${TLS_KEY:-$TLS_CERT}
  [ -f "$TLS_CERT" ] || die "certificate not found: $TLS_CERT"
  [ -f "$key" ] || die "key not found: $key"
  cpub=$(openssl x509 -in "$TLS_CERT" -noout -pubkey 2>/dev/null) || die "no certificate found in $TLS_CERT"
  kpub=$(openssl pkey -in "$key" -pubout 2>/dev/null) ||
    die "no private key found in $key (if the key is in a separate file, add --tls-key /path/to/key.pem)"
  [ "$cpub" = "$kpub" ] || die "the private key in $key does not belong to the certificate in $TLS_CERT"
  openssl x509 -in "$TLS_CERT" -noout -checkend 0 >/dev/null || echo "warning: $TLS_CERT has expired"
  # Keep a generated pair aside instead of deleting it.
  if [ -f "$ETC/tls/cert.pem" ] && [ ! -L "$ETC/tls/cert.pem" ]; then
    mv -f "$ETC/tls/cert.pem" "$ETC/tls/self-signed-cert.pem"
    mv -f "$ETC/tls/key.pem" "$ETC/tls/self-signed-key.pem" 2>/dev/null || true
  fi
  if [ "$(readlink "$ETC/tls/cert.pem" 2>/dev/null)" != "$TLS_CERT" ] || [ "$(readlink "$ETC/tls/key.pem" 2>/dev/null)" != "$key" ]; then
    ln -sfn "$TLS_CERT" "$ETC/tls/cert.pem"
    ln -sfn "$key" "$ETC/tls/key.pem"
    changed+=("server-manager-web")
  fi
  echo "TLS: using $TLS_CERT$([ "$key" = "$TLS_CERT" ] || echo " + $key") ($(openssl x509 -in "$TLS_CERT" -noout -subject -enddate | tr '\n' ' '))"
fi

# Self-signed TLS certificate when none is configured (replace with your own any time).
if [ ! -e "$ETC/tls/cert.pem" ]; then
  host=$(hostname -f 2>/dev/null || hostname)
  san="DNS:$host,DNS:$(hostname),DNS:localhost,IP:127.0.0.1"
  for ip in $(hostname -I 2>/dev/null); do san="$san,IP:$ip"; done
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 3650 \
    -subj "/CN=$host" -addext "subjectAltName=$san" \
    -keyout "$ETC/tls/key.pem" -out "$ETC/tls/cert.pem" 2>/dev/null
  chmod 0600 "$ETC/tls/key.pem"
  chmod 0644 "$ETC/tls/cert.pem"
  changed+=("server-manager-web")
fi

# Restart the web service when the certificate files change (renewals). Watches the real
# files behind the symlinks; systemd also catches atomic replace-by-rename.
watch=$(mktemp)
{
  echo "[Unit]"
  echo "Description=Watch the Server Manager TLS certificate for renewals"
  echo
  echo "[Path]"
  readlink -f "$ETC/tls/cert.pem" | sed 's/^/PathChanged=/'
  [ "$(readlink -f "$ETC/tls/key.pem")" = "$(readlink -f "$ETC/tls/cert.pem")" ] ||
    readlink -f "$ETC/tls/key.pem" | sed 's/^/PathChanged=/'
  echo "Unit=server-manager-web-tls.service"
  echo
  echo "[Install]"
  echo "WantedBy=multi-user.target"
} > "$watch"
path_changed=0
# Credentials drop-in with the resolved paths (systemd won't be asked to follow symlinks).
dropin=$(mktemp)
{
  echo "# Written by install.sh; re-run it with --tls to change the certificate."
  echo "[Service]"
  echo "LoadCredential=tls-cert:$(readlink -f "$ETC/tls/cert.pem")"
  echo "LoadCredential=tls-key:$(readlink -f "$ETC/tls/key.pem")"
} > "$dropin"
install -d -m 0755 /etc/systemd/system/server-manager-web.service.d
if ! cmp -s "$dropin" /etc/systemd/system/server-manager-web.service.d/tls.conf; then
  install -m 0644 "$dropin" /etc/systemd/system/server-manager-web.service.d/tls.conf
  changed+=("server-manager-web")
fi
rm -f "$dropin"
if ! cmp -s "$watch" /etc/systemd/system/server-manager-web-tls.path; then
  install -m 0644 "$watch" /etc/systemd/system/server-manager-web-tls.path
  path_changed=1
fi
rm -f "$watch"

systemctl daemon-reload
systemctl enable -q server-manager-web-tls.path
if [ "$path_changed" = 1 ]; then systemctl restart server-manager-web-tls.path; else systemctl start server-manager-web-tls.path; fi
if ! systemctl is-enabled -q server-manager-agent 2>/dev/null; then
  systemctl enable --now server-manager-agent server-manager-web
  echo "Installed and started."
else
  # No `printf | grep -q` here: grep stops reading at the first match, printf can then
  # fail with a broken pipe, and under pipefail the match reads as a miss.
  restart=()
  for u in server-manager-agent server-manager-web; do
    for c in "${changed[@]:-}"; do
      if [ "$c" = "$u" ]; then restart+=("$u"); break; fi
    done
  done
  if [ ${#restart[@]} -eq 0 ]; then
    echo "Already up to date; nothing restarted."
  else
    # Agent first, so the web side reconnects to the new one.
    systemctl restart "${restart[@]}"
    echo "Restarted: ${restart[*]}"
  fi
fi
systemctl --no-pager --lines=0 status server-manager-agent server-manager-web | grep -E '●|Active:' || true
