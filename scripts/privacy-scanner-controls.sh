#!/usr/bin/env bash
# privacy-scanner-controls.sh — prove the privacy screens still work.
#
#   scripts/privacy-scanner-controls.sh [--keep]
#
# Three things are being established, and none of them is "the scan passed":
#
#   1. POSITIVE CONTROLS. An actual host path is detected in every spelling a
#      file can carry it: one backslash, two backslashes (a JSON, JavaScript, C
#      or Rust string literal), a forward slash, and JSON's escaped solidus.
#      The two-backslash case is here because it was a real blind spot: the
#      scan passed a file naming this machine three times, and the proof was
#      that those three paths were absent from a scan failing on other files.
#   2. NEGATIVE CONTROLS. Documentation placeholders, prose containing the word
#      "users", bare "/home", and ordinary Windows system paths are not
#      flagged. A screen that cries wolf gets switched off, which is the same
#      as having no screen at all.
#   3. AGREEMENT. The shell and PowerShell implementations return the same
#      verdict on every fixture. Either may be the one a release is screened
#      with, so a gap in one is a gap.
#
# Then the exception mechanism, which is the part worth distrusting:
#
#   4. An exception exempts ONE LINE. Real key material added to an exempted
#      file is still detected.
#   5. A host path added to an exempted file, on another line, is still
#      detected.
#   6. An exception that matches nothing is reported as STALE.
#   7. Every entry in the committed scripts/privacy-exceptions.tsv still
#      resolves against the file it names, AND none of them is reported stale
#      when every named file is scanned together -- a digest can belong to a
#      line that never produces a finding in the category claimed for it, and
#      one entry of a first draft did exactly that.
#
# Fixtures are synthetic, written under .privacy-controls.tmp/ inside the
# repository (both implementations must see the same repository-relative
# path), and removed afterwards unless --keep. No fixture is committed: a file
# containing what these screens look for must not sit in the tree, and this
# script assembles each one at run time from pieces for the same reason.
#
# Exit status: 0 every control behaved as required, 1 at least one did not.

set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd "$root" || exit 2

keep=0
[ "${1:-}" = --keep ] && keep=1

# Literal, relative to the repository root this script just changed into.
dir=.privacy-controls.tmp
rm -rf .privacy-controls.tmp
mkdir -p .privacy-controls.tmp
cleanup() { [ "$keep" = 1 ] || rm -rf .privacy-controls.tmp; }
trap cleanup EXIT

have_ps=0
if command -v powershell >/dev/null 2>&1 && command -v cygpath >/dev/null 2>&1; then have_ps=1; fi

me="$(id -un 2>/dev/null || echo someone)"
BS='\'
FS='/'

pass=0
fail=0
ok()  { pass=$((pass + 1)); printf '  %-6s %-22s %s\n' PASS "$1" "$2"; }
bad() { fail=$((fail + 1)); printf '  %-6s %-22s %s\n' FAIL "$1" "$2"; }

sh_verdict() { # file [exceptions]
    local out
    if [ -n "${2:-}" ]; then
        out="$(bash scripts/check-artifact-privacy.sh --exceptions "$2" "$1" 2>&1)"
    else
        out="$(bash scripts/check-artifact-privacy.sh "$1" 2>&1)"
    fi
    case "$out" in
        LEAKS*) echo LEAKS ;;
        clean*) echo clean ;;
        *) echo "ERROR" ;;
    esac
}
ps_verdict() { # file [exceptions]
    local out w e
    w="$(cygpath -w -- "$root/$1")"
    if [ -n "${2:-}" ]; then
        e="$(cygpath -w -- "$root/$2")"
        out="$(powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-artifact-privacy.ps1 "$w" -Exceptions "$e" 2>&1)"
    else
        out="$(powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-artifact-privacy.ps1 "$w" 2>&1)"
    fi
    out="${out%%$'\n'*}"
    case "$out" in
        LEAKS*) echo LEAKS ;;
        clean*) echo clean ;;
        *) echo "ERROR" ;;
    esac
}

check() { # name expected file
    local name="$1" want="$2" file="$3" got_sh got_ps
    got_sh="$(sh_verdict "$file")"
    if [ "$got_sh" = "$want" ]; then ok "$name sh" "$want"; else bad "$name sh" "wanted $want, got $got_sh"; fi
    if [ "$have_ps" = 1 ]; then
        got_ps="$(ps_verdict "$file")"
        if [ "$got_ps" = "$want" ]; then ok "$name ps" "$want"; else bad "$name ps" "wanted $want, got $got_ps"; fi
        if [ "$got_sh" != "$got_ps" ]; then bad "$name agree" "sh=$got_sh ps=$got_ps"; else ok "$name agree" "both $got_sh"; fi
    fi
}

