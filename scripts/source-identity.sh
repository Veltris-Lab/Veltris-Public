#!/usr/bin/env bash
# source-identity.sh — say which source a build comes from, with or without git.
#
#   scripts/source-identity.sh [ROOT]
#
# Prints three lines, for build-release.sh and package-testnet.sh:
#
#   commit  <full hash>, or "unknown" where there is no git metadata
#   tree    clean | dirty | unknown
#   source  <sha256>: a fingerprint of everything the release binaries are
#           built from (Cargo.toml, Cargo.lock, build.rs, rust-toolchain.toml,
#           src/, cuda/), by relative path and content
#
# The fingerprint needs no git: the public source snapshot has no history, and
# its releases must still be able to prove that packaged binaries were built
# from the tree being packaged. In a git checkout the commit is reported too.
#
# Exit status: 0 printed; 2 usage error or a missing input.

set -euo pipefail
export LC_ALL=C

root="${1:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)}"
[ -f "$root/Cargo.toml" ] || { echo "error: $root has no Cargo.toml" >&2; exit 2; }

commit=unknown
tree=unknown
if command -v git >/dev/null && git -C "$root" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    commit="$(git -C "$root" rev-parse HEAD 2>/dev/null || echo unknown)"
    if [ -z "$(git -C "$root" status --porcelain 2>/dev/null)" ]; then
        tree=clean
    else
        tree=dirty
    fi
fi

fingerprint="$(
    cd "$root"
    {
        for f in Cargo.toml Cargo.lock build.rs rust-toolchain.toml; do
            if [ -f "$f" ]; then printf '%s\0' "$f"; fi
        done
        for d in src cuda; do
            if [ -d "$d" ]; then find "$d" -type f -print0; fi
        done
    } | sort -z | xargs -0 sha256sum | sha256sum | cut -d' ' -f1
)"

echo "commit $commit"
echo "tree $tree"
echo "source $fingerprint"
