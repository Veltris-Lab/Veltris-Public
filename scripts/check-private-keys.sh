#!/usr/bin/env bash
# check-private-keys.sh — refuse files that carry private-key material.
#
#   scripts/check-private-keys.sh [--exceptions FILE] [--relative-to DIR]
#                                 [--show] [--names] FILE...
#
# Judges each file by its contents, never its name, so a renamed key is still
# found. Three kinds of material:
#
#   pem      PEM-armoured private keys: PKCS#1, PKCS#8 (plain and encrypted),
#            EC, OpenSSH and OpenPGP private-key blocks. All of them carry the
#            words "PRIVATE KEY" on their BEGIN line.
#   wallet   a Veltris wallet store ("VWLT", src/econ_wallet_store.rs) that holds
#            secret keys in the clear: version 1 with the encryption flag clear
#            and at least one `kind 0` record. This one is BINARY, and until
#            2026-12-18 it was therefore skipped -- see the note below.
#   signing  a minisign or signify secret-key file. Every variant starts with
#            an untrusted-comment line that ends "secret key": minisign's
#            plain and password-encrypted keys, and signify's "<name> secret
#            key". Public keys ("... public key") and detached signatures are
#            public material and pass: a minisign signature's comment begins
#            "signature from", and a signify signature's "verify with".
#
# Binary files are skipped BY THE TEXT CATEGORIES (grep -I), and release
# binaries are scanned by check-artifact-privacy.sh. That used to be the whole
# story, and it was wrong: "a key file is text" is false for this project own
# wallet format. Eighteen unencrypted wallet.vwlt files in the cycle-26 review
# archive passed this screen because grep -I would not look at them. The wallet
# category below reads the format directly and is not subject to grep -I.
# Findings name the file and the category, never the matched text.
#
# EXCEPTIONS. A test that proves this very detector works has to contain the
# thing it detects. --exceptions names a file of reviewed exceptions, one per
# line, tab-separated:
#
#       <path> TAB private-keys TAB <category> TAB <sha256> TAB <reason>
#
# where <sha256> is the digest of the exact matched LINE, with its trailing
# newline and any carriage return removed, and <path> is the file's path
# relative to the repository root (or to --relative-to, which names an exported
# tree instead), with forward slashes. An exception therefore
# exempts one known line of synthetic fixture content and nothing else: real
# key material added to the same file sits on its own lines, digests
# differently, and still fails the scan. No directory, file extension or whole
# file is ever exempt. Entries that match nothing are reported as stale.
#
# --show prints the digest of each unexempted match, which is what a reviewer
# needs in order to write an exception deliberately. It prints no key material.
#
# --names ADDS A SCREEN BY FILE NAME, and nothing about the content categories
# changes: a key renamed to anything at all is still caught by them, as it must
# be. This catches the converse, which nothing here could. The content
# categories above are text (grep -I skips binaries) plus the one binary format
# this project defines, so a DER or PKCS#12 container -- .p12, .pfx, .jks,
# .keystore -- carries no marker any of them read and passes. Measured
# 2026-12-30: a .p12 in a release directory was signed and published by
# scripts/sign-release.sh at `8073607`, exit 0, while scripts/sign-release.ps1
# had refused the same directory by name since 2026-12-27.
#
# OFF BY DEFAULT, deliberately. This script is also the repository-wide scan,
# where a name-based refusal would be a different and broader policy than the
# one that has been reviewed. The callers that distribute bytes -- the release
# signer and both packagers -- pass it; the repository scan does not. A name is
# never a reason to EXEMPT anything, only ever an additional reason to refuse.
#
# Exit status: 0 no file carries unexempted private-key material; 1 at least
# one does; 2 usage error.
set -uo pipefail

show=0
names=0
exceptions_file=""
rel_root=""
files=()
while [ $# -gt 0 ]; do
    case "$1" in
        --show) show=1 ;;
        --names) names=1 ;;
        --relative-to)
            [ $# -ge 2 ] || { echo "--relative-to needs a directory" >&2; exit 2; }
            rel_root="$2"
            shift
            ;;
        --exceptions)
            [ $# -ge 2 ] || { echo "--exceptions needs a file" >&2; exit 2; }
            exceptions_file="$2"
            shift
            ;;
        -h | --help)
            sed -n '2,43p' "$0" | sed 's/^# \{0,1\}//'
            exit 2
            ;;
        -*) echo "unknown option: $1" >&2; exit 2 ;;
        *) files+=("$1") ;;
    esac
    shift
