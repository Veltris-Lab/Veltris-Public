#!/usr/bin/env bash
# Install a Veltris node on Linux.
#
# =============================================================================
#  VALIDATED on Debian 13 / systemd 257 in M3B -- see docs/release/M3B-Linux-Validation-Report.md.
#  Run by scripts/validate-deployment.sh in scenarios 18 and 19 and in every
#  deployment scenario's setup, and by the L3 reboot test. F-B3-1 and F-B3-14
#  were found and fixed there.
# =============================================================================
#
# Creates a service account and data directory, installs the binary, applies a
# configuration profile, and validates the result. Idempotent: re-running it
# re-applies the profile and re-validates, and never touches the chain or the
# wallet.
#
# Usage:
#   sudo ./install-node.sh --binary ./veltris-node --wallet-encryption none
#   sudo ./install-node.sh --binary ./veltris-node --wallet-encryption none \
#        --profile seed --peers 203.0.113.4,203.0.113.5
#
# --wallet-encryption none|passphrase is how the wallet is stored, and a new
# installation needs it: there is no default. `none` is a plaintext wallet.
# `passphrase` creates it encrypted: run the installer at a terminal and
# veltris-node itself prompts for the new passphrase (twice, without echo);
# without a terminal a new install that asks for it stops before anything is
# created. The installer never reads, stores or passes the passphrase, and an
# existing encrypted wallet is not unlocked by it. For the service, store the
# passphrase as the systemd credential veltris-wallet-passphrase (see the next
# steps it prints). On an existing
# installation it may be left out; if given, it must match node.toml, and
# installing never changes an existing wallet policy.
#
# Peers are bare IPv4 addresses, as the published seed list gives them: each is
# dialled for blocks (28444) and for transaction relay (28445). A pinned port
# (203.0.113.4:28444) is dialled for blocks only, and a hostname is refused by the
# node -- see docs/testnet/Static-Bootstrap-Policy.md section 1.2.
#
# --network ID initializes the data directory for that network (the wallet
# records it), e.g. veltris-public-testnet-1. --config FILE applies FILE instead
# of the named profile, e.g. ../../public-testnet/seed-1.toml. Without either,
# the install is exactly the validated private-testnet one.
#
# --install-path puts the binary somewhere other than /usr/local/bin/veltris-node
# (the Windows -BinDir). The service account must be able to execute it there.
# A validation run uses it so it never replaces a live node's binary.

set -euo pipefail

BINARY=""
PROFILE="community"
PEERS=""
USER_NAME="veltris"
DATA_DIR="/var/lib/veltris"
INSTALL_PATH="/usr/local/bin/veltris-node"
KEEP_CONFIG=0
WALLET_ENCRYPTION=""
NETWORK=""
CONFIG_FILE=""
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

usage() {
    # The comment block under the shebang, up to the first line that is not a
    # comment -- so the help text cannot drift into code as the header grows.
    awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "$0"
    exit "${1:-0}"
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --binary)      BINARY="$2"; shift 2 ;;
        --profile)     PROFILE="$2"; shift 2 ;;
        --peers)       PEERS="$2"; shift 2 ;;
        --user)        USER_NAME="$2"; shift 2 ;;
        --dir)         DATA_DIR="$2"; shift 2 ;;
        --install-path) INSTALL_PATH="$2"; shift 2 ;;
        --keep-config) KEEP_CONFIG=1; shift ;;
        --wallet-encryption) WALLET_ENCRYPTION="$2"; shift 2 ;;
        --network)     NETWORK="$2"; shift 2 ;;
        --config)      CONFIG_FILE="$2"; shift 2 ;;
        -h|--help)     usage 0 ;;
        *) echo "unknown option: $1" >&2; usage 1 ;;
    esac
done