echo "positive controls — an actual host path, in each spelling a file can carry it"
printf 'const p = "C:%sUsers%salice%sproject";\n' "$BS" "$BS" "$BS" > "$dir/p1-one-backslash.js"
printf 'const p = "C:%s%sUsers%s%salice%s%sproject";\n' "$BS" "$BS" "$BS" "$BS" "$BS" "$BS" > "$dir/p2-two-backslashes.js"
printf '{"p": "C:%sUsers%salice%sproject"}\n' "$FS" "$FS" "$FS" > "$dir/p3-forward-slash.json"
printf '{"p": "C:%s/Users%s/alice%s/project"}\n' "$BS" "$BS" "$BS" > "$dir/p4-escaped-solidus.json"
printf 'let p = "%shome%salice%sproject";\n' "$FS" "$FS" "$FS" > "$dir/p5-posix-home.rs"
printf 'let p = "%sUsers%salice%sproject";\n' "$FS" "$FS" "$FS" > "$dir/p6-macos-home.rs"
printf 'let p = "D:%sUSERS%salice%scache";\n' "$BS" "$BS" "$BS" > "$dir/p7-upper-drive.rs"
printf 'const p = "C:%s%sUsers%s%s%s%s%sproject";\n' "$BS" "$BS" "$BS" "$BS" "$me" "$BS" "$BS" > "$dir/p8-this-account.js"
for c in p1-one-backslash.js p2-two-backslashes.js p3-forward-slash.json \
         p4-escaped-solidus.json p5-posix-home.rs p6-macos-home.rs \
         p7-upper-drive.rs p8-this-account.js; do
    check "${c%%-*}" LEAKS "$dir/$c"
done

echo
echo "negative controls — harmless text that must not be flagged"
printf 'See /home/<user>/ or C:%sUsers%s<name>%s for the config.\n' "$BS" "$BS" "$BS" > "$dir/n1-placeholders.md"
printf 'The Users of this system; see /home and /Users for layout.\n' > "$dir/n2-prose.md"
printf 'let p = "C:%sWindows%sSystem32%sdrivers";\n' "$BS" "$BS" "$BS" > "$dir/n3-system-path.rs"
printf 'let p = "/home/alice";\n' > "$dir/n4-no-trailing-sep.rs"
printf 'https://example.com/users/alice/profile\n' > "$dir/n5-url.md"
printf 'let p = "%sUsers%salice%s";\n' "$BS" "$BS" "$BS" > "$dir/n6-no-drive.rs"
for c in n1-placeholders.md n2-prose.md n3-system-path.rs \
         n4-no-trailing-sep.rs n5-url.md n6-no-drive.rs; do
    check "${c%%-*}" clean "$dir/$c"
done

echo
echo "the exception mechanism — one line, and only that line"
printf 'assert_eq!(strip("C:%s%sUsers%s%salice%s%sx"), "<path>");\n' "$BS" "$BS" "$BS" "$BS" "$BS" "$BS" > "$dir/x-fixture.rs"
d="$(sed -n '1p' "$dir/x-fixture.rs" | tr -d '\r\n' | sha256sum | cut -d' ' -f1)"
{
    printf '%s/x-fixture.rs\tprivacy\tany-home\t%s\tsynthetic sanitizer fixture, control run\n' "$dir" "$d"
    printf '%s/x-fixture.rs\tprivacy\tusername\t%s\tsame line, the username category\n' "$dir" "$d"
} > "$dir/x-exceptions.tsv"

v="$(sh_verdict "$dir/x-fixture.rs")"
if [ "$v" = LEAKS ]; then ok "x1 unexempted" "LEAKS without the exception"; else bad "x1 unexempted" "got $v"; fi
v="$(sh_verdict "$dir/x-fixture.rs" "$dir/x-exceptions.tsv")"
if [ "$v" = clean ]; then ok "x2 exempted" "clean with the exception"; else bad "x2 exempted" "got $v"; fi
if [ "$have_ps" = 1 ]; then
    v="$(ps_verdict "$dir/x-fixture.rs" "$dir/x-exceptions.tsv")"
    if [ "$v" = clean ]; then ok "x2 exempted ps" "clean with the exception"; else bad "x2 exempted ps" "got $v"; fi
fi

cp "$dir/x-fixture.rs" "$dir/x-plus-path.rs"
printf 'let leak = "C:%sUsers%sbob%ssecret";\n' "$BS" "$BS" "$BS" >> "$dir/x-plus-path.rs"
sed 's|x-fixture.rs|x-plus-path.rs|' "$dir/x-exceptions.tsv" > "$dir/x-plus-path.tsv"
v="$(sh_verdict "$dir/x-plus-path.rs" "$dir/x-plus-path.tsv")"
if [ "$v" = LEAKS ]; then ok "x3 second path" "still LEAKS"; else bad "x3 second path" "an exemption spread to another line: got $v"; fi
if [ "$have_ps" = 1 ]; then
    v="$(ps_verdict "$dir/x-plus-path.rs" "$dir/x-plus-path.tsv")"
    if [ "$v" = LEAKS ]; then ok "x3 second path ps" "still LEAKS"; else bad "x3 second path ps" "got $v"; fi