done
[ ${#files[@]} -gt 0 ] || { echo "usage: scripts/check-private-keys.sh [--exceptions FILE] [--relative-to DIR] [--show] [--names] FILE..." >&2; exit 2; }

# The twelve patterns scripts/sign-release.ps1's Test-KeyFileName uses, so the
# two platforms refuse the same names. Only consulted with --names. Nothing in a
# release bundle legitimately bears one of these.
name_patterns=('*.key' '*.pem' '*.p12' '*.pfx' '*.jks' '*.keystore'
               '*.vwlt' '*.wallet' 'id_rsa*' 'id_dsa*' 'id_ecdsa*' 'id_ed25519*')
key_named_like() { # file -> prints the pattern it matched, exit 0; else exit 1
    local base="${1##*/}" pat
    for pat in "${name_patterns[@]}"; do
        # shellcheck disable=SC2254  # $pat is a glob on purpose
        case "$base" in
            $pat) printf '%s\n' "$pat"; return 0 ;;
        esac
    done
    return 1
}

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
if [ -n "$rel_root" ]; then
    rel_root="$(cd "$rel_root" 2>/dev/null && pwd -P)" || { echo "--relative-to: no such directory" >&2; exit 2; }
else
    rel_root="$root"
fi

# Written so that this script does not match itself.
pem='BEGIN [A-Z ]*PRIVATE [K]EY'
signing='^untrusted comment: .*[s]ecret key[[:space:]]*$'
signature='^untrusted comment: [s]ignature from '

declare -A exempt=()
declare -A exempt_hit=()
# judge() runs in a command substitution, so it cannot write the parent shell's
# array. It appends the keys it honoured here instead.
hitfile="$(mktemp)"
trap 'rm -f "$hitfile"' EXIT
if [ -n "$exceptions_file" ]; then
    [ -r "$exceptions_file" ] || { echo "cannot read $exceptions_file" >&2; exit 2; }
    while IFS=$'\t' read -r e_path e_check e_cat e_digest e_reason || [ -n "${e_path:-}" ]; do
        case "${e_path:-}" in '' | '#'*) continue ;; esac
        [ "${e_check:-}" = private-keys ] || continue
        if [ -z "${e_digest:-}" ] || [ -z "${e_reason:-}" ]; then
            echo "exception for $e_path has no digest or no reason" >&2
            exit 2
        fi
        exempt["$e_path|$e_cat|$e_digest"]=1
    done <"$exceptions_file"
fi


# A Veltris wallet store (src/econ_wallet_store.rs) that holds secret keys in
# the clear. BINARY, so grep -I skipped it and every wallet file in the
# historical review packages passed this screen -- 18 of them in the cycle-26
# archive alone. Judged by content: magic, version and the encryption flag,
# then the key records are walked and only `kind 0` (secret) is counted.
#   > 0   plaintext secret key material
#     0   a VWLT store with nothing secret in the clear: either encrypted
#         (flags bit 0) or watch-only (kinds 1 and 2 carry no secret)
#    -1   not a VWLT store at all
# Reads no secret byte: only the magic, the version, the flag and each
# record's one-byte kind.
vwlt_secrets() { # file
    local f="$1" sz ver flags kc off i kind lab n=0
    sz=$(stat -c%s "$f" 2>/dev/null || echo 0)
    [ "$sz" -ge 60 ] || { printf -- '-1'; return; }
    [ "$(head -c4 "$f" | od -An -tx1 | tr -d ' \n')" = "56574c54" ] || { printf -- '-1'; return; }
    ver=$(dd if="$f" bs=1 skip=4 count=4 2>/dev/null | od -An -tu4 | tr -d ' ')
    [ "$ver" = 1 ] || { printf -- '-1'; return; }
    flags=$(dd if="$f" bs=1 skip=9 count=1 2>/dev/null | od -An -tu1 | tr -d ' ')
    [ $((flags & 1)) -eq 0 ] || { printf '0'; return; }   # encrypted: the payload is sealed
    kc=$(dd if="$f" bs=1 skip=24 count=4 2>/dev/null | od -An -tu4 | tr -d ' ')
    off=28
    for ((i = 0; i < kc; i++)); do
        [ $((off + 101)) -le "$sz" ] || break            # truncated or not what it claims
        kind=$(dd if="$f" bs=1 skip="$off" count=1 2>/dev/null | od -An -tu1 | tr -d ' ')
        [ "$kind" = 0 ] && n=$((n + 1))
        lab=$(dd if="$f" bs=1 skip=$((off + 97)) count=4 2>/dev/null | od -An -tu4 | tr -d ' ')
        off=$((off + 101 + lab))
    done
    printf '%s' "$n"
}