[[ -n "$BINARY" ]] || { echo "--binary is required" >&2; exit 1; }
[[ -f "$BINARY" ]] || { echo "no such file: $BINARY" >&2; exit 1; }
[[ "$INSTALL_PATH" == /* ]] || { echo "--install-path must be absolute: $INSTALL_PATH" >&2; exit 1; }
[[ $EUID -eq 0 ]] || { echo "this needs root (it creates a user and writes to /usr/local/bin)" >&2; exit 1; }
case "$WALLET_ENCRYPTION" in
    ""|none|passphrase) ;;
    *) echo "--wallet-encryption takes none or passphrase, not: $WALLET_ENCRYPTION" >&2; exit 1 ;;
esac
# A new installation's wallet policy is explicit (M-13 OPEN-2), and these
# refusals come before anything is created: no account, no directory, no
# binary, no wallet.
if [[ ! -f "$DATA_DIR/node.toml" ]]; then
    if [[ -z "$WALLET_ENCRYPTION" ]]; then
        echo "a new installation needs --wallet-encryption none|passphrase: how the wallet is stored. There is no default." >&2
        exit 1
    fi
    # veltris-node prompts for the new passphrase itself; that needs a
    # terminal, and it is checked here so a refusal still creates nothing.
    if [[ "$WALLET_ENCRYPTION" == passphrase && ! -t 0 ]]; then
        echo "--wallet-encryption passphrase: veltris-node prompts for the new passphrase, which needs a terminal. Run the installer interactively. Nothing was installed; no plaintext wallet was created in its place." >&2
        exit 1
    fi
fi

case "$PROFILE" in
    community|seed|miner) ;;
    *) echo "--profile must be community, seed, or miner" >&2; exit 1 ;;
esac

PROFILE_FILE="$HERE/../config/node.$PROFILE.toml"
if [[ -n "$CONFIG_FILE" ]]; then
    PROFILE_FILE="$CONFIG_FILE"
    PROFILE="custom: $CONFIG_FILE"
fi
[[ -f "$PROFILE_FILE" ]] || { echo "profile not found: $PROFILE_FILE" >&2; exit 1; }

# --- binary ------------------------------------------------------------------

install -D -m 0755 "$BINARY" "$INSTALL_PATH"
# sed reads to the end: head would close the pipe early, and `version` panics
# on EPIPE (F-B3-13), which pipefail and -e turn into an aborted install (F-B3-14).
VERSION="$("$INSTALL_PATH" version | sed -n 1p)"
echo "veltris-node $VERSION"
echo "binary    $INSTALL_PATH"

# --- account and directory ---------------------------------------------------

if ! id -u "$USER_NAME" >/dev/null 2>&1; then
    useradd --system --home "$DATA_DIR" --shell /usr/sbin/nologin "$USER_NAME"
    echo "created   user $USER_NAME"
else
    echo "exists    user $USER_NAME"
fi

# 0700: the wallet file lives here. It holds keys and, unless its policy is
# `passphrase`, is not encrypted at rest, so the directory permissions are the
# only thing protecting it. Not 0750: a
# group bit grants nothing today and grants the wallet to the first account
# anyone adds to the group (PE-2).
install -d -o "$USER_NAME" -g "$USER_NAME" -m 0700 "$DATA_DIR"
echo "directory $DATA_DIR"

# `init` is safe to re-run: it reports what is already there and changes
# nothing. Run as the service user so nothing ends up owned by root.
# An existing encrypted wallet is not unlocked by the installer: `init` would
# need its passphrase, and `check` below validates the directory without it.
WAS_EXISTING=1
POLICY=""
if [[ -f "$DATA_DIR/node.toml" ]]; then
    POLICY="$(awk '/^\[/ { inw = ($0 == "[wallet]") } inw && /^encryption *=/ { gsub(/[" ]/, ""); sub(/^encryption=/, ""); print }' "$DATA_DIR/node.toml")"
fi
if [[ "$POLICY" == passphrase ]]; then
    if [[ -n "$WALLET_ENCRYPTION" && "$WALLET_ENCRYPTION" != passphrase ]]; then
        echo "this installation's wallet encryption is passphrase, not $WALLET_ENCRYPTION; installing never changes it." >&2
        exit 1
    fi
    echo "wallet    encrypted (passphrase); not unlocked by the installer"
else
    INIT_ARGS=(init --dir "$DATA_DIR")
    if [[ -n "$WALLET_ENCRYPTION" ]]; then INIT_ARGS+=(--wallet-encryption "$WALLET_ENCRYPTION"); fi
    if [[ -n "$NETWORK" ]]; then INIT_ARGS+=(--network "$NETWORK"); fi
    # stdin is the installer's: for a new `passphrase` wallet, veltris-node
    # prompts on it (the prompt goes to stderr, so it is not captured here).
    INIT_OUT="$(sudo -u "$USER_NAME" "$INSTALL_PATH" "${INIT_ARGS[@]}")"
    sed 's/^/  /' <<< "$INIT_OUT"
    # Whether the directory was already set up. A fresh directory's node.toml is
    # the default `init` just wrote, and backing it up only litters a new install
    # with a .bak nobody will read -- the same rule as install-node.ps1.
    [[ "$(head -n1 <<< "$INIT_OUT")" == initialized* ]] && WAS_EXISTING=0
    [[ "$WALLET_ENCRYPTION" == passphrase ]] && POLICY=passphrase
fi

# --- configuration -----------------------------------------------------------

CONFIG="$DATA_DIR/node.toml"

if [[ $KEEP_CONFIG -eq 1 ]]; then
    echo "config    kept (--keep-config)"
else
    if [[ $WAS_EXISTING -eq 1 && -f "$CONFIG" ]]; then
        # The timestamp is for a person; it is not what makes the name unique.
        # At one-second resolution, installs inside the same second shared a
        # name and cp overwrote the earlier backup (D-1, F-B3-1). Suffix until
        # the name is free, as install-node.ps1 does.
        STAMP="$(date +%Y%m%d%H%M%S)"
        BACKUP="$CONFIG.$STAMP.bak"
        SEQ=2
        while [[ -e "$BACKUP" ]]; do BACKUP="$CONFIG.$STAMP-$SEQ.bak"; SEQ=$((SEQ + 1)); done
        cp "$CONFIG" "$BACKUP"
        echo "backup    $BACKUP"
    fi

    TMP="$(mktemp)"
    trap 'rm -f "$TMP"' EXIT
    cp "$PROFILE_FILE" "$TMP"

    # data_dir is the only host-specific field in a profile. `|` as the sed
    # delimiter because the value is a path full of slashes.
    sed -i "s|^data_dir = .*|data_dir = \"$DATA_DIR\"|" "$TMP"

    if [[ -n "$PEERS" ]]; then
        LIST=""
        IFS=',' read -ra ADDRS <<< "$PEERS"
        for a in "${ADDRS[@]}"; do
            [[ -n "$LIST" ]] && LIST="$LIST, "
            LIST="$LIST\"$a\""
        done
        sed -i "s|^peers = .*|peers = [$LIST]|" "$TMP"
    fi

    # The wallet policy is not a profile setting: it was chosen at init, or is
    # deliberately absent in a directory that predates it. Carried over as it
    # is; never added, never changed (M-13 OPEN-2).
    if [[ -f "$CONFIG" ]]; then
        WALLET_TABLE="$(awk '/^\[/ { inw = ($0 == "[wallet]") } inw' "$CONFIG")"
        if [[ -n "$WALLET_TABLE" ]]; then printf '\n%s\n' "$WALLET_TABLE" >> "$TMP"; fi
    fi

    install -o "$USER_NAME" -g "$USER_NAME" -m 0640 "$TMP" "$CONFIG"
    echo "config    $CONFIG (profile: $PROFILE)"
fi

# The install is not finished because files exist. It is finished when the node
# says the configuration is one it can run.
echo
if ! sudo -u "$USER_NAME" "$INSTALL_PATH" check --dir "$DATA_DIR"; then
    echo >&2
    echo "the installed configuration is not valid -- see above. Nothing was started." >&2
    exit 1
fi

echo
echo "Installed. Next:"
echo "  1. Add peers to $CONFIG if you did not pass --peers."
if [[ "$POLICY" == passphrase ]]; then
    echo "  -. The wallet is encrypted. Before starting the service, store its passphrase"
    echo "     as an encrypted systemd credential (host key; typed at a no-echo prompt),"
    echo "     which the unit's ImportCredential= line imports at start:"
    echo "     sudo install -d -m 0700 /etc/credstore.encrypted"
    echo "     systemd-ask-password -n \"Wallet passphrase:\" | sudo systemd-creds encrypt \\"
    echo "         --with-key=host --name=veltris-wallet-passphrase \\"
    echo "         - /etc/credstore.encrypted/veltris-wallet-passphrase"
fi
echo "  2. sudo install -m 0644 $HERE/veltris-node.service /etc/systemd/system/"
echo "     sudo systemctl daemon-reload && sudo systemctl enable --now veltris-node"
echo "  3. sudo nft -f $HERE/veltris-nftables.conf     (read it first)"
if [[ "$INSTALL_PATH" == "/usr/local/bin/veltris-node" ]]; then
    echo "  4. $HERE/verify-deployment.sh --dir $DATA_DIR"
else
    echo "  4. $HERE/verify-deployment.sh --dir $DATA_DIR --binary $INSTALL_PATH"
fi
