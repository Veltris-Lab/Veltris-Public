#!/usr/bin/env bash
# sign-release.sh — sign a release manifest with minisign, verify the signature,
# and only then mark the release authenticated.
#
#   scripts/sign-release.sh --dir DIR --secret-key FILE --public-key FILE
#                           [--trusted-comment TEXT] [--force]
#
# The method is frozen in docs/release/Release-Authentication.md §3 and run as
# docs/release/Release-Checklist.md F3/F4: one detached minisign signature over
# DIR/SHA256SUMS.txt (the release manifest scripts/package-testnet.sh writes),
# verified with the public key. This script is that step, made safe to run:
#
#   1  refuse unless minisign is on PATH, both keys are regular files, the
#      public key holds no private key, and the secret key lives OUTSIDE DIR
#      and outside this checkout (Custody.md §2: on the signing media, never
#      beside what is published or committed)
#   2  check every artifact against SHA256SUMS.txt first: a manifest that does
#      not match its files is never signed
#   3  `minisign -S` to a temporary file. minisign itself asks for the key's
#      password; this script never reads the key or the password, and never
#      copies either anywhere
#   4  `minisign -V` the temporary signature with the public key. Only a
#      signature that verifies becomes SHA256SUMS.txt.minisig, and only then is
#      SHA256SUMS.txt.UNSIGNED removed
#   5  scan DIR for private-key material (scripts/check-private-keys.sh)
#
# Any failure leaves no .minisig, keeps (or writes) SHA256SUMS.txt.UNSIGNED,
# and exits non-zero: an unsigned release can never look like a signed one.
# The trusted comment defaults to "veltris <version>" (project and version
# only, F3).
#
# The real signing key is the project owner's (external resource 4). Nothing
# here generates a key.
#
# Exit status: 0 signed and verified; 1 signing or verification failed;
# 2 usage error, a refused input, or minisign missing.

set -euo pipefail
export LC_ALL=C

usage() { sed -n '2,36p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
dir=""
secret=""
public=""
comment=""
force=0
while [ $# -gt 0 ]; do
    case "$1" in
        --dir)             [ $# -ge 2 ] || usage; dir="$2"; shift ;;
        --secret-key)      [ $# -ge 2 ] || usage; secret="$2"; shift ;;
        --public-key)      [ $# -ge 2 ] || usage; public="$2"; shift ;;
        --trusted-comment) [ $# -ge 2 ] || usage; comment="$2"; shift ;;
        --force)           force=1 ;;
        -h | --help)       usage ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done
[ -n "$dir" ] && [ -n "$secret" ] && [ -n "$public" ] || usage

refuse() { echo "error: $1; nothing was signed" >&2; exit "${2:-2}"; }

# DEFENCE IN DEPTH, NOT A REPLACEMENT for scripts/check-private-keys.sh. That
# screen judges a file by its CONTENTS and never by its name -- deliberately,
# so that a private key renamed to anything at all is still caught -- and it
# stays the primary protection on this path. Renaming a key does not defeat the
# release and must not.
#
# THIS CATCHES THE CONVERSE, AND NOTHING ELSE DID HERE. The content screen reads
# three categories: PEM armour, a minisign or signify secret key, and an
# unencrypted Veltris wallet store. A DER or PKCS#12 container -- .p12, .pfx,
# .jks, .keystore -- is binary, carries none of those markers, and is skipped by
# the text categories outright (`grep -I`). So a key in one of those formats
# passed this screen. sign-release.ps1 has refused them BY NAME since
# 2026-12-27 and this path never did, which made the protection asymmetric by
# platform: the same release directory was refused on Windows and signed on
# Linux. The patterns below are that script's, exactly.
#
# Nothing in a release bundle legitimately bears these names.
key_named_like() {
    local name pat
    name="${1##*/}"
    for pat in '*.key' '*.pem' '*.p12' '*.pfx' '*.jks' '*.keystore' \
               '*.vwlt' '*.wallet' 'id_rsa*' 'id_dsa*' 'id_ecdsa*' 'id_ed25519*'; do
        # shellcheck disable=SC2254  # $pat is a glob on purpose
        case "$name" in
            $pat) printf '%s\n' "$pat"; return 0 ;;
        esac
    done
    return 1
}

