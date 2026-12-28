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
skipped=0
ok()  { pass=$((pass + 1)); printf '  %-6s %-22s %s\n' PASS "$1" "$2"; }
bad() { fail=$((fail + 1)); printf '  %-6s %-22s %s\n' FAIL "$1" "$2"; }
# A control that could not run is NOT a control that passed. It is counted
# separately and named in the tally, so a reader can never mistake a property
# this host cannot reach for one it demonstrated.
skip() { skipped=$((skipped + 1)); printf '  %-6s %-22s %s\n' SKIP "$1" "$2"; }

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
    # SC2034: e_check and e_reason are read and not used, on purpose. They name
    # the committed file's columns so the destructuring documents its format,
    # and dropping them to `_` would leave the reader counting fields to see
    # which column e_digest is. Acknowledged, not silenced file-wide.
    # shellcheck disable=SC2034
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
    # UNDER A DETERMINISTIC SYNTHETIC IDENTITY, not this machine's.
    #
    # Some needles are built from the running account, so whether a reviewed
    # exception matches anything depends on who is running. The committed entry
    # for src/anonymous_admission/transport.rs is one: it exempts a line
    # containing `user@`, which the username needle `<account>@` matches only
    # when the account is called "user" -- true on the machine the list was
    # curated on and false on a GitHub runner, where this control reported the
    # entry STALE and failed on both platforms on 2026-12-27. The entry was
    # correct; the control was asserting something about the environment.
    #
    # So the exception list is assessed against a fixed identity that
    # reproduces the needles it was written against. This changes the CONTROLS
    # only: scripts/check-artifact-privacy.sh still derives its needles from the
    # real environment everywhere a real artifact is screened, which is the
    # point of deriving them at all. The account name is not recorded here --
    # only the identity the fixtures need.
    # Assembled, never written out: a literal `USER=<name>` in this file is
    # itself one of the labelled forms the username screen looks for, so
    # spelling it here would make this script fail the screen it is testing on
    # any machine whose account carries that name. Same reason the fixtures
    # below are built from pieces.
    fx=user
    syn_env() { USER="$fx" LOGNAME="$fx" USERNAME="$fx" "$@"; }
    if [ -n "$pf" ]; then
        # shellcheck disable=SC2086
        o="$(syn_env bash scripts/check-artifact-privacy.sh --exceptions "$E" $pf 2>&1)"
        case "$o" in
            *STALE*) bad "x8 privacy" "an entry matched nothing: $(printf '%s' "$o" | grep -A9 STALE | tail -n +2 | head -3 | tr '\n' ' ')" ;;
            *) ok "x8 privacy" "no entry matched nothing, under the fixture identity" ;;
        esac
        # AND the same list must still be assessed on the real account, where a
        # stale entry is information rather than a failure: an entry that
        # matches nothing here may simply not apply to this environment.
        # shellcheck disable=SC2086
        o2="$(bash scripts/check-artifact-privacy.sh --exceptions "$E" $pf 2>&1)"
        case "$o2" in
            *STALE*) ok "x8 privacy env" "on this account some entries do not apply (reported, not fatal)" ;;
            *) ok "x8 privacy env" "every entry applies on this account too" ;;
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

# ---- 9 the account name is matched in context, never bare -------------------
#
# Every case below runs under a DETERMINISTIC SYNTHETIC ACCOUNT NAME, so what
# they assert does not depend on who is running them -- and the name chosen is
# one that is also an ordinary English word, because that is the case that
# broke. On 2026-12-27 a bare case-folded needle for the account name made the
# Linux packaging job refuse its own correct bundle over a sentence of this
# screen's own documentation, while the real disclosures below are the ones it
# exists to catch. Both must hold at once: prose clean, disclosure refused.
syn() { USER="$1" LOGNAME="$1" USERNAME="$1" "${@:2}"; }

# THE SYNTHETIC ACCOUNT NAME, and every fixture below, is ASSEMBLED rather than
# written out. A literal "/home/<name>/" or "C:\Users\<name>\" in this file is
# exactly what the any-home pattern matches, and a literal "user:<name>" is one
# of the labelled username forms, so spelling any of them here would make this
# script fail the screens it exists to test -- on a runner for the first, on the
# curating machine for the second. The existing controls assemble their paths
# from $BS and $FS for the same reason; this follows them.
who=runner
H="${FS}home${FS}${who}${FS}"
U="C:${BS}Users${BS}${who}${BS}"
UU="C:${BS}${BS}Users${BS}${BS}${who}${BS}${BS}"

