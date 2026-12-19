#!/usr/bin/env bash
#
# Take a fresh Debian 13 (trixie) installation to an M3R-ready state.
#
# =============================================================================
#  RUN THIS FIRST, BEFORE CHECKLIST STEP A0.
#
#  docs/testnet/Linux-Execution-Package.md is the authoritative checklist. This
#  script only removes the setup that would otherwise sit between the VM being
#  created and A0 starting. It runs no checklist step and asserts no A0-A8
#  result -- A0 still records the environment itself, because M3.2 requires the
#  report to name the distro and version from a first-hand reading.
# =============================================================================
#
# One script rather than a separate "bootstrap" and "setup": they would install
# the same packages and drift apart. Phases are separable with --skip-*.
#
# Usage:
#   ./bootstrap-debian13.sh                      # packages + toolchain + verify
#   ./bootstrap-debian13.sh --repo ~/Veltris     # also build and self-test there
#   ./bootstrap-debian13.sh --skip-apt           # toolchain only
#   ./bootstrap-debian13.sh --check-only         # report readiness, change nothing
#
# Not idempotent by accident -- idempotent by design. Re-running it on a
# configured host re-verifies and changes nothing else.

set -euo pipefail

REPO=""
SKIP_APT=0
SKIP_RUST=0
CHECK_ONLY=0
RUST_VERSION=""   # read from rust-toolchain.toml when --repo is given

while [[ $# -gt 0 ]]; do
    case "$1" in
        --repo)       REPO="$2"; shift 2 ;;
        --skip-apt)   SKIP_APT=1; shift ;;
        --skip-rust)  SKIP_RUST=1; shift ;;
        --check-only) CHECK_ONLY=1; shift ;;
        -h|--help)    sed -n '2,30p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

# Everything to stdout, diagnostics to stderr, so `> bootstrap.log` captures a
# complete record. The Linux validation harness has the same rule, and for the
# same reason: a tool whose findings cannot be redirected is half a tool.
say()  { printf '%s\n' "$*"; }
warn() { printf '%s\n' "$*" >&2; }
die()  { printf 'error: %s\n' "$*" >&2; exit 1; }

have() { command -v "$1" >/dev/null 2>&1; }

# ---------------------------------------------------------------------------
# 0. Refuse to run somewhere this script does not describe
# ---------------------------------------------------------------------------

[[ -r /etc/os-release ]] || die "no /etc/os-release; this is not the platform this script targets"
# shellcheck disable=SC1091
. /etc/os-release

say "host      ${PRETTY_NAME:-unknown}"
say "kernel    $(uname -r)"
say "arch      $(uname -m)"

if [[ "${ID:-}" != "debian" ]]; then
    warn "warning: ID=${ID:-unset}, expected debian. R-2 decided Debian 13; continuing, but"
    warn "         nothing below has been validated anywhere else."
fi
if [[ "${VERSION_ID:-}" != "13" ]]; then
    warn "warning: VERSION_ID=${VERSION_ID:-unset}, expected 13 (trixie)."
fi
if [[ "$(uname -m)" != "x86_64" ]]; then
    die "arch $(uname -m) is not x86_64; the decided target is x86_64"
fi

# ---------------------------------------------------------------------------
# 1. Packages
# ---------------------------------------------------------------------------
#
# Derived from what the checklist and the shipped artifacts actually invoke,
# not from habit. Each line says which one needs it.
#
# Deliberately NOT installed:
#   pkg-config, libssl-dev  -- nothing in the dependency tree links OpenSSL
#                              (tiny_http's ssl feature is off; verified in
#                              Cargo.lock). Installing them would imply a
#                              dependency that does not exist.
#   CUDA / nvcc             -- build.rs falls back to the CPU backend when nvcc
#                              is absent, and VELTRIS_DISABLE_CUDA=1 makes that
#                              explicit. The VM does not mine on a GPU.
#   powershell              -- verify-docs.ps1 is PowerShell. Adding Microsoft's
#                              apt repository to this host is out of scope; see
#                              the note at the end.

APT_PACKAGES=(
    build-essential     # cc + linker: rustc cannot link without it
    curl                # rustup installer; and the operator surface on 28446
    ca-certificates     # TLS for both of the above
    git                 # the checkout, and `git status` in verification
    nftables            # `nft`, used by veltris-nftables.conf and scenario 21
    systemd             # systemctl/journalctl -- present already, asserted below
    procps              # kill/ps for the signal steps A4.1-A4.3
    passwd              # useradd, called by install-node.sh
    coreutils           # install(1), mktemp, stat -- used throughout
    sed grep findutils  # install-node.sh and verify-deployment.sh
)

if [[ $SKIP_APT -eq 0 && $CHECK_ONLY -eq 0 ]]; then
    [[ $EUID -eq 0 ]] || have sudo || die "need root or sudo to install packages"
    SUDO=""
    [[ $EUID -eq 0 ]] || SUDO="sudo"

    say ""
    say "== packages =="
    export DEBIAN_FRONTEND=noninteractive
    $SUDO apt-get update
    # shellcheck disable=SC2086
    $SUDO apt-get install -y --no-install-recommends ${APT_PACKAGES[*]}
    say "installed ${#APT_PACKAGES[@]} package group(s)"
else
    say ""
    say "== packages: skipped =="
fi

