#!/usr/bin/env bash
# check-release-tooling.sh — check the release scripts where a public source
# snapshot will run them: without git history, and with signing that must fail
# safe.
#
#   scripts/check-release-tooling.sh [--full]
#
#   source     a git-less copy of this tree (tracked and new files, no .git, no
#              target/) reports commit and tree "unknown" and the SAME source
#              fingerprint as this tree; validate-deployment.sh no longer needs
#              git; package-testnet.sh in the copy refuses missing binaries for
#              that reason, never for want of git
#   --full     also builds the release in the copy (scripts/build-release.sh,
#              several minutes), packages it twice with one SOURCE_DATE_EPOCH,
#              and checks the manifest, the UNSIGNED marker and that the two
#              archives are identical
#   signing    scripts/sign-release.sh against a stand-in minisign: refuses
#              without minisign, with a key inside the release or the checkout,
#              with a public key that is a secret key, with artifacts that do
#              not match, when signing or verification fails, and over an
#              existing signature; succeeds otherwise, removes UNSIGNED, and
#              leaves no key material. With a real minisign on PATH, the same
#              end to end with a throwaway key pair made in a temporary
#              directory, never the project's key
#
# Writes only under a temporary directory, removed on exit.
#
# Exit status: 0 every check passed; 1 a check failed; 2 could not run.

set -uo pipefail
export LC_ALL=C

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
full=0
case "${1:-}" in
    --full) full=1 ;;
    "") ;;
    *) sed -n '2,30p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
failed=0
pass() { printf 'PASS  %s\n' "$1"; }
fail() { printf 'FAIL  %s\n' "$1"; failed=1; }
check() { local name="$1"; shift; if "$@"; then pass "$name"; else fail "$name"; fi; }

# ---- source: a git-less copy ------------------------------------------------------
copy="$work/snapshot"
mkdir "$copy"
# Tracked and new files from a git checkout; everything but build output from a
# tree that has no git (the public snapshot runs this check too).
if command -v git >/dev/null && git -C "$root" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    (cd "$root" && git ls-files -co --exclude-standard -z | grep -zv '^target/' |
        tar --null -T - -cf -) | tar -xf - -C "$copy" 2>/dev/null
else
    (cd "$root" && find . -path ./target -prune -o -type f -print0 |
        tar --null -T - -cf -) | tar -xf - -C "$copy" 2>/dev/null
fi
[ -f "$copy/Cargo.toml" ] || { echo "error: could not copy the tree" >&2; exit 2; }

check "the copy has no git metadata" test ! -e "$copy/.git"
here="$("$root/scripts/source-identity.sh" "$root")"
there="$(cd "$work" && "$copy/scripts/source-identity.sh" "$copy")"
check "a git-less tree reports commit unknown" grep -qx 'commit unknown' <<<"$there"
check "a git-less tree reports tree unknown" grep -qx 'tree unknown' <<<"$there"
check "the fingerprint is the same with and without git" \
    test "$(sed -n 's/^source //p' <<<"$here")" = "$(sed -n 's/^source //p' <<<"$there")"