ctx_case() { # id expected text
    local id="$1" want="$2" text="$3" f="$dir/ctx-$1.txt" got p w
    printf '%s\n' "$text" >"$f"
    got="$(syn "$who" bash scripts/check-artifact-privacy.sh "$f" 2>&1)"
    case "$got" in LEAKS*) got=LEAKS ;; clean*) got=clean ;; *) got=ERROR ;; esac
    if [ "$got" = "$want" ]; then ok "x9 $id" "$want, as required"
    else bad "x9 $id" "expected $want, got $got"; fi
    if [ "$have_ps" = 1 ]; then
        w="$(cygpath -w -- "$root/$f")"
        p="$(syn "$who" powershell -NoProfile -ExecutionPolicy Bypass \
             -File scripts/check-artifact-privacy.ps1 "$w" 2>&1)"
        p="${p%%$'\n'*}"
        case "$p" in LEAKS*) p=LEAKS ;; clean*) p=clean ;; *) p=ERROR ;; esac
        if [ "$p" = "$got" ]; then ok "x9 $id agree" "both say $got"
        else bad "x9 $id agree" "shell $got, PowerShell $p"; fi
    fi
    rm -f "$f"
}

# NEGATIVE: the same name as an ordinary word, which is not a disclosure.
ctx_case prose       clean "a CI ${who} path is not personal, whoever it belongs to"
ctx_case prose-twice clean "the ${who} account is not a person; a ${who} is a machine"
# POSITIVE: every form that really does name an account.
ctx_case path-home  LEAKS "${H}work${FS}veltris"
ctx_case path-part  LEAKS "the binary lives in ${FS}opt${FS}${who}${FS}bin"
ctx_case tilde      LEAKS "cache at ~${who}${FS}.cargo"
ctx_case labelled   LEAKS "owner: ${who}"
ctx_case label-eq   LEAKS "USERNAME=${who}"
ctx_case at-form    LEAKS "built by ${who}@fv-az123-456"
ctx_case windows    LEAKS "${U}AppData${BS}Local"
ctx_case json-esc   LEAKS "{\"cargo\":\"${UU}.cargo\"}"

# THE EXACT FILE THAT FAILED, as the account that failed it. Not a fixture:
# the committed document whose own explanation of the any-home category
# contains the word, scanned under the account name that made it a needle.
rb=docs/release/Reproducible-Builds.md
if [ -f "$rb" ]; then
    got="$(syn "$who" bash scripts/check-artifact-privacy.sh "$rb" 2>&1)"
    case "$got" in
        clean*) ok "x9 own docs" "this screen no longer refuses its own documentation" ;;
        *) bad "x9 own docs" "$rb is still refused under an account named 'runner'" ;;
    esac
fi

echo "an unreadable file is never a clean verdict"
# Both screens end every grep in `|| true`, or read any non-zero as "no match",
# so a file that cannot be opened yielded no findings and was reported clean --
# a verdict nobody could reach, reading as a pass. Fixed 2026-12-27 in
# check-artifact-privacy.sh and check-private-keys.sh; this is what holds it.
unread="$dir/x-unreadable.txt"
printf 'nothing to find here\n' >"$unread"
chmod 000 "$unread" 2>/dev/null || true
if [ -r "$unread" ]; then
    # Windows, and root on Linux: the mode does not actually deny the read, so
    # the property cannot be reached on this host. Not a pass.
    skip "x10 unreadable" "this host still permits the read; the property is untestable here"
else
    for s in check-artifact-privacy check-private-keys; do
        out="$(bash "scripts/$s.sh" "$unread" 2>&1)"
        rc=$?
        if [ "$rc" -eq 0 ]; then
            bad "x10 $s" "exited 0 for a file it could not read"
        elif printf '%s' "$out" | grep -q 'never screened'; then
            ok "x10 $s" "refused, and it says it was never screened"
        else
            bad "x10 $s" "refused for some other reason (exit $rc): $out"
        fi
    done