fi

# The armour is assembled from two literals so this script does not itself
# contain the thing it is testing for.
key_begin="-----BEGIN RSA PRIVATE ""KEY-----"
key_end="-----END RSA PRIVATE ""KEY-----"
printf 'const VECTOR: &str = "%s..%s";\n' "$key_begin" "$key_end" > "$dir/x-key-fixture.rs"
kd="$(sed -n '1p' "$dir/x-key-fixture.rs" | tr -d '\r\n' | sha256sum | cut -d' ' -f1)"
printf '%s/x-key-fixture.rs\tprivate-keys\tpem\t%s\tsynthetic detector vector, control run\n' "$dir" "$kd" > "$dir/x-key.tsv"
if bash scripts/check-private-keys.sh --exceptions "$dir/x-key.tsv" "$dir/x-key-fixture.rs" >/dev/null 2>&1; then
    ok "x4 key exempted" "the synthetic vector is exempt"
else
    bad "x4 key exempted" "the reviewed exception did not apply"
fi
{
    cat "$dir/x-key-fixture.rs"
    printf '\n%s\n' "$key_begin"
    printf 'MIIEowIBAAKCAQEAwJjSyntheticNotARealKeyAAAAAAAAAAAAAAAAAAAAAAAAAAAA\n'
    printf 'BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB\n'
    printf '%s\n' "$key_end"
} > "$dir/x-key-plus.rs"
sed 's|x-key-fixture.rs|x-key-plus.rs|' "$dir/x-key.tsv" > "$dir/x-key-plus.tsv"
if bash scripts/check-private-keys.sh --exceptions "$dir/x-key-plus.tsv" "$dir/x-key-plus.rs" >/dev/null 2>&1; then
    bad "x5 real key" "A REAL-SHAPED KEY INSIDE AN EXEMPTED FILE WAS NOT DETECTED"
else
    ok "x5 real key" "still detected inside an exempted file"
fi

printf '%s/x-fixture.rs\tprivacy\tany-home\t%s\tdeliberately wrong digest, control run\n' \
    "$dir" 0000000000000000000000000000000000000000000000000000000000000000 \
    > "$dir/x-stale.tsv"
stale_out="$(bash scripts/check-artifact-privacy.sh --exceptions "$dir/x-stale.tsv" "$dir/n2-prose.md" 2>&1)"
case "$stale_out" in
    *STALE*) ok "x6 stale" "an exception matching nothing is reported" ;;
    *) bad "x6 stale" "a stale exception passed unreported" ;;
esac

echo
echo
echo "the wallet category — binary secrets grep -I cannot see"
# Added 2026-12-18. The historical rescan found eighteen unencrypted wallet.vwlt
# files in the frozen cycle-26 review archive, every one of which PASSED this
# screen, because the only categories were text ones and grep -I will not look
# at a binary file. These controls fix the shape of that miss in place: w1/w2
# must fail, and w3..w7 are the negative controls that stop the new category
# from flagging a wallet that discloses nothing.
w_hdr() { printf '56574c5401000000%s%s0000505f4c56%s%s' "$1" "$2" '0000000000000000' "$3"; }
w_rec() { printf '%02x%s%s%s00000000' "$1" "$(printf '11%.0s' $(seq 32))" \
    "$(printf '22%.0s' $(seq 32))" "$(printf '33%.0s' $(seq 32))"; }
w_mk()  { local n f p; f="$1"; n="$2"; shift 2
          { w_hdr 01 "$n" "$(printf '%02x000000' "$#")"; for k in "$@"; do w_rec "$k"; done
            printf '44%.0s' $(seq 32); } | xxd -r -p > "$dir/$f"; }
