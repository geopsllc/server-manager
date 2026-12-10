#!/usr/bin/env bash
# root-control: install and manage Heartwood nodes (relay and forger) for the
# IceRoot network. Not affiliated with or endorsed by the IceRoot project.
#
# Runs as the node's own (non-root) user on Linux x86-64. Follows
# docs.iceroot.com/network/run-a-testnet-node and /network/validators
# (checked 2026-12-07 against release v0.1.0-testnet.1).
#
# Rules this script keeps:
#   - refuses to run as root;
#   - never prints, logs or passes passphrases or key material on a command
#     line: heartwood reads them from 0600 passphrase files;
#   - key files, passphrase files and node configs stay mode 0600 in 0700 dirs;
#   - every downloaded release is checked against SHA256SUMS, and SHA256SUMS
#     against its GPG signature from the pinned IceRoot release key.

# jq programs are single-quoted on purpose.
# shellcheck disable=SC2016

set -Eeuo pipefail
umask 077

if [ -z "${BASH_VERSINFO:-}" ] || [ "${BASH_VERSINFO[0]}" -lt 4 ] \
   || { [ "${BASH_VERSINFO[0]}" -eq 4 ] && [ "${BASH_VERSINFO[1]}" -lt 4 ]; }; then
    echo "root-control needs bash 4.4 or later" >&2; exit 1
fi

TOOL_VERSION=0.2.0
REPO=iceroot-network/heartwood-core
TOKEN=heartwood

NET=${ROOT_CONTROL_NETWORK:-${ICEROOT_NETWORK:-testnet}}
YES=0

# ---------------------------------------------------------------- output ---

if [ -t 1 ] && [ -z "${NO_COLOR:-}" ] && [ "${TERM:-dumb}" != dumb ]; then
    C_ACC=$'\e[38;2;115;191;255m'; C_OK=$'\e[32m'
    C_WARN=$'\e[33m'; C_ERR=$'\e[31m'; C_B=$'\e[1m'; C_0=$'\e[0m'
else
    C_ACC=; C_OK=; C_WARN=; C_ERR=; C_B=; C_0=
fi

step() { printf '%s==>%s %s%s%s\n' "$C_ACC" "$C_0" "$C_B" "$*" "$C_0"; }
info() { printf '    %s\n' "$*"; }
ok()   { printf '    %sok%s %s\n' "$C_OK" "$C_0" "$*"; }
warn() { printf '%swarning:%s %s\n' "$C_WARN" "$C_0" "$*" >&2; }
die()  { printf '%serror:%s %s\n' "$C_ERR" "$C_0" "$*" >&2; exit 1; }

confirm() { # confirm "question" -> 0 yes, 1 no. Default no.
    [ "$YES" = 1 ] && return 0
    [ -t 0 ] || die "$1: needs an answer; run in a terminal or pass --yes"
    local a
    read -r -p "$1 [y/N] " a
    case "$a" in [yY]|[yY][eE][sS]) return 0 ;; *) return 1 ;; esac
}

TMP_DIRS=()
cleanup() {
    local d
    for d in "${TMP_DIRS[@]+"${TMP_DIRS[@]}"}"; do rm -rf -- "${d:?}"; done
}
trap cleanup EXIT

# --------------------------------------------------------------- network ---

load_network() {
    case "$NET" in
        testnet)
            P2P_PORT=17668
            API_PORT=17669
            CHAIN_ID=17668
            ADDR_HRP=tice
            GENESIS=355df584875be7a1f2d5c581afc3e6cb161e70fc9ea114922336139c16a9f454
            SIGNING_FPR=53D39696212AC109D478F9E1F97F54EADC7EA44B
            # The release that carries the join bundle (genesis + exceptions).
            JOIN_TAG=v0.1.0-testnet.1
            # Hashes pinned from the docs and release notes, checked on top
            # of the signed SHA256SUMS. Format: TAG FILE SHA256.
            PINNED_SHA256="
v0.1.0-testnet.1 heartwood-v0.1.0-testnet.1-x86_64-unknown-linux-gnu.tar.gz 175df53d4bd6edc99a5b03113a1c7dbb6080a244489537d04401b98cb9c36665
v0.1.0-testnet.1 join-bundle.tar.gz a164f30c60df86c4a9bd5d5814807d8985079257c87b3b030502e7b45a877a44
"
            SEEDS_JSON='{
    "list": [
        { "ip": "2.31.201.27", "port": 17668, "nodeId": "45924de95710292eecfb5a1df3ff0364c625bb7973f4a24c3a231f2db2ed8575" },
        { "ip": "2.31.191.43", "port": 17668, "nodeId": "9c2db97363d6cade782193cfbd683ea8d96328c7a4d5b487a712da0109c52fbf" },
        { "ip": "89.167.66.184", "port": 17668, "nodeId": "d0f5ba377208cb6cde06b22a71ea7c5dca709ed2ce36b13a3a6520d237f1dba3" }
    ]
}'
            ;;
        mainnet)
            # Placeholder: mainnet is planned for 2027-02-05 and nothing below
            # is published yet except the ports. Fill in every empty value
            # from the official announcement, then remove the die line.
            P2P_PORT=7668
            API_PORT=7669
            CHAIN_ID=
            ADDR_HRP=ice
            GENESIS=
            SIGNING_FPR=
            JOIN_TAG=
            PINNED_SHA256=
            SEEDS_JSON=
            die "mainnet is not launched yet (planned 2027-02-05): release, genesis and seeds are not published. Fill in the mainnet profile in load_network() once they are."
            ;;
        *) die "unknown network '$NET' (use testnet or mainnet)" ;;
    esac

    BIN_DIR=$HOME/.local/bin
    HW=$BIN_DIR/heartwood
    CONF_ROOT=$HOME/.config/heartwood
    CONF_DIR=$CONF_ROOT/$NET
    DATA_DIR=$HOME/.local/share/heartwood/$NET
    LOG_DIR=$HOME/.local/state/heartwood/$NET
    DL_ROOT=$HOME/heartwood-download
    UNIT_DIR=$HOME/.config/systemd/user
    STATE_FILE=$HOME/.config/root-control/$NET.env
    # The tool was called iceroot-node until 0.2.0: carry its state over once.
    if [ ! -e "$HOME/.config/root-control" ] && [ -d "$HOME/.config/iceroot-node" ] \
       && [ ! -L "$HOME/.config/iceroot-node" ]; then
        mv "$HOME/.config/iceroot-node" "$HOME/.config/root-control"
    fi
    BACKUP_DIR=$HOME/heartwood-backups

    NODE_PASS=$(pick_pass node)
    CONS_PASS=$(pick_pass consensus)
}

# Passphrase files: ~/heartwood-<net>-<kind>.pass. For testnet, a
# ~/heartwood-node.pass made by following the docs by hand is adopted.
# ROOT_CONTROL_NODE_PASS / ROOT_CONTROL_CONSENSUS_PASS override (the older
# ICEROOT_* names still work).
pick_pass() {
    local kind=$1 override=
    case "$kind" in
        node) override=${ROOT_CONTROL_NODE_PASS:-${ICEROOT_NODE_PASS:-}} ;;
        consensus) override=${ROOT_CONTROL_CONSENSUS_PASS:-${ICEROOT_CONSENSUS_PASS:-}} ;;
    esac
    if [ -n "$override" ]; then printf '%s' "$override"; return; fi
    local mine=$HOME/heartwood-$NET-$kind.pass docs=$HOME/heartwood-$kind.pass
    if [ ! -e "$mine" ] && [ "$NET" = testnet ] && [ -e "$docs" ]; then
        printf '%s' "$docs"
    else
        printf '%s' "$mine"
    fi
}

unit_name() { printf '%s-%s-%s.service' "$TOKEN" "$NET" "$1"; }
FIRST_UNIT_ROLE=forger-first   # transient unit for the --never-signed run

state_get() { # state_get KEY
    [ -f "$STATE_FILE" ] || return 0
    sed -n "s/^$1=//p" "$STATE_FILE" | tail -n 1
}
state_set() { # state_set KEY VALUE (value: no newlines)
    mkdir -p "$(dirname "$STATE_FILE")"
    chmod 700 "$(dirname "$STATE_FILE")"
    local tmp
    tmp=$(mktemp "$STATE_FILE.XXXXXX")
    if [ -f "$STATE_FILE" ]; then grep -v "^$1=" "$STATE_FILE" > "$tmp" || true; fi
    printf '%s=%s\n' "$1" "$2" >> "$tmp"
    chmod 600 "$tmp"
    mv -f "$tmp" "$STATE_FILE"
}

# ---------------------------------------------------------------- checks ---

refuse_root() {
    if [ "$(id -u)" -eq 0 ]; then
        die "do not run as root. Log in as the node's own user (sudo is only used for ufw)."
    fi
    [ -n "${HOME:-}" ] && [ -d "$HOME" ] || die "HOME is not set: the node stops at start without it"
    # systemctl --user needs the user's runtime dir (missing after su/sudo -u).
    if [ -z "${XDG_RUNTIME_DIR:-}" ] && [ -d "/run/user/$(id -u)" ]; then
        XDG_RUNTIME_DIR=/run/user/$(id -u)
        export XDG_RUNTIME_DIR
    fi
}

need_linux() {
    [ "$(uname -s) $(uname -m)" = "Linux x86_64" ] \
        || die "Heartwood release binaries are Linux x86-64 only (this is $(uname -sm))"
}