fi
chmod 644 "$unread" 2>/dev/null || true
rm -f "$unread"

# x10 ps1 -- THE SAME PROPERTY, FOR THE SCREEN THE WINDOWS BUNDLE ACTUALLY USES.
#
# x10 above loops over the two shell screens and stopped there, so a property
# named for screens in general held for the two that do not run on Windows. It
# needs its own denial, because the one above is `chmod 000` and WINDOWS IGNORES
# IT: on this workstation bash's own `[ -r ]` still reports the file readable
# after chmod, so the gate above skips and nothing here would ever have fired.
# An ACL deny is what Windows honours.
#
# Note MSYS_NO_PATHCONV. Git Bash rewrites an argument beginning with a slash
# into a path, so a bare `/deny` reaches icacls as "C:/Program Files/Git/deny"
# and it exits 87. That is what defeated the first attempt at this control, and
# it reported "deny FAILED" as though the account lacked the right to set it.
if [ "$have_ps" = 1 ]; then
    mkdir -p "$dir"
    psunread="$dir/x-unreadable-ps.txt"
    printf 'nothing to find here\n' >"$psunread"
    psunread_w="$(cygpath -w -- "$root/$psunread")"
    who="$(powershell -NoProfile -Command \
           '[System.Security.Principal.WindowsIdentity]::GetCurrent().Name' 2>/dev/null |
           tr -d '\r')"
    denied=0
    if [ -n "$who" ] &&
       MSYS_NO_PATHCONV=1 icacls "$psunread_w" /deny "$who:(R)" >/dev/null 2>&1; then
        # The deny is only believed if the read really fails. An elevated
        # account, or a host that ignores the ACE, must SKIP rather than have
        # its clean verdict read as a failure.
        probe="$(powershell -NoProfile -Command \
                 "try { [System.IO.File]::ReadAllBytes('$psunread_w') | Out-Null; 'READABLE' }
                  catch { 'DENIED' }" 2>/dev/null | tr -d '\r')"
        [ "$probe" = DENIED ] && denied=1
    fi
    if [ "$denied" = 1 ]; then
        out="$(powershell -NoProfile -ExecutionPolicy Bypass \
               -File scripts/check-artifact-privacy.ps1 "$psunread_w" 2>&1)"
        rc=$?
        if [ "$rc" -eq 0 ]; then
            bad 'x10 ps1' 'exited 0 for a file it could not read'
        elif printf '%s' "$out" | grep -q 'never screened'; then
            ok 'x10 ps1' 'refused, and it says it was never screened'
        else
            bad 'x10 ps1' "refused for some other reason (exit $rc): $out"
        fi
    else
        skip 'x10 ps1' 'the read could not be denied on this host; untestable here'
    fi
    MSYS_NO_PATHCONV=1 icacls "$psunread_w" /remove:d "$who" >/dev/null 2>&1 || true
    rm -f "$psunread"
else
    skip 'x10 ps1' 'no PowerShell on this host'
fi

