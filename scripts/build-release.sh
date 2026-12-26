#!/usr/bin/env bash
# build-release.sh — build the Veltris release binaries on Linux, with no path
# of this machine inside them, checksum them, and prove the first part.
#
#   scripts/build-release.sh [--out-dir DIR] [--identity-file FILE]
#
# The Linux counterpart of build-release.ps1. It builds the economic stack —
# veltris-node, veltris-ops, veltris-faucet and veltris (the launcher) — never
# the legacy binaries. Must match $shipped in build-release.ps1; the Windows
# packager compares all four lists and refuses if they disagree.
#
# Without remapping, rustc writes absolute source paths into every binary: this
# checkout, and each dependency under $CARGO_HOME/registry, which lives in the
# builder's home directory. So a release would name its builder's account, and
# the same commit built in two places would give two different files. Three
# prefixes are rewritten to fixed virtual ones:
#
#   <this checkout>   -> /veltris
#   $CARGO_HOME       -> /cargo      (default ~/.cargo)
#   $RUSTUP_HOME      -> /rustup     (default ~/.rustup)
#
# Then SHA256SUMS.txt is written next to the binaries, and
# scripts/check-artifact-privacy.sh scans them; a leak fails the build.
#
# Needs only cargo, sha256sum, and the POSIX tools. No root; it touches nothing
# outside this checkout's target/ directory (and --out-dir, if given).
#
# Exit status: 0 built, checksummed, and clean; non-zero otherwise.

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
out_dir=""
identity=()
while [ $# -gt 0 ]; do
    case "$1" in
        --out-dir)
            [ $# -ge 2 ] || { echo "--out-dir needs a directory" >&2; exit 2; }
            out_dir="$2"
            shift
            ;;
        --identity-file)
            [ $# -ge 2 ] || { echo "--identity-file needs a file" >&2; exit 2; }
            identity=(--identity-file "$2")
            shift
            ;;
        -h | --help)
            sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done

bins=(veltris-node veltris-ops veltris-faucet veltris)
release="$root/target/release"
[ -n "$out_dir" ] || out_dir="$release"

# Resolved, because rustc compares prefixes on the paths it was actually given,
# and a symlinked home would otherwise slip past the remap.
real() { (cd "$1" 2>/dev/null && pwd -P) || printf '%s' "$1"; }
cargo_home="$(real "${CARGO_HOME:-$HOME/.cargo}")"
rustup_home="$(real "${RUSTUP_HOME:-$HOME/.rustup}")"

for tool in cargo rustc sha256sum; do
    command -v "$tool" >/dev/null || {
        echo "error: $tool is not on PATH (cargo and rustc come from https://rustup.rs)" >&2
        exit 1
    }
done

echo "veltris - privacy-safe release build (Linux)"
echo "rustc      $(rustc --version)"
echo "cargo      $(cargo --version)"

# The virtual targets are fixed strings, the same on every machine; that is what
# makes two builds comparable and neither one personal. A prefix that does not
# exist on this machine is simply never matched.
RUSTFLAGS="--remap-path-prefix=$root=/veltris"
RUSTFLAGS+=" --remap-path-prefix=$cargo_home=/cargo"
RUSTFLAGS+=" --remap-path-prefix=$rustup_home=/rustup"
export RUSTFLAGS
echo "rustflags  --remap-path-prefix=<checkout>=/veltris" \
    "--remap-path-prefix=<cargo home>=/cargo --remap-path-prefix=<rustup home>=/rustup"

cd "$root"
build_args=(build --release --locked)
for b in "${bins[@]}"; do build_args+=(--bin "$b"); done
if ! cargo "${build_args[@]}"; then
    echo "error: cargo build failed" >&2
    exit 1
fi

artifacts=()
for b in "${bins[@]}"; do
    [ -f "$release/$b" ] || { echo "error: $release/$b was not produced" >&2; exit 1; }
    artifacts+=("$release/$b")
done

mkdir -p "$out_dir"
if [ "$(real "$out_dir")" != "$(real "$release")" ]; then
    cp -f "${artifacts[@]}" "$out_dir/"
fi
(
    cd "$out_dir"
    sha256sum "${bins[@]}" >SHA256SUMS.txt
    sha256sum -c --quiet SHA256SUMS.txt
)
# Which source these binaries came from. The commit feeds the build (build.rs
# exports it; docs/release/Reproducible-Builds.md §5), so the same source at two
# commits gives two different binaries, and scripts/package-testnet.sh must be
# able to refuse binaries left over from an earlier commit -- or, in a source
# snapshot with no git history, from an earlier tree: the source fingerprint
# needs no git (scripts/source-identity.sh).
"$root/scripts/source-identity.sh" "$root" >"$release/BUILD-COMMIT.txt"
echo
echo "checksums  $out_dir/SHA256SUMS.txt"
sed 's/^/  /' "$out_dir/SHA256SUMS.txt"
echo

final=()
for b in "${bins[@]}"; do final+=("$out_dir/$b"); done
if ! "$root/scripts/check-artifact-privacy.sh" "${identity[@]}" "${final[@]}"; then
    echo "error: the release artifacts are not safe to publish" >&2
    exit 1
fi
echo
echo "To compare with another build of the same commit, run this script there and"
echo "diff the two SHA256SUMS.txt files (docs/release/Reproducible-Builds.md)."