# ---- 1 inputs -----------------------------------------------------------------
command -v minisign >/dev/null ||
    refuse "minisign is not on PATH (Debian: apt install minisign)"
[ -d "$dir" ] || refuse "$dir is not a directory"
dir="$(cd "$dir" && pwd -P)"
sums="$dir/SHA256SUMS.txt"
sig="$sums.minisig"
unsigned="$sums.UNSIGNED"
[ -f "$sums" ] && [ ! -L "$sums" ] || refuse "$sums is missing (run scripts/package-testnet.sh first)"
if [ -e "$sig" ]; then
    [ "$force" = 1 ] || refuse "$sig already exists; pass --force to replace it"
fi
for k in "$secret" "$public"; do
    [ -f "$k" ] && [ ! -L "$k" ] || refuse "$k is not a regular file"
done
# Absolute from here on. The downloader-equivalent verification below runs from
# inside "$dir", so a key given as a relative path would be looked for in the
# wrong directory and a good signature would be reported as unverifiable.
public="$(realpath -- "$public")"
secret_real="$(realpath -- "$secret")"
case "$secret_real" in
    "$dir"/*) refuse "the secret key is inside the release directory, where it would be published" ;;
    "$root"/*) refuse "the secret key is inside the source checkout, where it could be committed; keep it on the signing media" ;;
esac
# The public key must be a public key: never let a secret key be passed, and
# later printed or published, as one.
"$root/scripts/check-private-keys.sh" "$public" >/dev/null 2>&1 ||
    refuse "$public carries private-key material; pass the PUBLIC key file"
# And by name, independently, as sign-release.ps1 does. Release-Authentication.md
# section 3 names the public key `<name>.pub`; a secret key handed in here is the
# mistake this refuses before minisign is ever invoked.
if named="$(key_named_like "$public")"; then
    refuse "$public is named like private-key material ($named); pass the PUBLIC key file (<name>.pub)"
fi
if [ -z "$comment" ]; then
    version="$(sed -n 's/^version *= *"\([^"]*\)".*/\1/p' "$root/Cargo.toml" | head -n 1)"
    comment="veltris ${version:-unknown}"
fi

# Unsigned until proven otherwise.
if [ ! -e "$unsigned" ]; then
    printf '%s\n' "This release is NOT authenticated: SHA256SUMS.txt has no verified signature." >"$unsigned"
fi

# ---- 2 the manifest matches its files -------------------------------------------------
(cd "$dir" && sha256sum -c --quiet SHA256SUMS.txt) ||
    refuse "the artifacts do not match SHA256SUMS.txt" 1

# ---- 3 sign to a temporary file ---------------------------------------------------------
tmp="$sig.tmp.$$"
trap 'rm -f -- "$tmp"' EXIT
rm -f -- "$tmp"
echo "signing    $sums"
echo "           minisign asks for the secret key's password itself"
minisign -S -s "$secret" -m "$sums" -x "$tmp" -t "$comment" ||
    refuse "minisign could not sign (wrong password, or not a minisign secret key)" 1
[ -s "$tmp" ] || refuse "minisign wrote no signature" 1

# ---- 4 verify before accepting ---------------------------------------------------------
minisign -V -q -p "$public" -m "$sums" -x "$tmp" ||
    refuse "the new signature does not verify with $public (a different key pair?)" 1
mv -f -- "$tmp" "$sig"