# ---------------------------------------------------------------------------
# 2. Rust toolchain
# ---------------------------------------------------------------------------
#
# rustup reads rust-toolchain.toml on the first cargo invocation inside the
# checkout and installs the pinned version itself. The pin is the point: two
# builds of one commit must use one compiler, so this script never names a
# version of its own.

if [[ -n "$REPO" && -r "$REPO/rust-toolchain.toml" ]]; then
    RUST_VERSION="$(sed -n 's/^channel *= *"\(.*\)"/\1/p' "$REPO/rust-toolchain.toml" | head -1)"
    [[ -n "$RUST_VERSION" ]] && say "pinned    rust $RUST_VERSION (from rust-toolchain.toml)"
fi

if [[ $SKIP_RUST -eq 0 && $CHECK_ONLY -eq 0 ]]; then
    say ""
    say "== rust toolchain =="
    if have rustup; then
        say "rustup    already installed; leaving it alone"
    else
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
            | sh -s -- -y --no-modify-path --default-toolchain none
        say "rustup    installed (no toolchain yet; the pin decides)"
    fi
    # shellcheck disable=SC1091
    [[ -r "$HOME/.cargo/env" ]] && . "$HOME/.cargo/env"

    if [[ -n "$RUST_VERSION" ]]; then
        rustup toolchain install "$RUST_VERSION" --profile minimal -c rustfmt -c clippy
        say "toolchain $RUST_VERSION installed with rustfmt and clippy"
    else
        say "toolchain none installed yet -- without --repo there is no pin to read."
        say "          rustup will install the pinned version on the first cargo"
        say "          command inside the checkout, which is A1's job."
    fi
else
    say ""
    say "== rust toolchain: skipped =="
    # shellcheck disable=SC1091
    [[ -r "$HOME/.cargo/env" ]] && . "$HOME/.cargo/env"
fi

# ---------------------------------------------------------------------------
# 3. Readiness check -- what A0 will look for
# ---------------------------------------------------------------------------

say ""
say "== readiness =="

missing=0
require() {
    local cmd="$1" why="$2"
    if have "$cmd"; then
        printf '  ok       %-14s %s\n' "$cmd" "$why"
    else
        printf '  MISSING  %-14s %s\n' "$cmd" "$why"
        missing=$((missing + 1))
    fi
}

require cc          "linker for rustc"
require curl        "rustup, and the operator surface"
require git         "the checkout"
require nft         "firewall scenarios (A6, B3 scenario 21)"
require systemctl   "supervision (A6)"
require journalctl  "evidence capture (A4, A6)"
require timedatectl "clock check (A0)"
require useradd     "service account (install-node.sh)"
require install     "file placement (install-node.sh)"
require mktemp      "per-run isolation (validate-deployment.sh)"
# `ps`, not `kill`: kill is a shell builtin, so checking for it always succeeds
# and proves nothing about procps being installed.
require ps          "process inspection for the signal steps (A4.1-A4.3)"

if have cargo; then
    printf '  ok       %-14s %s\n' "cargo" "$(cargo --version 2>/dev/null || echo unknown)"
else
    printf '  MISSING  %-14s %s\n' "cargo" "run without --skip-rust, or source ~/.cargo/env"
    missing=$((missing + 1))
fi

# systemd must be PID 1, not merely installed: every A6 assertion depends on it.
if [[ -d /run/systemd/system ]]; then
    say "  ok       systemd as PID 1 ($(systemctl --version | head -1))"
else
    say "  MISSING  systemd is not the running init -- A6 cannot be executed here"
    missing=$((missing + 1))
fi

if timedatectl show -p NTPSynchronized --value 2>/dev/null | grep -qx yes; then
    say "  ok       clock synchronised"
else
    warn "  warn     clock not reported as synchronised -- A0 requires it; check timedatectl"
fi

# ---------------------------------------------------------------------------
# 4. Optional: build and self-test the checkout
# ---------------------------------------------------------------------------

if [[ -n "$REPO" && $CHECK_ONLY -eq 0 ]]; then
    [[ -d "$REPO" ]] || die "--repo $REPO does not exist"
    say ""
    say "== build =="
    say "note      this is the first time the cfg(unix) path is compiled with a"
    say "          linker. A failure here is the finding A1 exists to catch --"
    say "          stop and report it rather than working around it."

    # Explicit rather than incidental: the VM has no CUDA and does not need it.
    export VELTRIS_DISABLE_CUDA=1

    ( cd "$REPO" && cargo build --release )
    say "built     release"

    ( cd "$REPO" && cargo test --release --lib proc_lock )
    ( cd "$REPO" && cargo test --release --test process_lock_lifetime )
    say "tested    proc_lock unit + real-process integration"
    say ""
    say "Those two suites are A2 and A3. Running them here is a smoke test, not"
    say "a substitute: A2 and A3 are still executed and recorded from A0 onward."
fi

# ---------------------------------------------------------------------------
# Verdict
# ---------------------------------------------------------------------------

say ""
if [[ $missing -gt 0 ]]; then
    die "$missing requirement(s) missing -- do not start A0 until they are met"
fi

say "READY -- start at A0 of docs/testnet/Linux-Execution-Package.md"
say ""
say "Two things this script deliberately does not do:"
say "  1. It does not install PowerShell, so verify-docs.ps1 cannot run here."
say "     Run scripts/verify-docs.sh instead: the same checks, plus the Linux"
say "     scripts' own options (M3.6)."
say "  2. It does not snapshot the VM. Take that snapshot now, before A1"
say "     installs anything -- A6, A7 and B5 restore it repeatedly."