# x11 -- A NEEDLE THE SCREEN CANNOT CANONICALISE IS STILL A NEEDLE.
#
# `Test-Path` THROWS on an access-denied path rather than returning false, so
# the PowerShell screen died outright in run 52197781521: the packager runs
# under an isolated non-elevated account and CARGO_HOME, inherited from the
# job, points into another account's profile. Two things must now hold, and
# the second is the one that matters: the screen must survive it, AND it must
# still look for the path it could not resolve. Dropping a needle it cannot
# canonicalise would make the screen weakest under the least privilege, which
# is the configuration this project deliberately uses.
if [ "$have_ps" = 1 ]; then
    mkdir -p "$dir"
    x11="$dir/x11-cargo.txt"
    # A path that cannot be resolved, carrying no real identity of any kind.
    fake='C:\veltris-x11-not-a-real-cargo-home'
    printf 'build cache lived at %s during this build\n' "$fake" >"$x11"
    x11w="$(cygpath -w -- "$root/$x11")"
    x11out="$(CARGO_HOME="$fake" powershell -NoProfile -ExecutionPolicy Bypass \
              -File scripts/check-artifact-privacy.ps1 "$x11w" 2>&1)"
    x11rc=$?
    if [ "$x11rc" -eq 0 ]; then
        bad 'x11 unresolved needle' "the screen passed a file naming its own CARGO_HOME: $x11out"
    elif printf '%s' "$x11out" | grep -q 'cargo-home'; then
        ok 'x11 unresolved needle' 'an unresolvable CARGO_HOME is still screened for, by category'
    else
        bad 'x11 unresolved needle' "refused, but not as cargo-home (exit $x11rc): $x11out"
    fi

    # And the access-denied case itself, where this began. The control builds
    # the denial rather than hunting for a system directory that happens to
    # have one, because which directories deny which account varies by host --
    # three candidates were tried on the development workstation and none of
    # them threw. If the account cannot deny itself access, the property is
    # SKIPPED and says so: the direct validator for this case is the packaging
    # job, where an isolated account really does meet an unreadable CARGO_HOME.
    denied_dir="$dir/x11-denied"
    mkdir -p "$denied_dir"
    denied_w="$(cygpath -w -- "$root/$denied_dir")"
    who="$(powershell -NoProfile -Command \
           '[System.Security.Principal.WindowsIdentity]::GetCurrent().Name' 2>/dev/null |
           tr -d '\r')"
    # MSYS_NO_PATHCONV, for the reason given at x10 ps1: Git Bash turns a bare
    # /deny into C:/Program Files/Git/deny and icacls exits 87. Without it this
    # control reported that the account was not allowed to set the ACE, which
    # was never true -- the argument never arrived.
    denied_ok=0
    if [ -n "$who" ] &&
       MSYS_NO_PATHCONV=1 icacls "$denied_w" /deny "$who:(RX)" >/dev/null 2>&1; then
        denied_ok=1
    fi
    if [ "$denied_ok" = 1 ]; then
        # THE FIXTURE MUST CARRY THE DENIED PATH, not the unresolvable one from
        # part 1. The first draft of this control screened part 1's fixture
        # while pointing CARGO_HOME at the denied directory, so there was no
        # needle in the file to find and the clean verdict it got back was
        # correct -- the control was asking about a path the artifact never
        # named. It reported that as the screen dropping a needle.
        denied_home="$denied_w\\sub"
        x11d="$dir/x11-denied-cargo.txt"
        printf 'build cache lived at %s during this build\n' "$denied_home" >"$x11d"
        x11dw="$(cygpath -w -- "$root/$x11d")"
        probe="$(CARGO_HOME="$denied_home" powershell -NoProfile -ExecutionPolicy Bypass \
                 -File scripts/check-artifact-privacy.ps1 "$x11dw" 2>&1)"
        if printf '%s' "$probe" | grep -q 'Access to the path'; then
            bad 'x11 access denied' "the screen still dies on an unreadable path: $probe"
        elif printf '%s' "$probe" | grep -q 'cargo-home'; then
            ok 'x11 access denied' 'a path it may not read is screened literally, not fatally'
        else
            bad 'x11 access denied' "the screen neither died nor kept the needle: $probe"
        fi
        rm -f "$x11d"
        MSYS_NO_PATHCONV=1 icacls "$denied_w" /remove:d "$who" >/dev/null 2>&1 || true
    else
        skip 'x11 access denied' 'this host would not let the control deny itself access'
    fi
    rm -rf "$denied_dir"
    rm -f "$x11"
else
    skip 'x11 unresolved needle' 'no PowerShell on this host'
    skip 'x11 access denied' 'no PowerShell on this host'
fi

echo
if [ "$have_ps" = 1 ]; then
    echo "controls: $pass passed, $fail failed, $skipped skipped"
else
    echo "controls: $pass passed, $fail failed, $skipped skipped  (PowerShell not available: shell half only)"
fi
[ "$skipped" = 0 ] ||
    echo "A SKIPPED CONTROL IS NOT A PASSED ONE: the property above was not demonstrated here."
[ "$fail" = 0 ] || echo "A FAILED CONTROL MEANS THE SCREEN IS NOT DOING WHAT ITS OUTPUT CLAIMS."
exit $(( fail > 0 ))