need_cmds() {
    local c missing=()
    for c in "$@"; do command -v "$c" >/dev/null 2>&1 || missing+=("$c"); done
    [ ${#missing[@]} -eq 0 ] || die "missing commands: ${missing[*]} (Debian/Ubuntu: sudo apt install ${missing[*]})"
}

need_hw() { [ -x "$HW" ] || die "heartwood is not installed at $HW (run: root-control install-relay)"; }

# file_mode PATH -> octal mode, e.g. 600
file_mode() { stat -c '%a' -- "$1"; }

# Make a secret file private, refuse symlinks (heartwood refuses them too).
lock_file() {
    [ -L "$1" ] && die "$1 is a symlink: heartwood refuses linked key files; replace it with the real file"
    [ -f "$1" ] || return 0
    if [ "$(file_mode "$1")" != 600 ]; then
        chmod 600 -- "$1"
        info "set $1 to mode 0600"
    fi
}

lock_dir() {
    [ -d "$1" ] || return 0
    [ "$(file_mode "$1")" = 700 ] || chmod 700 -- "$1"
}

# A path we may put into a systemd unit / sed expression without quoting.
plain_path() { [[ $1 =~ ^/[A-Za-z0-9._/-]+$ ]]; }

valid_ipv4() {
    local ip=$1 IFS=. o
    [[ $ip =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]] || return 1
    # shellcheck disable=SC2086
    set -- $ip
    for o in "$@"; do [ "$((10#$o))" -le 255 ] || return 1; done
}
valid_ipv6() { [[ $1 =~ ^[0-9A-Fa-f:.]+$ ]] && [[ $1 == *:* ]] && [ ${#1} -le 45 ]; }
valid_ip() { valid_ipv4 "$1" || valid_ipv6 "$1"; }
valid_node_id() { [[ $1 =~ ^[0-9a-f]{64}$ ]]; }
valid_address() { [[ $1 =~ ^${ADDR_HRP}1[ac-hj-np-z02-9]{20,100}$ ]]; }

# ------------------------------------------------------------ passphrases ---

# ensure_pass FILE LABEL: create a 0600 passphrase file if missing. Asks
# whether to generate one (docs default) or type one; never echoes it.
ensure_pass() {
    local f=$1 label=$2 a p1 p2
    if [ -e "$f" ]; then
        lock_file "$f"
        [ -s "$f" ] || die "$f is empty"
        ok "$label passphrase file $f (0600)"
        return
    fi
    plain_path "$f" || die "passphrase path $f must be a plain absolute path"
    a=g
    if [ -t 0 ] && [ "$YES" != 1 ]; then
        read -r -p "    $label passphrase: [g]enerate a random one (recommended) or [t]ype your own? [g/t] " a
    fi
    case "$a" in
        t|T)
            while :; do
                read -r -s -p "    type the $label passphrase (min 12 chars): " p1; printf '\n'
                read -r -s -p "    again: " p2; printf '\n'
                if [ "$p1" != "$p2" ]; then warn "they differ, try again"; continue; fi
                if [ ${#p1} -lt 12 ]; then warn "too short, try again"; continue; fi
                break
            done
            ( umask 077; printf '%s\n' "$p1" > "$f" )
            p1=; p2=
            ;;
        *)
            ( umask 077; head -c 24 /dev/urandom | base64 > "$f" )
            ;;
    esac
    chmod 600 "$f"
    ok "wrote $label passphrase file $f (0600)"
    info "the wallet's Validator tab asks for this passphrase: read it yourself on the server"
    info "(this tool never prints it) and keep a copy apart from the key file backups"
}

# --------------------------------------------------------------- release ---

curl_get() { curl -fsSL --proto '=https' --tlsv1.2 --retry 3 "$@"; }

# resolve_tag [TAG|latest] -> newest non-draft release of this network.
resolve_tag() {
    local want=${1:-latest} tag
    if [ "$want" != latest ]; then
        [[ $want =~ ^v[0-9A-Za-z.+-]+$ ]] || die "bad release tag '$want'"
        printf '%s' "$want"; return
    fi
    tag=$(curl_get -H 'Accept: application/vnd.github+json' \
            "https://api.github.com/repos/$REPO/releases?per_page=30" \
          | jq -r --arg n "-$NET." \
            '[.[] | select(.draft | not) | select(.tag_name | contains($n))][0].tag_name // empty') \
        || die "could not list releases of $REPO"
    [ -n "$tag" ] || die "no $NET release found in $REPO"
    [[ $tag =~ ^v[0-9A-Za-z.+-]+$ ]] || die "unexpected tag '$tag'"
    printf '%s' "$tag"
}

# fetch_sums TAG: sets REL_DIR to the release's download dir, whose
# SHA256SUMS is verified against the pinned IceRoot release key.
REL_DIR=
fetch_sums() {
    local tag=$1 dir base gh fprs status f
    dir=$DL_ROOT/$tag
    mkdir -p "$dir"; chmod 700 "$DL_ROOT" "$dir"
    base=https://github.com/$REPO/releases/download/$tag
    for f in SHA256SUMS SHA256SUMS.asc signing-key.asc; do
        curl_get -o "$dir/$f" "$base/$f" || die "could not download $f of $tag"
    done
    # A throwaway keyring: nothing is added to the user's own GPG setup.
    gh=$(mktemp -d "$dir/.gnupg.XXXXXX"); chmod 700 "$gh"; TMP_DIRS+=("$gh")
    gpg --homedir "$gh" --batch --quiet --import "$dir/signing-key.asc" 2>/dev/null \
        || die "could not import signing-key.asc of $tag"
    fprs=$(gpg --homedir "$gh" --batch --with-colons --fingerprint 2>/dev/null | awk -F: '$1=="fpr"{print $10}')
    grep -qx "$SIGNING_FPR" <<<"$fprs" \
        || die "signing-key.asc of $tag is not the pinned IceRoot release key $SIGNING_FPR"
    status=$(gpg --homedir "$gh" --batch --status-fd 1 --verify "$dir/SHA256SUMS.asc" "$dir/SHA256SUMS" 2>/dev/null) \
        || die "GPG signature check of SHA256SUMS failed for $tag: stop, do not install"
    awk -v f="$SIGNING_FPR" '$1=="[GNUPG:]" && $2=="VALIDSIG" && ($3==f || $12==f) {found=1} END {exit !found}' <<<"$status" \
        || die "SHA256SUMS of $tag is not signed by $SIGNING_FPR: stop, do not install"
    ok "SHA256SUMS of $tag: good signature from $SIGNING_FPR"
    REL_DIR=$dir
}

# sum_for DIR FILE -> the sha256 SHA256SUMS lists for FILE (exactly one).
sum_for() {
    local hashes
    hashes=$(awk -v f="$2" '{n=$2; sub(/^\*/, "", n)} n==f {print $1}' "$1/SHA256SUMS")
    [ -n "$hashes" ] || return 1
    [ "$(wc -l <<<"$hashes")" -eq 1 ] || die "SHA256SUMS lists $2 more than once"
    [[ $hashes =~ ^[0-9a-f]{64}$ ]] || die "SHA256SUMS has a malformed line for $2"
    printf '%s' "$hashes"
}

# fetch_asset TAG DIR FILE: download FILE into DIR and verify it.
fetch_asset() {
    local tag=$1 dir=$2 file=$3 want pinned have
    want=$(sum_for "$dir" "$file") || die "SHA256SUMS of $tag does not list $file"
    pinned=$(awk -v t="$tag" -v f="$file" '$1==t && $2==f {print $3}' <<<"$PINNED_SHA256")
    if [ -n "$pinned" ] && [ "$pinned" != "$want" ]; then
        die "SHA256SUMS of $tag disagrees with the pinned hash of $file: stop"
    fi
    if [ ! -f "$dir/$file" ] || [ "$(sha256sum "$dir/$file" | cut -d' ' -f1)" != "$want" ]; then
        curl_get -o "$dir/$file.part" "https://github.com/$REPO/releases/download/$tag/$file" \
            || die "could not download $file"
        mv -f "$dir/$file.part" "$dir/$file"
    fi
    have=$(sha256sum "$dir/$file" | cut -d' ' -f1)
    if [ "$have" != "$want" ]; then
        mv -f "$dir/$file" "$dir/$file.bad"
        die "checksum of $file does not match the signed SHA256SUMS: stop (kept as $dir/$file.bad)"
    fi
    ok "$file sha256 $have"
}

# tar_check ARCHIVE: refuse absolute paths, .. and links/devices.
tar_check() {
    local listing types p
    listing=$(tar -tzvf "$1") || die "cannot read $1"
    types=$(awk '{print substr($1,1,1)}' <<<"$listing")
    if grep -q '[lhbcp]' <<<"$types"; then die "$1 contains links or device files: refusing"; fi
    while IFS= read -r p; do
        case "$p" in /*|..|../*|*/../*|*/..) die "$1 has unsafe path $p" ;; esac
    done < <(tar -tzf "$1")
}

# get_binary TAG: sets NEW_BIN to a verified, extracted heartwood binary.
NEW_BIN=
get_binary() {
    local tag=$1 dir asset member ex members verbose
    fetch_sums "$tag"; dir=$REL_DIR
    asset=$(awk '{n=$2; sub(/^\*/, "", n); print n}' "$dir/SHA256SUMS" \
            | grep -E "^heartwood-${tag//./\\.}-.*\.tar\.gz$" \
            | grep -E 'x86_64.*linux|linux.*x86_64' | head -n 1 || true)
    [ -n "$asset" ] || die "no Linux x86-64 archive listed in SHA256SUMS of $tag"
    fetch_asset "$tag" "$dir" "$asset"
    tar_check "$dir/$asset"
    members=$(tar -tzf "$dir/$asset")
    member=$(grep -E '^(\./)?([^/]+/)?heartwood$' <<<"$members" | head -n 1 || true)
    [ -n "$member" ] || die "$asset has no heartwood binary"
    ex=$(mktemp -d "$dir/.extract.XXXXXX"); chmod 700 "$ex"; TMP_DIRS+=("$ex")
    tar -xzf "$dir/$asset" --no-same-owner -C "$ex" "$member"
    [ -f "$ex/$member" ] || die "extracting heartwood from $asset failed"
    chmod 755 "$ex/$member"
    verbose=$("$ex/$member" version --verbose 2>/dev/null) || die "the heartwood in $asset does not run here"
    grep -qx 'features: none' <<<"$verbose" \
        || die "the heartwood in $asset does not report 'features: none': not a release build for this network"
    ok "binary $(head -n 1 <<<"$verbose"), features: none"
    NEW_BIN=$ex/$member
}

install_binary_from() { # install_binary_from PATH
    mkdir -p "$BIN_DIR"
    install -m 755 "$1" "$HW.new"
    mv -f "$HW.new" "$HW"
    ok "installed $HW ($("$HW" version))"
}

# ---------------------------------------------------------------- config ---

publish_config() {
    if [ -f "$CONF_DIR/app.json" ]; then
        ok "configuration exists in $CONF_DIR (kept)"
    else
        "$HW" config publish --network "$NET" | sed 's/^/    /'
    fi
    chmod 700 "$CONF_ROOT" "$CONF_DIR"
    [ -f "$CONF_DIR/app.json" ] || die "config publish did not write $CONF_DIR/app.json"
    local f
    for f in app.json config.json .env; do
        if [ -f "$CONF_DIR/$f" ]; then lock_file "$CONF_DIR/$f"; fi
    done
}

install_join_bundle() {
    local dir crypto ex f files
    crypto=$CONF_DIR/crypto
    fetch_sums "$JOIN_TAG"; dir=$REL_DIR
    fetch_asset "$JOIN_TAG" "$dir" join-bundle.tar.gz
    tar_check "$dir/join-bundle.tar.gz"
    files=$(tar -tzf "$dir/join-bundle.tar.gz" | sed 's|^\./||' | grep -v -e '^$' -e '/$' || true)
    [ -n "$files" ] || die "join-bundle.tar.gz is empty"
    while IFS= read -r f; do
        [[ $f =~ ^[A-Za-z0-9._-]+\.json$ ]] || die "join-bundle.tar.gz has an unexpected entry '$f': refusing"
    done <<<"$files"
    ex=$(mktemp -d "$dir/.extract.XXXXXX"); chmod 700 "$ex"; TMP_DIRS+=("$ex")
    tar -xzf "$dir/join-bundle.tar.gz" --no-same-owner -C "$ex"
    [ -f "$ex/genesisBlock.json" ] || die "join bundle has no genesisBlock.json"
    [ -f "$ex/exceptions.json" ] || die "join bundle has no exceptions.json"
    [ "$(jq -c . "$ex/exceptions.json")" = '{}' ] || die "exceptions.json in the join bundle is not {}"
    mkdir -p "$crypto"; chmod 700 "$crypto"
    while IFS= read -r f; do
        if [ -f "$crypto/$f" ] && ! cmp -s "$ex/$f" "$crypto/$f"; then
            die "$crypto/$f differs from the verified join bundle. If you meant to replace it, move it away first."
        fi
        install -m 600 "$ex/$f" "$crypto/$f"
    done <<<"$files"
    ok "join bundle in $crypto: $(tr '\n' ' ' <<<"$files")"
}

write_peers() {
    local p=$CONF_DIR/peers.json n
    if [ -f "$p" ]; then
        n=$(jq '.list | length' "$p" 2>/dev/null || echo 0)
        if [ "$n" -gt 0 ]; then ok "peers.json has $n seed(s) (kept)"; lock_file "$p"; return; fi
    fi
    jq . <<<"$SEEDS_JSON" > "$p.tmp"
    chmod 600 "$p.tmp"; mv -f "$p.tmp" "$p"
    ok "peers.json: $(jq '.list | length' "$p") seeds"
}

# edit_json FILE JQ-ARGS...: rewrite FILE through jq, keeping a backup.
edit_json() {
    local f=$1 tmp; shift
    [ -f "$f" ] || die "$f is missing"
    cp -p "$f" "$f.bak-$(date -u +%Y%m%dT%H%M%SZ)"
    tmp=$(mktemp "$f.XXXXXX")
    jq "$@" "$f" > "$tmp" || { rm -f -- "${tmp:?}"; die "could not edit $f"; }
    chmod 600 "$tmp"
    mv -f "$tmp" "$f"
}

# --------------------------------------------------------------- keys ------

make_node_key() {
    ensure_pass "$NODE_PASS" node
    if [ -e "$CONF_DIR/node.key" ]; then
        ok "node.key exists (kept: a new key means a new node id)"
    else
        ( cd "$CONF_DIR" && "$HW" key new node.key --passphrase-file "$NODE_PASS" )
    fi
    lock_file "$CONF_DIR/node.key"
    if [ -f "$CONF_DIR/node-key.json" ] && [ "$(jq -r '.keystore // empty' "$CONF_DIR/node-key.json")" = node.key ]; then
        ok "node-key.json names node.key"
    else
        "$HW" config node-key --network "$NET" --keystore node.key | sed 's/^/    /'
    fi
    lock_file "$CONF_DIR/node-key.json"
}

node_id() {
    local id
    [ -f "$CONF_DIR/node-key.json" ] || die "no node key on this host (relay not installed here?)"
    [ -f "$NODE_PASS" ] || die "node passphrase file $NODE_PASS is missing"
    id=$("$HW" config node-key --network "$NET" --show-node-id --passphrase-file "$NODE_PASS" | tail -n 1 | tr -d '[:space:]')
    valid_node_id "$id" || die "could not read the node id"
    printf '%s' "$id"
}

# ------------------------------------------------------------- services ----

unit_exists() { [ -f "$UNIT_DIR/$(unit_name "$1")" ]; }
unit_active() { systemctl --user is-active --quiet "$(unit_name "$1")" 2>/dev/null; }

# install_unit ROLE PASSFILE: heartwood service install + --passphrase-file.
install_unit() {
    local role=$1 pass=$2 u f
    u=$(unit_name "$role"); f=$UNIT_DIR/$u
    plain_path "$pass" || die "passphrase path $pass must be a plain absolute path"
    if [ ! -f "$f" ]; then
        "$HW" service install --role "$role" --network "$NET" | sed 's/^/    /'
    fi
    [ -f "$f" ] || die "service install did not write $f"
    if ! grep -q '^ExecStart=.*--passphrase-file=' "$f"; then
        sed -i "s|^\(ExecStart=.* --network=$NET\)\$|\1 --passphrase-file=$pass|" "$f"
    fi
    grep -q "^ExecStart=.* --passphrase-file=$pass\$" "$f" \
        || die "could not add --passphrase-file to $f (ExecStart format changed?): check it by hand"
    if command -v systemd-analyze >/dev/null 2>&1; then
        systemd-analyze --user verify "$f" 2>&1 | sed 's/^/    systemd-analyze: /' || true
    fi
    systemctl --user daemon-reload
    ok "$u ready ($(grep '^ExecStart=' "$f" | sed 's/--passphrase-file=.*/--passphrase-file=<file>/'))"
}

ensure_linger() {
    if [ "$(loginctl show-user "$USER" -p Linger --value 2>/dev/null)" = yes ]; then
        ok "linger is on (services keep running after logout)"
    elif loginctl enable-linger "$USER" 2>/dev/null; then
        ok "enabled linger for $USER"
    else
        warn "could not enable linger; run: sudo loginctl enable-linger $USER"
    fi
}

# hw_role_online ROLE: the supervisor (not systemd) runs this role.
hw_role_online() {
    local out
    out=$("$HW" "$1" status --network "$NET" 2>/dev/null) || return 1
    grep -Eq '\b(online|launching)\b' <<<"$out" && ! grep -q 'online (systemd)' <<<"$out"
}

role_start() {
    local role=$1
    if unit_exists "$role"; then
        systemctl --user enable --now "$(unit_name "$role")"
        ok "started $(unit_name "$role")"
    else
        die "no systemd unit for the $role (install it first)"
    fi
}

role_stop() {
    local role=$1
    if unit_exists "$role" && unit_active "$role"; then
        systemctl --user stop "$(unit_name "$role")"
        ok "stopped $(unit_name "$role")"
    elif [ -x "$HW" ] && hw_role_online "$role"; then
        "$HW" "$role" stop --network "$NET"
        ok "stopped the supervised $role"
    fi
}

api_status() {
    curl -fsS --max-time 5 -X POST -H 'Content-Type: application/json' \
        -d "{\"network_identifier\": {\"blockchain\": \"iceroot\", \"network\": \"$NET\"}}" \
        "http://127.0.0.1:$API_PORT/api/network/status"
}

wait_api() { # wait_api SECONDS
    local i=0
    while ! api_status >/dev/null 2>&1; do
        i=$((i + 1))
        [ "$i" -lt "$1" ] || return 1
        sleep 1
    done
}

wait_synced() { # wait_synced SECONDS
    local i=0
    while [ "$(api_status 2>/dev/null | jq -r '.sync_status.synced // false')" != true ]; do
        i=$((i + 5))
        [ "$i" -lt "$1" ] || return 1
        sleep 5
    done
}

check_chain() {
    local s g c
    s=$(api_status) || { warn "node API on 127.0.0.1:$API_PORT does not answer"; return 1; }
    g=$(jq -r '.genesis_block_identifier.hash // empty' <<<"$s")
    c=$(jq -r '.metadata.chain_id // empty' <<<"$s")
    if [ "$g" != "$GENESIS" ]; then
        warn "genesis is '$g', expected $GENESIS: STOP and reinstall from a verified join bundle"
        return 1
    fi
    [ "$c" = "$CHAIN_ID" ] || { warn "chain id is '$c', expected $CHAIN_ID"; return 1; }
    ok "genesis ${GENESIS:0:12}… and chain id $CHAIN_ID match"
}

open_firewall() {
    if [ "${ROOT_CONTROL_FIREWALL:-${ICEROOT_FIREWALL:-}}" = skip ]; then
        info "firewall left alone (ROOT_CONTROL_FIREWALL=skip): allow TCP $P2P_PORT (P2P) yourself; keep $API_PORT closed"
        return
    fi
    if ! command -v ufw >/dev/null 2>&1; then
        info "ufw not found: open TCP $P2P_PORT (P2P) in your firewall; keep $API_PORT closed"
        return
    fi
    if confirm "    Allow $P2P_PORT/tcp (P2P) in ufw now (uses sudo)?"; then
        sudo ufw allow "$P2P_PORT/tcp" | sed 's/^/    ufw: /'
        local st; st=$(sudo ufw status || true)
        if grep -q '^Status: active' <<<"$st"; then
            ok "ufw is active"
        else
            warn "ufw is inactive: the rule is stored but not enforced. Enabling ufw is up to you (allow SSH first)."
        fi
    else
        info "skipped; later: sudo ufw allow $P2P_PORT/tcp  (never open $API_PORT)"
    fi
}

# ------------------------------------------------------------ forger ------

# record_state -> none | present | signed. The signing record is under
# <data>/forger/signing-record-by-validator (slot-based chains) or
# signing-record-by-key. "signed" = a by-validator record with a height.
record_state() {
    local d=$DATA_DIR/forger f h state=none
    for f in "$d"/signing-record-by-validator/*.json "$d"/signing-record-by-key/*.json; do
        [ -f "$f" ] || continue
        state=present
        h=$(jq -r '[.height, .maxHeightPreviouslyForged, .maxHeightPrevoted] | map(numbers) | max // 0' "$f" 2>/dev/null || echo 0)
        if [ "${h:-0}" != 0 ] && [ "${h:-0}" != null ]; then state=signed; break; fi
    done
    printf '%s' "$state"
}

forger_relays_json() {
    jq -c '[.forger.plugins[]? | select(.package == "heartwood-forger") | .options.relays // []][0] // []' "$CONF_DIR/app.json"
}

# ------------------------------------------------------------ shell alias -

# Like core-control's ccontrol: on a run from a terminal, ~/.bashrc gets an
# `rcontrol` alias for this script and a source line for tab completion of
# every command and option. Runs without a terminal (Server Manager jobs,
# cron, pipes) and copies outside $HOME never touch ~/.bashrc.
ALIAS_NAME=rcontrol
BASHRC_BEGIN='# >>> root-control >>>'
BASHRC_END='# <<< root-control <<<'

completion_file() { printf '%s' "$HOME/.config/root-control/completion.bash"; }

completion_script() {
    cat <<'EOF'
# Tab completion for root-control / rcontrol. Written by root-control; it is
# rewritten when the tool's options change.
_root_control() {
    local cur=${COMP_WORDS[COMP_CWORD]} prev=${COMP_WORDS[COMP_CWORD-1]}
    local i=1 cmd='' cmd_i=0
    while [ "$i" -lt "$COMP_CWORD" ]; do
        case "${COMP_WORDS[i]}" in
            --network) i=$((i + 2)); continue ;;
            -y|--yes|--network=*) i=$((i + 1)); continue ;;
            *) cmd=${COMP_WORDS[i]}; cmd_i=$i; break ;;
        esac
    done
    COMPREPLY=()
    if [ "$prev" = --network ]; then
        COMPREPLY=($(compgen -W "testnet mainnet" -- "$cur")); return 0
    fi
    if [ -z "$cmd" ]; then
        COMPREPLY=($(compgen -W "check install-relay install-forger-host node-id allow-forger consensus-key keys configure-forger forger-first-start forger-enable status logs log-level start stop restart upgrade backup fix-perms doctor doctor-ignore alias help version --network --yes --help --version" -- "$cur"))
        return 0
    fi
    local n=$((COMP_CWORD - cmd_i)) words=''
    case "$cmd" in
        install-relay|install|install-forger-host)
            [ "$prev" = --tag ] || words="--tag" ;;
        upgrade)
            case "$prev" in --tag|--sync-wait) ;; *) words="--tag --backup-db --sync-wait" ;; esac ;;
        status) words="--doctor" ;;
        logs) words="relay forger first" ;;
        start|stop|restart) [ "$n" -eq 1 ] && words="relay forger all" ;;
        log-level) words="debug info notice warning error critical alert emergency --file --all --no-restart" ;;
        doctor-ignore)
            words="--remove $("$HOME/.local/bin/heartwood" doctor checks 2>/dev/null | awk '{print $1}')" ;;
        configure-forger)
            case "$prev" in --address|--relay) ;; *) words="--address --relay --force" ;; esac ;;
        forger-enable) words="--force" ;;
        allow-forger) [ "$n" -eq 2 ] && words="remove" ;;
        alias) [ "$n" -eq 1 ] && words="remove" ;;
        doctor)
            case "$prev" in
                --role) words="relay forger all" ;;
                --profile) words="default onboarding" ;;
                --fail-on) words="warn fail" ;;
                --check) words="$("$HOME/.local/bin/heartwood" doctor checks 2>/dev/null | awk '{print $1}')" ;;
                --window|--validator|--token) ;;
                *) words="checks explain --role --check --profile --window --validator --json --show-addresses --hide-identity --fail-on" ;;
            esac ;;
    esac
    [ -n "$words" ] && COMPREPLY=($(compgen -W "$words" -- "$cur"))
    return 0
}
complete -F _root_control root-control rcontrol
EOF
}

# shell_setup [quiet]: add the alias block and refresh the completion file.
shell_setup() {
    local quiet=${1:-} self rc=$HOME/.bashrc cf tmp
    self=$(readlink -f -- "${BASH_SOURCE[0]}" 2>/dev/null) || return 0
    case "$self" in "$HOME"/*) ;; *) return 0 ;; esac
    plain_path "$self" || return 0
    cf=$(completion_file)
    mkdir -p "$(dirname "$cf")"; chmod 700 "$(dirname "$cf")"
    tmp=$(mktemp "$cf.XXXXXX")
    completion_script > "$tmp"
    if cmp -s "$tmp" "$cf"; then rm -f -- "${tmp:?}"; else chmod 600 "$tmp"; mv -f "$tmp" "$cf"; fi
    [ -f "$rc" ] || touch "$rc"
    if grep -qxF "$BASHRC_BEGIN" "$rc" && grep -qxF "alias $ALIAS_NAME=$self" "$rc"; then
        [ -n "$quiet" ] || ok "the $ALIAS_NAME alias and tab completion are set up in $rc"
        return 0
    fi
    shell_unsetup quiet
    {
        printf '%s\n' "$BASHRC_BEGIN"
        printf 'alias %s=%s\n' "$ALIAS_NAME" "$self"
        printf '[ -f %s ] && . %s\n' "$cf" "$cf"
        printf '%s\n' "$BASHRC_END"
    } >> "$rc"
    ok "added the $ALIAS_NAME alias and tab completion to $rc (new shells; now: source ~/.bashrc)"
}

# shell_unsetup [quiet]: remove the alias block and the completion file.
shell_unsetup() {
    local rc=$HOME/.bashrc tmp
    if [ -f "$rc" ] && grep -qxF "$BASHRC_BEGIN" "$rc"; then
        tmp=$(mktemp "$rc.XXXXXX")
        awk -v b="$BASHRC_BEGIN" -v e="$BASHRC_END" '$0 == b {skip = 1; next} $0 == e {skip = 0; next} !skip' "$rc" > "$tmp"
        chmod --reference="$rc" "$tmp" 2>/dev/null || chmod 644 "$tmp"
        mv -f "$tmp" "$rc"
    fi
    [ -n "${1:-}" ] && return 0
    rm -f -- "$(completion_file)"
    ok "removed the $ALIAS_NAME alias and tab completion (open a new shell, or: unalias $ALIAS_NAME)"
}

cmd_alias() {
    case "${1:-}" in
        '') shell_setup ;;
        remove) shell_unsetup ;;
        *) die "usage: root-control alias [remove]" ;;
    esac
}

# ----------------------------------------------------------------- commands -

cmd_check() {
    need_linux
    step "Host checks"
    ok "$(uname -sm), user $USER (not root)"
    local ntp mem cpus free
    ntp=$(timedatectl show -p NTPSynchronized --value 2>/dev/null || echo unknown)
    if [ "$ntp" = yes ]; then ok "clock is NTP-synchronised"; else warn "clock NTP sync: $ntp (install/enable chrony or systemd-timesyncd)"; fi
    cpus=$(nproc)
    mem=$(awk '/^MemTotal:/ {printf "%d", $2/1024/1024}' /proc/meminfo)
    free=$(df -Pk "$HOME" | awk 'NR==2 {printf "%d", $4/1024/1024}')
    if [ "$cpus" -ge 4 ]; then ok "$cpus vCPU"; else warn "$cpus vCPU (testnet relay plan: 4)"; fi
    if [ "$mem" -ge 7 ]; then ok "${mem} GiB RAM"; else warn "${mem} GiB RAM (testnet relay plan: 8 GB)"; fi
    if [ "$free" -ge 200 ]; then ok "${free} GiB free in $HOME"; else warn "${free} GiB free in $HOME (testnet relay plan: 250 GB, NVMe)"; fi
    local missing=() c
    for c in curl tar sha256sum jq gpg systemctl loginctl; do command -v "$c" >/dev/null 2>&1 || missing+=("$c"); done
    if [ ${#missing[@]} -eq 0 ]; then ok "tools present"; else warn "missing: ${missing[*]}"; fi
}

cmd_install_relay() {
    local tag=latest
    while [ $# -gt 0 ]; do
        case "$1" in
            --tag) tag=${2:?--tag needs a value}; shift 2 ;;
            *) die "install-relay: unknown option $1" ;;
        esac
    done
    need_linux
    need_cmds curl tar sha256sum jq gpg systemctl loginctl install
    cmd_check
    tag=$(resolve_tag "$tag")

    step "Heartwood $tag: download and verify"
    get_binary "$tag"
    if [ -x "$HW" ] && cmp -s "$NEW_BIN" "$HW"; then ok "$HW is already this release"; else install_binary_from "$NEW_BIN"; fi

    step "Configuration ($NET)"
    publish_config
    install_join_bundle
    write_peers

    step "Node key"
    make_node_key

    step "Relay service"
    if hw_role_online relay; then
        info "a relay started with 'heartwood relay start' runs: stopping it so systemd takes over"
        "$HW" relay stop --network "$NET"
    fi
    install_unit relay "$NODE_PASS"
    systemctl --user enable --now "$(unit_name relay)"
    ensure_linger

    step "Firewall"
    open_firewall

    step "Waiting for the node API"
    if wait_api 120; then
        check_chain || true
    else
        warn "no API answer after 2 minutes: root-control logs relay"
    fi
    state_set ROLE relay
    step "Relay installed"
    info "node id:   root-control node-id"
    info "health:    root-control status"
    info "validator: root-control consensus-key, then register in the Root Wallet"
}

cmd_install_forger_host() {
    local tag=latest
    while [ $# -gt 0 ]; do
        case "$1" in
            --tag) tag=${2:?--tag needs a value}; shift 2 ;;
            *) die "install-forger-host: unknown option $1" ;;
        esac
    done
    need_linux
    need_cmds curl tar sha256sum jq gpg systemctl loginctl install
    cmd_check
    if [ -f "$CONF_DIR/node-key.json" ]; then
        info "this host already has a relay: for one box you do not need install-forger-host"
    fi
    tag=$(resolve_tag "$tag")
    step "Heartwood $tag: download and verify"
    get_binary "$tag"
    if [ -x "$HW" ] && cmp -s "$NEW_BIN" "$HW"; then ok "$HW is already this release"; else install_binary_from "$NEW_BIN"; fi
    step "Configuration ($NET)"
    publish_config
    install_join_bundle
    ensure_linger
    [ -n "$(state_get ROLE)" ] || state_set ROLE forger
    step "Forger host ready"
    info "next: root-control consensus-key"
    info "      then (after registering) root-control configure-forger --address ${ADDR_HRP}1… --relay IP,$P2P_PORT,NODE_ID"
    info "      and on the relay host: root-control allow-forger <this host's IP>"
}

cmd_consensus_key() {
    need_hw
    [ -d "$CONF_DIR" ] || die "no configuration in $CONF_DIR (install-relay or install-forger-host first)"
    step "Consensus key"
    ensure_pass "$CONS_PASS" consensus
    if [ -e "$CONF_DIR/consensus-1.key" ]; then
        ok "consensus-1.key exists (kept)"
    else
        ( cd "$CONF_DIR" && "$HW" key new consensus-1.key --passphrase-file "$CONS_PASS" )
    fi
    lock_file "$CONF_DIR/consensus-1.key"
    info "keep consensus keys off relay-only machines; run each consensus key on exactly one forger"
    cmd_keys
}

cmd_keys() {
    need_hw
    step "Key files ($NET)"
    local f any=0
    for f in "$CONF_DIR"/*.key "$CONF_DIR/node-key.json" "$CONF_DIR/validators.json" "$NODE_PASS" "$CONS_PASS"; do
        [ -e "$f" ] || continue
        any=1
        local m; m=$(file_mode "$f")
        if [ "$m" = 600 ] && [ ! -L "$f" ]; then ok "$m $f"; else warn "$m $f (must be 0600, not a link: root-control fix-perms)"; fi
    done
    [ "$any" = 1 ] || info "no key files yet"
    if [ -f "$CONF_DIR/node-key.json" ] && [ -f "$NODE_PASS" ]; then
        info "relay node id: $(node_id)"
    fi
    if [ -f "$CONF_DIR/consensus-1.key" ] || [ -f "$CONF_DIR/node.key" ]; then
        step "Copy to the Mac for the wallet's Validator tab"
        info "run on the Mac (replace SERVER), then: chmod 600 the copies; delete them after registering"
        [ -f "$CONF_DIR/consensus-1.key" ] && info "  scp SERVER:${CONF_DIR/#$HOME/\~}/consensus-1.key ."
        [ -f "$CONF_DIR/node.key" ] && info "  scp SERVER:${CONF_DIR/#$HOME/\~}/node.key ."
        info "the wallet asks for each key's passphrase (files listed above; this tool never prints them)"
    fi
}

cmd_node_id() { need_hw; node_id; printf '\n'; }

cmd_fix_perms() {
    need_hw
    step "Permissions"
    lock_dir "$CONF_ROOT"; lock_dir "$CONF_DIR"; lock_dir "$CONF_DIR/crypto"
    local f
    for f in "$CONF_DIR"/*.key "$CONF_DIR"/*.json "$CONF_DIR"/crypto/*.json "$CONF_DIR/.env" "$NODE_PASS" "$CONS_PASS"; do
        [ -e "$f" ] && lock_file "$f"
    done
    chmod go-w "$CONF_ROOT"
    ok "config dirs 0700, key/config files 0600"
}

cmd_configure_forger() {
    local addr='' force=0 relays=() r
    while [ $# -gt 0 ]; do
        case "$1" in
            --address) addr=${2:?--address needs a value}; shift 2 ;;
            --relay) relays+=("${2:?--relay needs IP,PORT,NODE_ID}"); shift 2 ;;
            --force) force=1; shift ;;
            *) die "configure-forger: unknown option $1" ;;
        esac
    done
    need_hw
    need_cmds jq
    [ -n "$addr" ] || addr=$(state_get VALIDATOR_ADDRESS)
    [ -n "$addr" ] || die "configure-forger needs --address ${ADDR_HRP}1… (the registered validator account)"
    valid_address "$addr" || die "'$addr' is not a $NET address (${ADDR_HRP}1…)"
    [ -f "$CONF_DIR/consensus-1.key" ] || die "no consensus-1.key here (root-control consensus-key)"
    [ "${#relays[@]}" -le 3 ] || die "a forger takes one to three relays"

    step "validators.json"
    local old
    old=$(state_get VALIDATOR_ADDRESS)
    if [ -f "$CONF_DIR/validators.json" ] && [ "$force" != 1 ] && [ "$old" = "$addr" ]; then
        ok "validators.json exists for $addr (kept; --force rewrites it)"
    else
        local extra=()
        [ -f "$CONF_DIR/validators.json" ] && extra=(--force)
        if [ "${#extra[@]}" -gt 0 ] && [ "$force" != 1 ]; then
            die "validators.json exists for another address; pass --force to replace it"
        fi
        ( cd "$CONF_DIR" && "$HW" config forger --address "$addr" --consensus-keystore consensus-1.key "${extra[@]}" )
        info "the key id above must equal the consensus key registered for $addr"
    fi
    lock_file "$CONF_DIR/validators.json"
    state_set VALIDATOR_ADDRESS "$addr"

    step "Forger relays (app.json)"
    local json='[]' ip port nid
    if [ "${#relays[@]}" -eq 0 ]; then
        [ -f "$CONF_DIR/node-key.json" ] || die "no relay on this host: pass --relay IP,PORT,NODE_ID (one to three)"
        relays=("127.0.0.1,$P2P_PORT,$(node_id)")
        info "one box: the forger uses the local relay"
    fi
    for r in "${relays[@]}"; do
        IFS=, read -r ip port nid <<<"$r"
        valid_ip "$ip" || die "relay '$r': '$ip' is not a plain IP address (host names are refused)"
        [[ $port =~ ^[0-9]+$ ]] && [ "$port" -ge 1 ] && [ "$port" -le 65535 ] || die "relay '$r': bad port"
        valid_node_id "$nid" || die "relay '$r': node id must be 64 lowercase hex (root-control node-id on the relay)"
        json=$(jq -c --arg a "$ip" --argjson p "$port" --arg n "$nid" '. + [{address: $a, port: $p, nodeId: $n}]' <<<"$json")
    done
    jq -e '.forger.plugins[]? | select(.package == "heartwood-forger")' "$CONF_DIR/app.json" >/dev/null \
        || die "app.json has no heartwood-forger entry in the forger profile"
    edit_json "$CONF_DIR/app.json" --argjson r "$json" \
        '.forger.plugins |= map(if .package == "heartwood-forger" then .options = ((.options // {}) + {relays: $r}) else . end)'
    ok "relays: $(jq -r 'map("\(.address):\(.port)") | join(", ")' <<<"$json")"

    step "Next"
    if [ "$(record_state)" = none ]; then
        info "first start (validator never signed on $NET): root-control forger-first-start"
    else
        info "a signing record exists: root-control forger-enable"
    fi
}

cmd_allow_forger() {
    local ip=${1:-} remove=${2:-}
    need_hw
    valid_ip "$ip" || die "usage: root-control allow-forger IP  (plain IP, no host names or CIDR)"
    [ -f "$CONF_DIR/node-key.json" ] || die "no relay on this host"
    jq -e '.relay.plugins[]? | select(.package == "heartwood-p2p")' "$CONF_DIR/app.json" >/dev/null \
        || die "app.json has no heartwood-p2p entry in the relay profile"
    if [ "$remove" = remove ]; then
        edit_json "$CONF_DIR/app.json" --arg ip "$ip" \
            '.relay.plugins |= map(if .package == "heartwood-p2p" then .options.remoteAccess = ((.options.remoteAccess // []) - [$ip]) else . end)'
        ok "removed $ip from remoteAccess"
    else
        edit_json "$CONF_DIR/app.json" --arg ip "$ip" \
            '.relay.plugins |= map(if .package == "heartwood-p2p" then .options = ((.options // {}) + {remoteAccess: (((.options.remoteAccess // ["127.0.0.1", "::ffff:127.0.0.1", "::1"]) + [$ip]) | unique)}) else . end)'
        ok "remoteAccess now: $(jq -r '[.relay.plugins[] | select(.package == "heartwood-p2p") | .options.remoteAccess[]] | join(", ")' "$CONF_DIR/app.json")"
        info "connect forger and relay over a private link (e.g. WireGuard) where you can"
    fi
    if unit_active relay && confirm "    Restart the relay now to apply it?"; then
        systemctl --user restart "$(unit_name relay)"; ok "relay restarted"
    fi
}

cmd_forger_first_start() {
    need_hw
    need_cmds systemd-run jq
    local addr first
    addr=$(state_get VALIDATOR_ADDRESS)
    [ -n "$addr" ] || die "run configure-forger first"
    [ -f "$CONF_DIR/validators.json" ] || die "no validators.json (configure-forger)"
    [ "$(forger_relays_json)" != '[]' ] || die "no relays in app.json (configure-forger)"
    first=$(unit_name "$FIRST_UNIT_ROLE")
    unit_active forger && die "the forger service runs: a first start is only for a validator that never signed"
    systemctl --user is-active --quiet "$first" 2>/dev/null && die "$first already runs (root-control status)"
    hw_role_online forger && die "a forger already runs under the heartwood supervisor: stop it first"
    [ "$(record_state)" = none ] || die "a signing record exists: never use --never-signed again; use forger-enable"

    step "First start of $addr with --never-signed"
    info "you assert that $addr has never signed a block on $NET, including blocks that never"
    info "reached the chain. Run each consensus key on exactly one forger."
    confirm "    Is that true and is no other forger using this consensus key?" || die "stopped"
    ensure_linger
    systemctl --user reset-failed "$first" 2>/dev/null || true
    systemd-run --user --unit="${first%.service}" --description="Heartwood $NET forger first start (--never-signed)" \
        --property=Type=exec --property=KillSignal=SIGINT --property=TimeoutStopSec=30 \
        --property=UMask=0077 --property=Restart=no \
        "$HW" forger run --network="$NET" --passphrase-file="$CONS_PASS" --never-signed "$addr" >/dev/null
    sleep 3
    if systemctl --user is-active --quiet "$first"; then
        ok "$first runs"
    else
        journalctl --user -u "$first" -n 30 --no-pager | sed 's/^/    /' || true
        die "the first-start forger stopped; see the log above"
    fi
    info "it signs once the validator holds a seat and its slot comes (production starts"
    info "2026-12-11 18:00 UTC on testnet). Watch: root-control status / root-control logs"
    info "when status shows the signing record, switch to the service: root-control forger-enable"
}

cmd_forger_enable() {
    local force=0
    [ "${1:-}" = --force ] && force=1
    need_hw
    [ -f "$CONF_DIR/validators.json" ] || die "no validators.json (configure-forger)"
    [ -f "$CONS_PASS" ] || die "consensus passphrase file $CONS_PASS is missing"
    local rs first
    rs=$(record_state)
    first=$(unit_name "$FIRST_UNIT_ROLE")
    case "$rs" in
        signed) ok "signing record has a height" ;;
        present)
            [ "$force" = 1 ] || die "a signing record exists but shows no signature yet; wait, or pass --force if you know it is right" ;;
        none) die "no signing record: use forger-first-start for a validator that never signed" ;;
    esac
    step "Forger service"
    if systemctl --user is-active --quiet "$first" 2>/dev/null; then
        systemctl --user stop "$first"; ok "stopped $first"
    fi
    if hw_role_online forger; then "$HW" forger stop --network "$NET"; fi
    install_unit forger "$CONS_PASS"
    systemctl --user enable --now "$(unit_name forger)"
    ensure_linger
    sleep 3
    "$HW" forger status --network "$NET" | sed 's/^/    /' || true
}

cmd_status() {
    local full=0
    [ "${1:-}" = --doctor ] && full=1
    need_hw
    step "Heartwood ($NET)"
    info "binary   $("$HW" version 2>/dev/null || echo '?')"
    local r
    for r in relay forger "$FIRST_UNIT_ROLE"; do
        local u; u=$(unit_name "$r")
        if systemctl --user cat "$u" >/dev/null 2>&1; then
            info "$(printf '%-36s %s' "$u" "$(systemctl --user is-active "$u" 2>/dev/null || true)")"
        fi
    done

    if [ -f "$CONF_DIR/node-key.json" ]; then
        step "Relay"
        local s
        if s=$(api_status 2>/dev/null); then
            jq -r '"    height   \(.current_block_identifier.index // .sync_status.current_index // "?")  target \(.sync_status.target_index // "-")  stage \(.sync_status.stage // "?")  synced \(.sync_status.synced // "?")",
                   "    final    \(.metadata.finalized_height // "-")   version \(.metadata.software_version // "?")"' <<<"$s"
            check_chain || true
        else
            warn "node API 127.0.0.1:$API_PORT does not answer"
        fi
        "$HW" relay status --network "$NET" 2>/dev/null | sed 's/^/    /' || true
    fi

    if [ -f "$CONF_DIR/validators.json" ]; then
        step "Forger"
        info "address  $(state_get VALIDATOR_ADDRESS)"
        info "relays   $(forger_relays_json | jq -r 'map("\(.address):\(.port)") | join(", ")')"
        info "signing record: $(record_state)"
        "$HW" forger status --network "$NET" 2>/dev/null | sed 's/^/    /' || true
    fi

    step "Doctor"
    if [ "$full" = 1 ]; then
        "$HW" doctor --network "$NET" || true
    else
        doctor_brief
    fi
}

# The doctor in brief, from its JSON report:
#   - failures: always shown;
#   - warnings: shown unless their check is in this host's hide list
#     (root-control doctor-ignore);
#   - unknowns: left out. Most are checks the doctor cannot run as the node's
#     user (the relay is non-dumpable, so its sockets are unreadable) or that
#     need blocks or an outside view. `status --doctor` shows everything.
doctor_brief() {
    local json ign line counts nfail nwarn npass hidden
    json=$("$HW" doctor --network "$NET" --json 2>/dev/null) || true
    if ! jq -e '.findings | type == "array"' >/dev/null 2>&1 <<<"$json"; then
        warn "could not read the doctor's report: root-control status --doctor"
        return 0
    fi
    ign=$(state_get DOCTOR_IGNORE)
    local filter='($ign | split(",") | map(select(length > 0))) as $i
        | [.findings[] | . as $f | .hidden = any($i[]; . == $f.id)]'
    while IFS=$'\t' read -r line; do
        printf '    %s\n' "$line"
    done < <(jq -r --arg ign "$ign" "$filter"' | .[]
        | select(.status == "fail" or (.status == "warn" and (.hidden | not)))
        | "\(.status | ascii_upcase)  \(.id)  \(.advice // "")"' <<<"$json")
    counts=$(jq -r --arg ign "$ign" "$filter"' | [
        ([.[] | select(.status == "fail")] | length),
        ([.[] | select(.status == "warn" and (.hidden | not))] | length),
        ([.[] | select(.status == "pass")] | length),
        ([.[] | select(.hidden and .status != "pass" and .status != "skipped") | .id] | unique | join(", "))
      ] | @tsv' <<<"$json")
    IFS=$'\t' read -r nfail nwarn npass hidden <<<"$counts"
    local tail="$npass pass"
    [ -z "$hidden" ] || tail="$tail; hidden: $hidden"
    if [ "$nfail" -gt 0 ]; then
        warn "doctor: $nfail fail, $nwarn warn ($tail): heartwood doctor explain <check>"
    elif [ "$nwarn" -gt 0 ]; then
        warn "doctor: $nwarn warn ($tail): heartwood doctor explain <check>, or hide it: root-control doctor-ignore <check>"
    else
        ok "doctor: no failures or warnings ($tail)"
    fi
}

# doctor-ignore [CHECK...] [--remove]: this host's list of doctor checks whose
# warnings `status` leaves out. Failures are never hidden.
cmd_doctor_ignore() {
    local remove=0 ids=() a list id known
    for a in "$@"; do
        case "$a" in
            --remove) remove=1 ;;
            -*) die "usage: root-control doctor-ignore [CHECK...] [--remove]" ;;
            *)
                [[ $a =~ ^[a-z]+(\.[a-z0-9-]+)+$ ]] || die "'$a' is not a check id (heartwood doctor checks)"
                ids+=("$a") ;;
        esac
    done
    list=$(state_get DOCTOR_IGNORE)
    if [ "${#ids[@]}" -eq 0 ]; then
        step "Doctor checks hidden from status ($NET)"
        if [ -n "$list" ]; then info "${list//,/, }"; else info "none"; fi
        info "failures are always shown; root-control status --doctor shows everything"
        return
    fi
    need_hw
    known=$("$HW" doctor checks 2>/dev/null | awk '{print $1}')
    for id in "${ids[@]}"; do
        if [ "$remove" = 1 ]; then
            list=$(tr ',' '\n' <<<"$list" | grep -vx -- "$id" | paste -sd, - || true)
            ok "showing $id again"
        else
            grep -qx -- "$id" <<<"$known" || die "no doctor check '$id' (heartwood doctor checks)"
            list=$( { tr ',' '\n' <<<"$list"; printf '%s\n' "$id"; } | grep -v '^$' | sort -u | paste -sd, -)
            ok "hiding $id warnings in status"
        fi
    done
    state_set DOCTOR_IGNORE "$list"
}

# logs [relay|forger|first]... [LINES]
#   no number: follow (last 20 lines, then live), like tail -f
#   a number:  print the last LINES lines and exit
#   no role:   every role on this host (relay, forger, first-start) in one stream
unit_known() { systemctl --user cat "$(unit_name "$1")" >/dev/null 2>&1; }

# journal -u UNIT... [journalctl args]: journal lines with a short role
# label instead of the journal's date, host and unit prefix. Heartwood lines
# carry their own timestamp; systemd's own lines keep the journal time.
#   [relay] [2026-12-08 16:10:45.945] INFO: ...
#   [systemd] [2026-12-08 16:10:25] Started heartwood-testnet-forger-first.service ...
# Labels are coloured on a terminal: relay blue, forger green, first-start
# yellow, systemd dim.
journal() {
    local c_relay='' c_forger='' c_first='' c_sys='' c_end=''
    if [ -t 1 ] && [ -n "$C_0" ]; then
        c_relay=$C_ACC; c_forger=$C_OK; c_first=$C_WARN; c_sys=$'\e[2m'; c_end=$C_0
    fi
    journalctl --user -o with-unit "$@" | sed -u -E \
        -e 's#^[^ ]+ ([0-9-]+) ([0-9:]+) [^ ]+ [^ ]+ user@[0-9]+\.service/init\.scope\[[0-9]+\]: #[systemd] [\1 \2] #' \
        -e "s#^([^ ]+ ){5}user@[0-9]+\\.service/${TOKEN}-${NET}-([a-z-]+)\\.service\\[[0-9]+\\]: #[\\2] #" \
        -e 's#^([^ ]+ ){5}user@[0-9]+\.service/##' \
        -e "s#^\\[relay\\]#${c_relay}[relay]${c_end}#" \
        -e "s#^\\[forger\\]#${c_forger}[forger]${c_end}#" \
        -e "s#^\\[forger-first\\]#${c_first}[forger-first]${c_end}#" \
        -e "s#^\\[systemd\\]#${c_sys}[systemd]${c_end}#"
}

cmd_logs() {
    local roles=() lines='' a r
    for a in "$@"; do
        case "$a" in
            relay|forger) roles+=("$a") ;;
            first) roles+=("$FIRST_UNIT_ROLE") ;;
            *)
                [[ $a =~ ^[1-9][0-9]*$ ]] || die "usage: root-control logs [relay|forger|first] [LINES]"
                lines=$a ;;
        esac
    done
    local auto=0
    if [ "${#roles[@]}" -eq 0 ]; then
        auto=1
        roles=(relay forger "$FIRST_UNIT_ROLE")
    fi

    # Units go to journalctl; roles without a unit fall back to their log file.
    local units=() files=() f
    for r in "${roles[@]}"; do
        f=$LOG_DIR/$TOKEN-$NET-$r-current.log
        if unit_known "$r"; then
            units+=(-u "$(unit_name "$r")")
        elif [ -f "$f" ]; then
            files+=("$f")
        elif [ "$auto" = 0 ]; then
            die "no $r on this host: no $(unit_name "$r") and no $f"
        fi
    done
    [ "${#units[@]}" -gt 0 ] || [ "${#files[@]}" -gt 0 ] || die "no relay or forger logs on this host"

    local n=${lines:-20}

    if [ -n "$lines" ]; then
        if [ "${#units[@]}" -gt 0 ]; then journal "${units[@]}" -n "$n" --no-pager; fi
        if [ "${#files[@]}" -gt 0 ]; then tail -n "$n" -- "${files[@]}"; fi
        return
    fi

    # Follow until Ctrl+C, then land on a clean prompt with exit 0. On a
    # terminal, echoctl is switched off while following so ^C is not echoed
    # (log lines end with a newline, so the prompt starts on a fresh line);
    # the saved settings come back on every way out. Without that, the trap
    # ends the echoed ^C line instead.
    local tail_pid='' stty_saved='' nl='\n'
    if [ -t 0 ] && stty_saved=$(stty -g 2>/dev/null) && stty -echoctl 2>/dev/null; then
        nl=''
    else
        stty_saved=''
    fi
    _logs_done() {
        [ -z "$tail_pid" ] || kill "$tail_pid" 2>/dev/null
        [ -z "$stty_saved" ] || stty "$stty_saved" 2>/dev/null
        return 0
    }
    trap 'printf "$nl"; _logs_done; exit 0' INT
    trap '_logs_done; exit 0' TERM
    trap '_logs_done; cleanup' EXIT
    if [ "${#units[@]}" -gt 0 ] && [ "${#files[@]}" -gt 0 ]; then
        # With both kinds, the file tail runs alongside the journal.
        tail -n "$n" -F -- "${files[@]}" &
        tail_pid=$!
        journal "${units[@]}" -n "$n" -f || true
        kill "$tail_pid" 2>/dev/null || true
    elif [ "${#units[@]}" -gt 0 ]; then
        journal "${units[@]}" -n "$n" -f || true
    else
        tail -n "$n" -F -- "${files[@]}" || true
    fi
}

# log-level [LEVEL] [--file|--all] [--no-restart]
#   HEARTWOOD_LOG_LEVEL      console = journal = what `logs` shows
#   HEARTWOOD_LOG_LEVEL_FILE the -current.log file the doctor reads
LOG_LEVELS="emergency alert critical error warning notice info debug"

env_value() { # env_value KEY -> value from `heartwood env list`, or empty
    "$HW" env list --network "$NET" 2>/dev/null | awk -v k="$1" '$1 == k {print $2}'
}

cmd_log_level() {
    local level='' target=console restart=1 a
    for a in "$@"; do
        case "$a" in
            --file) target="file" ;;
            --all) target=all ;;
            --no-restart) restart=0 ;;
            -*) die "usage: root-control log-level [LEVEL] [--file|--all] [--no-restart]" ;;
            *)
                [ -z "$level" ] || die "one level only"
                grep -qw -- "$a" <<<"$LOG_LEVELS" || die "level must be one of: $LOG_LEVELS"
                level=$a ;;
        esac
    done
    need_hw
    [ -d "$CONF_DIR" ] || die "no configuration in $CONF_DIR"

    if [ -z "$level" ]; then
        step "Log levels ($NET)"
        info "console (journal, root-control logs): $(env_value HEARTWOOD_LOG_LEVEL || true)"
        info "file (-current.log, read by doctor):  $(env_value HEARTWOOD_LOG_LEVEL_FILE || true)"
        info "levels, most to least detail: debug info notice warning error critical alert emergency"
        return
    fi

    local keys=()
    case "$target" in
        console) keys=(HEARTWOOD_LOG_LEVEL) ;;
        file) keys=(HEARTWOOD_LOG_LEVEL_FILE) ;;
        all) keys=(HEARTWOOD_LOG_LEVEL HEARTWOOD_LOG_LEVEL_FILE) ;;
    esac
    if [ "$target" != console ] && [ "$level" != info ] && [ "$level" != debug ]; then
        warn "a file level of '$level' hides info lines: the doctor can no longer see slots, quorum or forks"
        confirm "    Set the file log level to $level anyway?" || die "stopped"
    fi

    step "Log level"
    local k old changed=0
    for k in "${keys[@]}"; do
        old=$(env_value "$k" || true)
        if [ "$old" = "$level" ]; then
            ok "$k is already $level"
        else
            "$HW" env set --network "$NET" --key "$k" --value "$level"
            ok "$k: ${old:-default} -> $level"
            changed=1
        fi
    done
    lock_file "$CONF_DIR/.env"
    [ "$changed" = 1 ] || return 0

    local running=() r
    for r in relay forger; do unit_active "$r" && running+=("$r"); done
    if systemctl --user is-active --quiet "$(unit_name "$FIRST_UNIT_ROLE")" 2>/dev/null; then
        info "the first-start forger keeps its old level until forger-enable (it is not restarted here)"
    fi
    if [ "${#running[@]}" -eq 0 ]; then
        info "takes effect at the next start"
    elif [ "$restart" = 0 ]; then
        info "takes effect at the next restart: root-control restart"
    elif confirm "    Restart ${running[*]} now so it takes effect?"; then
        cmd_restart all
    else
        info "takes effect at the next restart: root-control restart"
    fi
}

which_roles() { # which_roles [relay|forger|all] -> roles present here, in start order
    local want=${1:-all} r out=()
    for r in relay forger; do
        [ "$want" = all ] || [ "$want" = "$r" ] || continue
        unit_exists "$r" && out+=("$r")
    done
    [ "${#out[@]}" -gt 0 ] || die "no installed $want service on this host"
    printf '%s\n' "${out[@]}"
}

cmd_start() {
    local roles r
    roles=$(which_roles "${1:-all}")
    for r in $roles; do
        role_start "$r"
        if [ "$r" = relay ]; then wait_api 120 || warn "relay API not up yet"; fi
    done
}

cmd_stop() {
    local roles r
    roles=$(which_roles "${1:-all}")
    for r in forger relay; do
        grep -qx "$r" <<<"$roles" || continue
        role_stop "$r"
    done
}

cmd_restart() { cmd_stop "${1:-all}"; cmd_start "${1:-all}"; }

cmd_upgrade() {
    local tag=latest backup_db=0 sync_wait=900
    while [ $# -gt 0 ]; do
        case "$1" in
            --tag) tag=${2:?}; shift 2 ;;
            --backup-db) backup_db=1; shift ;;
            --sync-wait) sync_wait=${2:?}; shift 2 ;;
            *) die "upgrade: unknown option $1" ;;
        esac
    done
    [[ $sync_wait =~ ^[0-9]+$ ]] || die "--sync-wait needs seconds"
    need_linux
    need_hw
    need_cmds curl tar sha256sum jq gpg
    tag=$(resolve_tag "$tag")
    step "Upgrade to $tag"
    info "read the release announcement first (activation heights, store layout changes)"
    local bin first
    get_binary "$tag"; bin=$NEW_BIN
    if cmp -s "$bin" "$HW"; then ok "$HW is already $tag"; return; fi
    info "current $("$HW" version)  ->  new $("$bin" version)"
    confirm "    Stop the node(s), replace the binary and start again?" || die "stopped"

    first=$(unit_name "$FIRST_UNIT_ROLE")
    if systemctl --user is-active --quiet "$first" 2>/dev/null; then
        [ "$(record_state)" = none ] || die "the first-start forger has written a signing record: run forger-enable before upgrading"
        systemctl --user stop "$first"
        warn "stopped the first-start forger; run root-control forger-first-start again after the upgrade"
    fi
    role_stop forger
    role_stop relay
    if [ "$backup_db" = 1 ] && [ -d "$DATA_DIR/database" ]; then
        local b; b=$HOME/heartwood-database-backup-$NET-$(date -u +%Y%m%dT%H%M%SZ)
        info "copying the database to $b (can take a while)"
        cp -a "$DATA_DIR/database" "$b"
        ok "database copy in $b"
    fi
    install_binary_from "$bin"
    if unit_exists relay; then
        role_start relay
        wait_api 300 || warn "relay API did not come up: root-control logs relay"
        if wait_synced "$sync_wait"; then ok "relay synced"; else warn "relay not synced after ${sync_wait}s"; fi
        check_chain || true
    fi
    if unit_exists forger; then role_start forger; fi
    ok "upgrade done"
}

cmd_backup() {
    local dest=${1:-$BACKUP_DIR} name files=() f
    need_hw
    plain_path "$dest" || dest=$(cd "$dest" && pwd)
    mkdir -p "$dest"; chmod 700 "$dest"
    for f in "$CONF_DIR"/*.key node-key.json validators.json app.json peers.json .env crypto; do
        f=${f#"$CONF_DIR"/}
        [ -e "$CONF_DIR/$f" ] && files+=("$f")
    done
    [ "${#files[@]}" -gt 0 ] || die "nothing to back up in $CONF_DIR"
    name=$dest/heartwood-$NET-config-$(hostname -s)-$(date -u +%Y%m%dT%H%M%SZ).tar.gz
    ( umask 077; tar -czf "$name" -C "$CONF_DIR" -- "${files[@]}" )
    chmod 600 "$name"
    step "Backup"
    ok "$name (0600)"
    info "contains: ${files[*]}"
    info "sha256 $(sha256sum "$name" | cut -d' ' -f1)"
    info "not included: passphrase files (store them apart from this archive) and the"
    info "signing record (never restore an old one; it moves only with its key, forger stopped)"
    info "copy it off the server, e.g. on the Mac: scp SERVER:${name/#$HOME/\~} ."
}

cmd_doctor() { need_hw; "$HW" doctor --network "$NET" "$@"; }

usage() {
    cat <<EOF
root-control $TOOL_VERSION: install and manage Heartwood nodes for the IceRoot network

usage: root-control [--network testnet|mainnet] [--yes] COMMAND [ARGS]

Relay (every validator needs its own):
  check                       host checks (OS, NTP, CPU, RAM, disk, tools)
  install-relay [--tag TAG]   verified install, config, join bundle, seeds,
                              node key, systemd service, linger, ufw $P2P_PORT/tcp
  node-id                     print this relay's node id
  allow-forger IP [remove]    add/remove a forger IP in the relay's remoteAccess

Validator (forger):
  install-forger-host [--tag TAG]
                              split hosts: binary + config on a forger-only host
  consensus-key               create consensus-1.key and its passphrase file
  keys                        list key files, modes, node id, scp lines for the wallet
  configure-forger --address ${ADDR_HRP}1… [--relay IP,PORT,NODE_ID]... [--force]
                              validators.json + forger relays (default: this box)
  forger-first-start          one-time 'forger run --never-signed' (transient unit)
  forger-enable [--force]     after the first signature: forger systemd service

Manage:
  status [--doctor]           units, height/sync, genesis/chain, forger, doctor
  logs [relay|forger|first] [LINES]
                              follow relay + forger logs (or one role); with LINES,
                              print the last LINES lines and exit
  start|stop|restart [relay|forger|all]
  upgrade [--tag TAG] [--backup-db] [--sync-wait SECONDS]
  log-level [LEVEL] [--file|--all] [--no-restart]
                              show or set the log level (console = what logs
                              shows; --file = the file the doctor reads)
  backup [DIR]                0600 tarball of key files and config
  fix-perms                   reset config dirs to 0700 and key/config files to 0600
  doctor-ignore [CHECK...] [--remove]
                              hide a doctor check's warnings in status (failures
                              always show); no CHECK lists the hidden ones
  doctor [ARGS]               heartwood doctor --network $NET [ARGS]

Shell:
  alias [remove]              add (or remove) the rcontrol alias and tab completion
                              in ~/.bashrc; done automatically on a terminal run

Environment: ROOT_CONTROL_NETWORK, ROOT_CONTROL_NODE_PASS, ROOT_CONTROL_CONSENSUS_PASS,
             ROOT_CONTROL_FIREWALL=skip, NO_COLOR (older ICEROOT_* names still work)
EOF
}

main() {
    while [ $# -gt 0 ]; do
        case "$1" in
            --network) NET=${2:?--network needs a value}; shift 2 ;;
            --network=*) NET=${1#*=}; shift ;;
            -y|--yes) YES=1; shift ;;
            -h|--help|help) SHOW_HELP=1; shift; break ;;
            --version|version) printf 'root-control %s\n' "$TOOL_VERSION"; exit 0 ;;
            -*) die "unknown option $1" ;;
            *) break ;;
        esac
    done
    # Interactive runs keep the rcontrol alias and completion current.
    if [ "$(id -u)" -ne 0 ] && [ -t 0 ] && [ -t 1 ] && [ "${1:-}" != alias ]; then
        shell_setup quiet || true
    fi
    if [ "${SHOW_HELP:-0}" = 1 ] || [ $# -eq 0 ]; then
        # Help must work anywhere, also for the mainnet placeholder.
        P2P_PORT=17668; ADDR_HRP=tice
        [ "$NET" = mainnet ] && { P2P_PORT=7668; ADDR_HRP=ice; }
        usage; exit 0
    fi
    refuse_root
    load_network
    local cmd=$1; shift
    case "$cmd" in
        check) cmd_check ;;
        install-relay|install) cmd_install_relay "$@" ;;
        install-forger-host) cmd_install_forger_host "$@" ;;
        node-id) cmd_node_id ;;
        allow-forger) cmd_allow_forger "$@" ;;
        consensus-key) cmd_consensus_key ;;
        keys) cmd_keys ;;
        configure-forger) cmd_configure_forger "$@" ;;
        forger-first-start) cmd_forger_first_start ;;
        forger-enable) cmd_forger_enable "$@" ;;
        status) cmd_status "$@" ;;
        logs) cmd_logs "$@" ;;
        log-level) cmd_log_level "$@" ;;
        start) cmd_start "$@" ;;
        stop) cmd_stop "$@" ;;
        restart) cmd_restart "$@" ;;
        upgrade) cmd_upgrade "$@" ;;
        backup) cmd_backup "$@" ;;
        fix-perms) cmd_fix_perms ;;
        doctor) cmd_doctor "$@" ;;
        doctor-ignore) cmd_doctor_ignore "$@" ;;
        alias) cmd_alias "$@" ;;
        *) die "unknown command '$cmd' (root-control --help)" ;;
    esac
}

# Sourcing (tests) defines the functions without running anything.
if [ "${BASH_SOURCE[0]}" = "$0" ]; then main "$@"; fi