# A BINARY private-key container, judged BY ITS BYTES.
#
# WHY THIS EXISTS, and it is not the reason --names exists. The owner asked, on
# 2026-12-30, whether the negative control `container-bytes-under-a-neutral-name
# -- signed` had used genuine key material or synthetic bytes. It used
# `head -c 512 /dev/urandom`. So that control established that the name screen
# fires and that THE SAME random bytes pass under a neutral name -- it did NOT
# establish anything about a real container, and the honest answer, measured the
# same day with openssl-generated material, was worse than the record said:
#
#   notes.bin        a genuine PKCS#12 holding a real private key, renamed:
#                    exit 0 from BOTH screens. Signed and published.
#   real-pkcs8.der   a genuine encrypted PKCS#8 private key, under its OWN
#                    ordinary extension: exit 0. `.der` is not in the name list.
#
# A name screen cannot fix either: renaming defeats it by definition. Only
# content can, so this reads the bytes. It is NOT an ASN.1 parser and does not
# claim to recognise every encoding -- it recognises the encodings openssl and
# keytool actually emit, which is what a leaked container is.
#
# WHAT IT MUST NOT DO is refuse public material. A certificate and an SPKI
# public key are also DER SEQUENCEs, and they carry rsaEncryption
# (2A864886F70D010101) -- which is deliberately NOT in the list below. Verified
# against a real certificate and a real public key, both of which stay clean.
#
# Reads at most the first 8 KiB, and no secret byte is printed: the finding
# names the file and the format, never the contents.
der_key_container() { # file -> prints the format, exit 0; else exit 1
    local f="$1" hex body
    hex=$(LC_ALL=C od -An -tx1 -N 8192 -- "$f" 2>/dev/null | tr -d ' \n' |
          tr 'abcdef' 'ABCDEF')
    [ -n "$hex" ] || return 1

    case "$hex" in
        FEEDFEED*) printf 'a Java keystore (JKS)'; return 0 ;;
        CECECECE*) printf 'a Java keystore (JCEKS)'; return 0 ;;
    esac

    # Everything below is DER, so it opens with a SEQUENCE or it is not ours.
    case "$hex" in 30*) ;; *) return 1 ;; esac

    # An encryption algorithm from the PKCS#5 / PKCS#12 family. No certificate
    # and no public key carries one.
    case "$hex" in
        *2A864886F70D01050D*|*2A864886F70D010C01*|*2A864886F70D010503*)
            printf 'an encrypted private-key container (PKCS#5/PKCS#12)'; return 0 ;;
    esac

    # Strip the SEQUENCE header: 0x30, then a short length or 0x8N and N bytes.
    case "$hex" in
        3081*) body="${hex:6}"  ;;
        3082*) body="${hex:8}"  ;;
        3083*) body="${hex:10}" ;;
        3084*) body="${hex:12}" ;;
        *)     body="${hex:4}"  ;;
    esac

    case "$body" in
        020103*2A864886F70D010701*)        printf 'a PKCS#12 container' ; return 0 ;;
        020100300D06092A864886F70D010101*) printf 'a PKCS#8 private key'; return 0 ;;
        0201000282*)   printf 'a PKCS#1 RSA private key'            ; return 0 ;;
        02010104*)     printf 'a SEC1 elliptic-curve private key'   ; return 0 ;;
    esac
    return 1
}

line_digest() { printf '%s' "${1%$'\r'}" | sha256sum | cut -d' ' -f1; }