for s in "$copy"/scripts/*.sh "$copy"/deploy/testnet/linux/*.sh; do
    bash -n "$s" || fail "bash -n $(basename "$s")"
done
pass "every shell script parses"
check "validate-deployment.sh needs no git in its preflight" \
    bash -c "! grep -E '^[[:space:]]*(for t in|\\[\\[ \"\\\$MODE\").*\\bgit\\b' '$copy/scripts/validate-deployment.sh'"
check "validate-deployment.sh names a snapshot rather than failing" \
    grep -q 'no git metadata: a source snapshot' "$copy/scripts/validate-deployment.sh"

out="$(cd "$work" && PATH="/usr/bin:/bin" "$copy/scripts/package-testnet.sh" --out-dir "$work/dist0" 2>&1)"
rc=$?
check "package-testnet.sh without binaries stops for that reason (exit 2)" \
    bash -c "[ $rc = 2 ] && grep -q 'build-release.sh first' <<<\"\$1\" && ! grep -qi 'git' <<<\"\$1\"" _ "$out"

if [ "$full" = 1 ]; then
    echo "building the release in the git-less copy (several minutes)"
    if (cd "$copy" && env -u CARGO_TARGET_DIR ./scripts/build-release.sh >"$work/build.log" 2>&1); then
        pass "build-release.sh builds in a git-less tree"
        check "BUILD-COMMIT.txt records the fingerprint" \
            grep -q "^source $(sed -n 's/^source //p' <<<"$there")$" "$copy/target/release/BUILD-COMMIT.txt"
        for n in 1 2; do
            (cd "$copy" && SOURCE_DATE_EPOCH=1800000000 ./scripts/package-testnet.sh \
                --out-dir "$work/dist$n" >"$work/package$n.log" 2>&1) ||
                if grep -q 'dead link' "$work/package$n.log"; then
                    fail "package-testnet.sh run $n: dead links in the bundle's document list (scripts/package-testnet.ps1), not a git problem"
                    grep 'BROKEN' "$work/package$n.log"
                else
                    fail "package-testnet.sh run $n (see below)"
                    tail -20 "$work/package$n.log"
                fi
        done
        a1="$(cat "$work"/dist1/*.tar.gz.sha256 2>/dev/null | cut -d' ' -f1)"
        a2="$(cat "$work"/dist2/*.tar.gz.sha256 2>/dev/null | cut -d' ' -f1)"
        check "two packagings of a git-less tree give one archive" test -n "$a1" -a "$a1" = "$a2"
        m="$(cat "$work"/dist1/veltris-testnet-*/manifest.json 2>/dev/null)"
        check "the manifest says commit unknown" grep -q '"commit": "unknown"' <<<"$m"
        check "the manifest says tree_clean null" grep -q '"tree_clean": null' <<<"$m"
        check "the manifest carries the fingerprint" grep -q '"source_fingerprint": "[0-9a-f]\{64\}"' <<<"$m"
        check "the release manifest lists the archive" \
            bash -c "cd '$work/dist1' && sha256sum -c --quiet SHA256SUMS.txt"
        check "an unsigned release says so" test -f "$work/dist1/SHA256SUMS.txt.UNSIGNED"
        check "an unsigned release has no signature" test ! -e "$work/dist1/SHA256SUMS.txt.minisig"
    else
        fail "build-release.sh in a git-less tree"
        tail -20 "$work/build.log"
    fi
fi

# ---- signing ----------------------------------------------------------------------
# A stand-in minisign: a "signature" is the SHA-256 of the manifest and the key
# id, so a different key or a changed manifest does not verify.
stub="$work/stub-bin"
mkdir "$stub"
cat >"$stub/minisign" <<'EOF'
#!/usr/bin/env bash
mode=""; key=""; msg=""; sig=""
while [ $# -gt 0 ]; do
    case "$1" in
        -S|-V) mode="$1" ;;
        -s|-p) key="$2"; shift ;;
        -m) msg="$2"; shift ;;
        -x) sig="$2"; shift ;;
        -t) shift ;;
    esac
    shift
done
id="$(sed -n 2p "$key")"
digest="$( { cat "$msg"; printf '|%s' "$id"; } | sha256sum | cut -d' ' -f1)"
case "$mode" in
    -S) [ -z "${STUB_SIGN_FAIL:-}" ] || exit 1
        printf 'untrusted comment: signature from minisign secret key\n%s\n' "$digest" >"$sig" ;;
    -V) [ -z "${STUB_VERIFY_FAIL:-}" ] || exit 1
        [ "$(sed -n 2p "$sig")" = "$digest" ] ;;
esac
EOF
chmod +x "$stub/minisign"
keys="$work/signing-media"
mkdir "$keys"
mk_pair() { # mk_pair <name> <id>
    printf 'untrusted comment: minisign encrypted secret key\n%s\n' "$2" >"$keys/$1.key"
    printf 'untrusted comment: minisign public key %s\n%s\n' "$2" "$2" >"$keys/$1.pub"
}
mk_pair a AAAA
mk_pair b BBBB
release() { # a fresh release directory with one artifact and its manifest
    local d="$work/rel-$1"
    rm -rf "$d"; mkdir "$d"
    printf 'archive bytes %s\n' "$1" >"$d/veltris-testnet-x.tar.gz"
    (cd "$d" && sha256sum veltris-testnet-x.tar.gz >SHA256SUMS.txt)
    printf 'NOT authenticated\n' >"$d/SHA256SUMS.txt.UNSIGNED"
    printf '%s' "$d"
}
sign() { PATH="$stub:/usr/bin:/bin" "$root/scripts/sign-release.sh" "$@" >"$work/sign.log" 2>&1; }
unsigned_still() { [ ! -e "$1/SHA256SUMS.txt.minisig" ] && [ -f "$1/SHA256SUMS.txt.UNSIGNED" ]; }

d="$(release nominisign)"
PATH="/usr/bin:/bin" "$root/scripts/sign-release.sh" --dir "$d" --secret-key "$keys/a.key" \
    --public-key "$keys/a.pub" >/dev/null 2>&1