w_mk w1-plain-one-secret.vwlt   00 0
w_mk w2-plain-two-secrets.vwlt  00 0 0
w_mk w3-encrypted.vwlt          01 0
w_mk w4-watch-only-pubkey.vwlt  00 1
w_mk w5-watch-only-address.vwlt 00 2
{ printf '56574c5409000000'; printf '00%.0s' $(seq 52); } | xxd -r -p > "$dir/w6-wrong-version.vwlt"
head -c 165 /dev/urandom > "$dir/w7-random-binary.bin"
w_check() { # name expected file [exceptions]
    local out rc
    if [ -n "${4:-}" ]; then out="$(bash scripts/check-private-keys.sh --exceptions "$4" --relative-to "$dir" "$3" 2>&1)"
    else out="$(bash scripts/check-private-keys.sh "$3" 2>&1)"; fi
    rc=$?
    case "$2:$rc" in
        LEAKS:1) case "$out" in wallet*) ok "$1" "flagged as wallet" ;; *) bad "$1" "exit 1 but not a wallet finding" ;; esac ;;
        clean:0) case "$out" in ''|exempt*) ok "$1" "not flagged" ;; *) bad "$1" "exit 0 with output: $out" ;; esac ;;
        *) bad "$1" "wanted $2, exit $rc: $out" ;;
    esac
}
w_check "w1 plain secret"   LEAKS "$dir/w1-plain-one-secret.vwlt"
w_check "w2 two secrets"    LEAKS "$dir/w2-plain-two-secrets.vwlt"
w_check "w3 encrypted"      clean "$dir/w3-encrypted.vwlt"
w_check "w4 watch pubkey"   clean "$dir/w4-watch-only-pubkey.vwlt"
w_check "w5 watch address"  clean "$dir/w5-watch-only-address.vwlt"
w_check "w6 wrong version"  clean "$dir/w6-wrong-version.vwlt"
w_check "w7 random binary"  clean "$dir/w7-random-binary.bin"
# w8: the exception is keyed by the file's own content digest, so it covers that
# one wallet and no other. Exempting w1 must leave w2 failing.
printf 'w1-plain-one-secret.vwlt\tprivate-keys\twallet\t%s\tsynthetic control fixture\n' \
    "$(sha256sum -b "$dir/w1-plain-one-secret.vwlt" | cut -d' ' -f1)" > "$dir/w-exc.tsv"
w_check "w8 exempted"       clean "$dir/w1-plain-one-secret.vwlt" "$dir/w-exc.tsv"
w_check "w9 not exempted"   LEAKS "$dir/w2-plain-two-secrets.vwlt" "$dir/w-exc.tsv"
echo "the committed exception list — every entry still resolves"
E=scripts/privacy-exceptions.tsv
if [ ! -r "$E" ]; then
    bad "x7 committed" "no $E"
else
    while IFS=$'\t' read -r e_path e_check e_cat e_digest e_reason; do
        case "${e_path:-}" in '' | '#'*) continue ;; esac
        if [ ! -f "$e_path" ]; then
            bad "x7 $e_cat" "names a file that is gone: $e_path"
            continue
        fi
        hit=0
        while IFS= read -r l || [ -n "$l" ]; do
            dd="$(printf '%s' "$l" | tr -d '\r' | sha256sum | cut -d' ' -f1)"
            if [ "$dd" = "$e_digest" ]; then hit=1; break; fi
        done <"$e_path"
        if [ "$hit" = 1 ]; then
            ok "x7 $e_cat" "resolves in $e_path"
        else
            bad "x7 $e_cat" "no line of $e_path carries that digest"
        fi
    done <"$E"

    # x7 only proves the digest belongs to SOME line of the file. It does not
    # prove the line actually produces a finding in the category claimed, and a
    # first draft of this list carried an entry for a line that never matched
    # anything -- written from a guess about the category rather than from a
    # reading of the output. The STALE report is what catches that, so require
    # it to be silent when every named file is scanned together.
    pf="$(LC_ALL=C awk -F'\t' '!/^#/ && NF >= 5 && $2 == "privacy" { print $1 }' "$E" | sort -u)"
    kf="$(LC_ALL=C awk -F'\t' '!/^#/ && NF >= 5 && $2 == "private-keys" { print $1 }' "$E" | sort -u)"
    if [ -n "$pf" ]; then
        # shellcheck disable=SC2086
        o="$(bash scripts/check-artifact-privacy.sh --exceptions "$E" $pf 2>&1)"
        case "$o" in
            *STALE*) bad "x8 privacy" "an entry matched nothing: $(printf '%s' "$o" | grep -A9 STALE | tail -n +2 | head -3 | tr '\n' ' ')" ;;
            *) ok "x8 privacy" "no entry matched nothing" ;;
        esac
    fi
    if [ -n "$kf" ]; then
        # shellcheck disable=SC2086
        o="$(bash scripts/check-private-keys.sh --exceptions "$E" $kf 2>&1)"
        case "$o" in
            *STALE*) bad "x8 private-keys" "an entry matched nothing" ;;
            *) ok "x8 private-keys" "no entry matched nothing" ;;
        esac
    fi
fi

echo
if [ "$have_ps" = 1 ]; then
    echo "controls: $pass passed, $fail failed"
else
    echo "controls: $pass passed, $fail failed  (PowerShell not available: shell half only)"
fi
[ "$fail" = 0 ] || echo "A FAILED CONTROL MEANS THE SCREEN IS NOT DOING WHAT ITS OUTPUT CLAIMS."
exit $(( fail > 0 ))