# AND VERIFY IT THE WAY A DOWNLOADER WILL, which is not the same check. The
# verification above passes -x, naming the signature file explicitly; nobody
# downloading a release does that. Verifying-Downloads.md tells them to run
#
#     minisign -V -P <key> -m SHA256SUMS.txt
#
# and minisign finds the signature by NAME. Measured with minisign 2.0.1 on
# 2026-12-26: `minisign -G` now generates an SLH-DSA key by default, whose
# signatures are ~10 KB and are looked for as SHA256SUMS.txt.minisig2. Such a
# signature passes the -x check above perfectly and is then invisible to the
# published command, and no minisign 0.x can read it at all. `-G -E` gives an
# Ed25519 key: ~280 bytes, found as .minisig, verifies on both.
#
# A release that cannot be verified by its own published instructions is worse
# than an unsigned one, because the failure looks like tampering.
( cd -- "$dir" && minisign -V -q -p "$public" -m "$(basename -- "$sums")" ) || {
    rm -f -- "$sig"
    refuse "the signature verifies only when named explicitly, not by the published command (minisign -V -P <key> -m $(basename -- "$sums")). An SLH-DSA key does this: generate the release key with \`minisign -G -E\`. Nothing was signed" 1
}

# ---- 5 no key material beside the release ------------------------------------------------
#
# THE UNSIGNED NOTICE IS STILL IN PLACE. It was removed above, before this
# screen ran, so a screen that failed part-way left a signature on disk with no
# notice beside it: an apparently authenticated release produced by a screening
# attempt that never finished. It is removed only once this passes.
#
# RECURSIVE. -maxdepth 1 screened only the top level, and the bundle is
# distributed whole, so anything one directory down was published unscreened.
# The PowerShell counterpart had the same gap and, on 2026-12-27, signed a
# release with a secret key beside it.
files=()
while IFS= read -r -d '' f; do files+=("$f"); done < <(find "$dir" -type f -print0 | sort -z)
if [ "${#files[@]}" -eq 0 ]; then
    rm -f -- "$sig"
    printf '%s\n' "This release is NOT authenticated: nothing beside it could be screened." >"$unsigned"
    refuse "the release directory holds no files at all, so nothing was screened" 1
fi
echo "screening  ${#files[@]} file(s) in $dir"
# The screen's exit code distinguishes the two outcomes, and so must this
# message: 1 means it found private-key material, anything else means it could
# not finish -- an unreadable file, for one. Reporting "carries private-key
# material" for a file nobody could open would send a release manager hunting
# for a key that is not there, and would hide the fault that is.
screen_code=0
"$root/scripts/check-private-keys.sh" "${files[@]}" >&2 || screen_code=$?
if [ "$screen_code" -ne 0 ]; then
    rm -f -- "$sig"
    if [ "$screen_code" -eq 1 ]; then
        printf '%s\n' "This release is NOT authenticated: private-key material was found beside it." >"$unsigned"
        refuse "the release directory carries private-key material; the signature was withdrawn" 1
    fi
    printf '%s\n' "This release is NOT authenticated: it could not be screened in full." >"$unsigned"
    refuse "the release directory could not be screened in full (see above); the signature was withdrawn" 1
fi

# AND BY NAME, after the content screen so that "carries private-key material"
# keeps precedence when both fire. Same placement as sign-release.ps1: the
# signature is on disk by now and is withdrawn, with the UNSIGNED notice still
# beside it, exactly as the content screen above does it.
named_like=()
for f in "${files[@]}"; do
    if pat="$(key_named_like "$f")"; then
        named_like+=("${f#"$dir"/} is named like private-key material ($pat)")
    fi
done
if [ "${#named_like[@]}" -ne 0 ]; then
    rm -f -- "$sig"
    printf '%s\n' "${named_like[@]}" >&2
    printf '%s\n' "This release is NOT authenticated: a file beside it is named like private-key material." >"$unsigned"
    refuse "the release directory holds a file named like private-key material; the signature was withdrawn" 1
fi

# Authenticated only now.
rm -f -- "$unsigned"

pubkey="$(sed -n '2p' "$public")"
echo "signed     $sig"
echo "comment    $comment"
echo
echo "Verify (Release-Checklist.md F4), anywhere, with the published key inline:"
echo "  minisign -V -P $pubkey -m SHA256SUMS.txt"
echo "  sha256sum -c SHA256SUMS.txt"