rc=$?
if [ -z "$(PATH=/usr/bin:/bin command -v minisign)" ]; then
    check "no minisign: refused (exit 2)" bash -c "[ $rc = 2 ]"
    check "  ...and nothing is signed" unsigned_still "$d"
fi

d="$(release inside)"
cp "$keys/a.key" "$d/a.key"
sign --dir "$d" --secret-key "$d/a.key" --public-key "$keys/a.pub"
check "a secret key inside the release is refused" bash -c "[ $? = 2 ]"
check "  ...and nothing is signed" unsigned_still "$d"

d="$(release checkout)"
ck="$root/.sign-release-check-$$.key"
cp "$keys/a.key" "$ck"
sign --dir "$d" --secret-key "$ck" --public-key "$keys/a.pub"
rc=$?
rm -f -- "$ck"
check "a secret key inside the checkout is refused" bash -c "[ $rc = 2 ]"

d="$(release secretaspublic)"
sign --dir "$d" --secret-key "$keys/a.key" --public-key "$keys/a.key"
check "a secret key passed as the public key is refused" bash -c "[ $? = 2 ]"
check "  ...and nothing is signed" unsigned_still "$d"

d="$(release tampered)"
printf 'changed\n' >>"$d/veltris-testnet-x.tar.gz"
sign --dir "$d" --secret-key "$keys/a.key" --public-key "$keys/a.pub"
check "artifacts that do not match the manifest are never signed" bash -c "[ $? = 1 ]"
check "  ...and nothing is signed" unsigned_still "$d"

d="$(release signfail)"
STUB_SIGN_FAIL=1 sign --dir "$d" --secret-key "$keys/a.key" --public-key "$keys/a.pub"
check "a failed signing leaves the release unsigned" bash -c "[ $? = 1 ]"
check "  ...with no signature and no temporary file" \
    bash -c "[ -z \"\$(ls '$d' | grep -v -e '^veltris-testnet-x.tar.gz$' -e '^SHA256SUMS.txt$' -e '^SHA256SUMS.txt.UNSIGNED$')\" ]"

d="$(release wrongpair)"
sign --dir "$d" --secret-key "$keys/a.key" --public-key "$keys/b.pub"
check "a signature that does not verify is withdrawn" bash -c "[ $? = 1 ]"
check "  ...and nothing is signed" unsigned_still "$d"

d="$(release good)"
sign --dir "$d" --secret-key "$keys/a.key" --public-key "$keys/a.pub"
check "a matching key pair signs and verifies" bash -c "[ $? = 0 ]"
check "  ...the signature is in place" test -s "$d/SHA256SUMS.txt.minisig"
check "  ...UNSIGNED is gone" test ! -e "$d/SHA256SUMS.txt.UNSIGNED"
check "  ...no key material beside the release" \
    "$root/scripts/check-private-keys.sh" "$d"/*
check "  ...the key files were not touched" \
    bash -c "grep -q AAAA '$keys/a.key' && [ \$(wc -l <'$keys/a.key') = 2 ]"
sign --dir "$d" --secret-key "$keys/a.key" --public-key "$keys/a.pub"
check "an existing signature is not replaced without --force" bash -c "[ $? = 2 ]"
sign --dir "$d" --secret-key "$keys/a.key" --public-key "$keys/a.pub" --force
check "  ...and is with --force" bash -c "[ $? = 0 ]"

# The real tool, with a throwaway pair made here, when it is installed.
if command -v minisign >/dev/null; then
    real="$work/real"
    mkdir "$real"
    if minisign -G -W -p "$real/t.pub" -s "$real/t.key" >/dev/null 2>&1; then
        d="$(release real)"
        "$root/scripts/sign-release.sh" --dir "$d" --secret-key "$real/t.key" \
            --public-key "$real/t.pub" --trusted-comment "veltris check" >/dev/null 2>&1
        check "real minisign: signs and verifies" bash -c "[ $? = 0 ]"
        check "real minisign: an independent verification passes" \
            minisign -V -q -p "$real/t.pub" -m "$d/SHA256SUMS.txt"
        printf 'x' >>"$d/SHA256SUMS.txt"
        check "real minisign: a changed manifest fails verification" \
            bash -c "! minisign -V -q -p '$real/t.pub' -m '$d/SHA256SUMS.txt' 2>/dev/null"
    else
        fail "real minisign: could not make a throwaway key pair"
    fi
else
    echo "SKIP  real minisign: not installed (Debian: apt install minisign)"
fi

echo
if [ "$failed" = 0 ]; then echo "RESULT: PASS"; else echo "RESULT: FAIL"; fi
exit "$failed"