# Count the matches of one category that no reviewed exception covers.
# Prints "<unexempted> <exempted>".
judge() { # file category pattern
    local f="$1" cat="$2" pat="$3" rel abs l d bad=0 ok=0
    abs="$(cd "$(dirname "$f")" && pwd -P)/$(basename "$f")"
    rel="${abs#"$rel_root"/}"
    while IFS= read -r l; do
        d="$(line_digest "$l")"
        if [ -n "${exempt["$rel|$cat|$d"]:-}" ]; then
            ok=$((ok + 1))
            printf '%s\n' "$rel|$cat|$d" >>"$hitfile"
        else
            bad=$((bad + 1))
            [ "$show" = 1 ] && printf '          %-8s %s %s\n' "$cat" "$rel" "$d" >&2
        fi
    done < <(LC_ALL=C grep -I -E -e "$pat" -- "$f" 2>/dev/null || true)
    printf '%s %s' "$bad" "$ok"
}

found=0
for f in "${files[@]}"; do
    [ -f "$f" ] || { echo "error: not a file: $f" >&2; exit 2; }
    # UNREADABLE IS NOT CLEAN. grep exits 2 and prints to stderr when it cannot
    # open a file, and `if grep -q ...` reads any non-zero as "no match" -- so a
    # file nobody could screen produced a pass, and a release carrying it would
    # have been signed. A verdict nobody could reach must never read as one.
    # The PowerShell screen had the same fault and it was fixed on 2026-12-27.
    [ -r "$f" ] ||
        { echo "error: cannot be read, so it was never screened: $f" >&2; exit 2; }
    # BY NAME, ADDITIONALLY, and never instead: the content categories below run
    # on this file whatever the name screen says, so both reasons are reported
    # and a renamed key is still caught by content. No exception mechanism
    # applies to a name -- a name is only ever a reason to refuse.
    if [ "$names" = 1 ] && name_pat="$(key_named_like "$f")"; then
        printf 'name      %s  (named like private-key material: %s)\n' "$f" "$name_pat"
        found=1
    fi
    # BY BYTES, ADDITIONALLY, and always -- not behind --names and not in the
    # elif chain below. A container can be both named and shaped like a key, and
    # both reasons belong in the record. This is the category that catches a
    # RENAMED container, which no name screen can.
    if der_fmt="$(der_key_container "$f")"; then
        printf 'der       %s  (%s)\n' "$f" "$der_fmt"
        found=1
    fi
    if LC_ALL=C grep -q -I -E -e "$pem" -- "$f"; then
        read -r bad ok <<<"$(judge "$f" pem "$pem")"
        if [ "$bad" -gt 0 ]; then
            printf 'pem       %s\n' "$f"
            found=1
        elif [ "$ok" -gt 0 ]; then
            printf 'exempt    %s  (%s reviewed pem exception(s))\n' "$f" "$ok"
        fi
    elif [ "$(vwlt_secrets "$f")" -gt 0 ]; then
        # A binary finding has no matched line, so the exception is keyed by the
        # file's own content digest: one exact wallet file and nothing else. A
        # different wallet, or a changed one, digests differently and still fails.
        abs="$(cd "$(dirname "$f")" && pwd -P)/$(basename "$f")"
        rel="${abs#"$rel_root"/}"
        d="$(sha256sum -b "$f" | cut -d' ' -f1)"
        if [ -n "${exempt["$rel|wallet|$d"]:-}" ]; then
            printf 'exempt    %s  (1 reviewed wallet exception)\n' "$f"
            printf '%s\n' "$rel|wallet|$d" >>"$hitfile"
        else
            printf 'wallet    %s  (%s plaintext secret key record(s))\n' "$f" "$(vwlt_secrets "$f")"
            [ "$show" = 1 ] && printf '          %-8s %s %s\n' wallet "$rel" "$d" >&2
            found=1
        fi
    elif LC_ALL=C grep -I -E -e "$signing" -- "$f" | LC_ALL=C grep -q -v -E -e "$signature"; then
        read -r bad ok <<<"$(judge "$f" signing "$signing")"
        if [ "$bad" -gt 0 ]; then
            printf 'signing   %s\n' "$f"
            found=1
        elif [ "$ok" -gt 0 ]; then
            printf 'exempt    %s  (%s reviewed signing exception(s))\n' "$f" "$ok"
        fi
    fi
done

while IFS= read -r k; do
    [ -n "$k" ] && exempt_hit["$k"]=1
done <"$hitfile"

stale=0
for k in "${!exempt[@]}"; do
    [ -n "${exempt_hit[$k]:-}" ] && continue
    [ "$stale" = 0 ] && echo "STALE exception(s) — listed but matched nothing in the files scanned:" >&2
    stale=$((stale + 1))
    echo "  ${k%%|*}  ${k#*|}" >&2
done

exit "$found"
