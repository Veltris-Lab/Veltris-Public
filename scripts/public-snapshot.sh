#!/usr/bin/env bash
# public-snapshot.sh — export one approved commit as a clean source tree for the
# public repository, check it, and write a manifest a person can review.
#
#   scripts/public-snapshot.sh --commit REV --out DIR
#                              [--repo-url URL] [--identity-file FILE]
#                              [--sanitize SCRIPT]
#
# The private development repository is never published: its history carries
# author, committer and tag metadata that the public project must not. The
# public repository starts instead from a snapshot of one approved commit, and
# this script produces and checks that snapshot. docs/release/Public-Snapshot.md
# is the procedure around it, including the steps no script can check.
#
# What it does, in order:
#
#   1  export      `git archive REV` into DIR/tree: tracked files only, no .git,
#                  nothing from the working tree, so target/, node data, wallets
#                  and logs cannot come along even if they are lying around
#   2  exclude     delete the paths listed in scripts/public-snapshot.exclude
#   3  substitute  replace the placeholder repository URL (github.com/OWNER/REPO
#                  behind https://) with --repo-url, in the files that carry it
#   3b sanitize    with --sanitize, run SCRIPT with the exported tree as its
#                  working directory, before any check. Use it to build a
#                  package for an independent auditor from a DISPOSABLE copy:
#                  the manifest then says "sanitized YES" and records every
#                  line the hook changed, so the two kinds of package can never
#                  be confused. A non-zero exit aborts the build
#   4  check       forbidden file types (wallets, keys, node data, logs, build
#                  output, executables), private-key contents (PEM, OpenSSH,
#                  OpenPGP, minisign and signify secret keys, by
#                  scripts/check-private-keys.sh), remaining
#                  placeholders, and the identity scan: every file goes through
#                  scripts/check-artifact-privacy.sh, which refuses this
#                  machine's home, user and host names, the commit authors'
#                  names and e-mail addresses, --identity-file lines, and any
#                  /home/<name>/ or C:\Users\<name>\ path. A file listed in
#                  scripts/privacy-exceptions.tsv, read from the commit, may
#                  exempt ONE LINE of ONE FILE in ONE CATEGORY, keyed on that
#                  line's SHA-256; scripts/public-snapshot.reviewed, the older
#                  whole-file mechanism, is deliberately empty and may produce
#                  only the category reviewed for a file it names
#   5  manifest    DIR/PUBLIC-SNAPSHOT-MANIFEST.txt: the source commit, what was
#                  excluded and substituted, every check's result, the human
#                  checklist, and a size and SHA-256 line for every file, plus
#                  a tree digest so two runs of the same inputs can be compared
#
# It reads the repository and writes only inside DIR, which must not exist yet
# or be empty, and must be outside this checkout. It never changes the
# repository, its history, its configuration, or anything remote.
#
# Exit status: 0 every check passed; 1 a check failed (the tree and manifest are
# still written, for review); 2 usage error or could not run.

set -euo pipefail

usage() { sed -n '2,53p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }

rev=""
out=""
repo_url=""
identity=()
sanitize=""
while [ $# -gt 0 ]; do
    case "$1" in
        --commit)        [ $# -ge 2 ] || usage; rev="$2"; shift ;;
        --out)           [ $# -ge 2 ] || usage; out="$2"; shift ;;
        --repo-url)      [ $# -ge 2 ] || usage; repo_url="$2"; shift ;;
        --identity-file) [ $# -ge 2 ] || usage; identity=(--identity-file "$2"); shift ;;
        --sanitize)      [ $# -ge 2 ] || usage; sanitize="$2"; shift ;;
        -h | --help)     usage ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done
[ -n "$rev" ] && [ -n "$out" ] || usage

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
# Split so that this line is not itself a placeholder the substitution rewrites.
placeholder="https://github.com/""OWNER/REPO"

commit="$(git -C "$root" rev-parse --verify --quiet "$rev^{commit}")" || {
    echo "error: $rev is not a commit in $root" >&2
    exit 2
}
if [ -n "$repo_url" ]; then
    case "$repo_url" in
        https://github.com/*/*) ;;
        *) echo "error: --repo-url must look like https://github.com/<owner>/<repo>" >&2; exit 2 ;;
    esac
    repo_url="${repo_url%/}"
    repo_url="${repo_url%.git}"
fi

# Resolved before anything is created, so a refused --out leaves nothing behind.
out="$(realpath -m -- "$out")"
case "$out/" in
    "$root/"*) echo "error: --out must be outside this checkout ($root)" >&2; exit 2 ;;
esac
mkdir -p "$out"
out="$(cd "$out" && pwd -P)"
[ -z "$(ls -A "$out")" ] || { echo "error: $out is not empty" >&2; exit 2; }

tree="$out/tree"
manifest="$out/PUBLIC-SNAPSHOT-MANIFEST.txt"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
mkdir "$tree"

results=()   # "PASS|FAIL  name  detail"
failed=0
record() {   # record PASS|FAIL name detail
    results+=("$(printf '%-4s  %-18s %s' "$1" "$2" "$3")")
    [ "$1" = PASS ] || failed=1
}

echo "veltris - public source snapshot"
echo "commit     $commit"
echo "out        $out"

# 1 export ---------------------------------------------------------------------
git -C "$root" archive --format=tar "$commit" | tar -x -C "$tree"
exported=$(find "$tree" -type f | wc -l)
echo "exported   $exported file(s)"

# 2 exclude --------------------------------------------------------------------
excluded=()
exclude_list="$work/exclude"
git -C "$root" show "$commit:scripts/public-snapshot.exclude" >"$exclude_list" 2>/dev/null || : >"$exclude_list"
while IFS= read -r line || [ -n "$line" ]; do
    line="${line%%#*}"
    line="$(printf '%s' "$line" | sed 's/[[:space:]]*$//')"
    [ -n "$line" ] || continue
    case "$line" in
        /* | *..*) echo "error: exclude entry must be a relative path: $line" >&2; exit 2 ;;
    esac
    if [ -e "$tree/$line" ]; then
        rm -rf -- "${tree:?}/$line"
        excluded+=("$line")
    else
        excluded+=("$line  (not present at this commit)")
    fi
done <"$exclude_list"
echo "excluded   ${#excluded[@]} entr(ies) from scripts/public-snapshot.exclude"

# 3 substitute -----------------------------------------------------------------
substituted=()
if [ -n "$repo_url" ]; then
    while IFS= read -r -d '' f; do
        if LC_ALL=C grep -q -F -- "$placeholder" "$f"; then
            sed -i "s#$placeholder#$repo_url#g" "$f"
            substituted+=("${f#"$tree"/}")
        fi
    done < <(find "$tree" -type f -print0 | sort -z)
fi

# 3b sanitize ------------------------------------------------------------------
# A sanitized package is a DIFFERENT artifact from a faithful snapshot, and the
# manifest must never let the two be confused. Every line the hook changes is
# recorded below, under SANITIZATION, so a reader can account for each one.
sanitized=0
sanitize_log="$work/sanitization"
: >"$sanitize_log"
if [ -n "$sanitize" ]; then
    [ -x "$sanitize" ] || [ -r "$sanitize" ] || { echo "error: cannot run $sanitize" >&2; exit 2; }
    sanitize_abs="$(cd "$(dirname "$sanitize")" && pwd -P)/$(basename "$sanitize")"
    if ! (cd "$tree" && bash "$sanitize_abs") >"$sanitize_log" 2>&1; then
        echo "error: the sanitize hook failed; see below" >&2
        cat "$sanitize_log" >&2
        exit 2
    fi
    sanitized=1
fi

# 4 checks ---------------------------------------------------------------------
cd "$tree"

# Names that are data, secrets, logs or build output, never source. Matched
# against the path relative to the tree.
bad_names="$work/bad-names"
find . -type f | sed 's#^\./##' | LC_ALL=C grep -E \
    '(^|/)(target|dist|dist-testnet|dist-beta|\.git)/|(^|/)wallet[^/]*\.json$|[^/]*wallet[^/]*\.json$|\.vwlt(\.lock)?$|\.wallet$|\.key$|\.pem$|\.p12$|\.pfx$|(^|/)id_(rsa|ed25519|ecdsa)|\.log$|(^|/)(blocks\.dat|blocks\.idx|chainstate\.dat|chain\.json|index\.json|peers\.json|faucet\.disabled|\.frozen-lock|\.lock)$|\.vexi$|(^|/)BETA-SEEDS\.toml$|(^|/)tester-roster\.csv$|(^|/)gpu-validation-[^/]*\.(txt|csv)$|\.minisign\.key$|\.sec$|(^|/)secring\.gpg$|(^|/)private-keys-v1\.d/' \
    >"$bad_names" || true
if [ -s "$bad_names" ]; then
    record FAIL forbidden-files "$(wc -l <"$bad_names") file(s) whose name marks data, a secret, a log or build output"
else
    record PASS forbidden-files "no wallet, key, node-data, log or build-output file names"
fi

# Executables: ELF, PE and Mach-O by magic bytes, whatever the name.
bad_bins="$work/bad-bins"
: >"$bad_bins"
while IFS= read -r -d '' f; do
    magic="$(head -c 4 "$f" | od -An -tx1 | tr -d ' \n')"
    case "$magic" in
        7f454c46 | 4d5a* | cffaedfe | cefaedfe | feedface | feedfacf | cafebabe)
            printf '%s\n' "${f#./}" >>"$bad_bins" ;;
    esac
done < <(find . -type f -print0)
if [ -s "$bad_bins" ]; then
    record FAIL executables "$(wc -l <"$bad_bins") compiled executable(s) in the tree"
else
    record PASS executables "no ELF, PE or Mach-O files"
fi

bad_keys="$work/bad-keys"
keys_status=0
# Reviewed exceptions, read from the commit like the exclude and reviewed
# lists, so the screen a snapshot is judged by is the one that commit carries.
exc="$work/exceptions"
git -C "$root" show "$commit:scripts/privacy-exceptions.tsv" >"$exc" 2>/dev/null || : >"$exc"
exc_args=()
[ -s "$exc" ] && exc_args=(--exceptions "$exc" --relative-to .)
find . -type f -print0 | sort -z |
    xargs -0 -r "$root/scripts/check-private-keys.sh" "${exc_args[@]+"${exc_args[@]}"}" \
    >"$bad_keys" 2>"$work/keys-stale" || keys_status=$?
# An "exempt" line is a reviewed exception that applied; it is not a finding.
# Count them before discarding them: a PASS that silently drops them reads as
# "nothing was exempted", which is the one thing this line must not imply.
keys_exempt="$work/keys-exempt"
LC_ALL=C grep '^exempt ' "$bad_keys" >"$keys_exempt" || true
keys_exempt_files=$(wc -l <"$keys_exempt")
keys_exempt_count=$(LC_ALL=C sed -n 's/.*(\([0-9]*\) reviewed .* exception(s))$/\1/p' "$keys_exempt" |
    awk '{s += $1} END {print s + 0}')
LC_ALL=C grep -v '^exempt ' "$bad_keys" >"$work/bad-keys-real" || true
mv "$work/bad-keys-real" "$bad_keys"
if [ -s "$bad_keys" ] || [ "$keys_status" -ne 0 ]; then
    record FAIL private-keys "$(wc -l <"$bad_keys") file(s) containing private-key material"
elif [ "$keys_exempt_files" -gt 0 ]; then
    record PASS private-keys "no private-key contents; $keys_exempt_count reviewed exception(s) honoured in $keys_exempt_files file(s)"
else
    record PASS private-keys "no PEM, OpenSSH, OpenPGP, minisign or signify private-key contents"
fi

left="$work/placeholders"
LC_ALL=C grep -r -l -F -- "$placeholder" . >"$left" || true
if [ -s "$left" ]; then
    if [ -n "$repo_url" ]; then
        record FAIL placeholders "$(wc -l <"$left") file(s) still name $placeholder"
    else
        record FAIL placeholders "$(wc -l <"$left") file(s) name $placeholder; pass --repo-url"
    fi
else
    record PASS placeholders "none left${repo_url:+ (substituted with $repo_url)}"
fi

# The identity scan. Files named in scripts/public-snapshot.reviewed (read from
# the commit, like the exclude list) are scanned one at a time and may produce
# only their reviewed category; every other file is scanned in one pass and must
# be clean.
privacy="$root/scripts/check-artifact-privacy.sh"
privacy_log="$work/privacy"
leaks="$work/leaks"
reviewed_list="$work/reviewed"
git -C "$root" show "$commit:scripts/public-snapshot.reviewed" >"$reviewed_list" 2>/dev/null || : >"$reviewed_list"
declare -A allowed=()
while read -r path category _ || [ -n "${path:-}" ]; do
    case "${path:-}" in '' | '#'*) continue ;; esac
    allowed["$path"]="${allowed[$path]:-} $category "
done <"$reviewed_list"
reviewed=()
: >"$leaks"
for path in "${!allowed[@]}"; do
    if [ ! -f "$path" ]; then
        reviewed+=("$path  (not present at this commit)")
        continue
    fi
    one="$work/one"
    if "$privacy" "${identity[@]}" "${exc_args[@]+"${exc_args[@]}"}" "$path" >"$one" 2>&1; then
        reviewed+=("$path  clean (the exception is no longer needed)")
        continue
    fi
    found="$(LC_ALL=C sed -n 's/^ \{10\}\([a-z-]*\) .*/\1/p' "$one" | sort -u | tr '\n' ' ')"
    bad=""
    for c in $found; do
        case "${allowed[$path]}" in *" $c "*) ;; *) bad+="$c " ;; esac
    done
    if [ -n "$bad" ]; then
        printf '%s  %s(not a reviewed category)\n' "$path" "$bad" >>"$leaks"
    fi
    reviewed+=("$path  reviewed:${allowed[$path]% } found: ${found% }")
done
files=()
while IFS= read -r -d '' f; do
    f="${f#./}"
    [ -z "${allowed[$f]:-}" ] || continue
    files+=("./$f")
done < <(find . -type f -print0 | sort -z)
if ! "$privacy" "${identity[@]}" "${exc_args[@]+"${exc_args[@]}"}" "${files[@]}" >"$privacy_log" 2>&1; then
    # The scan names each file by its path relative to the tree, so a finding
    # maps to one file. It used to name files by base name and this stage
    # resolved that with find -name, which attributed a finding in one
    # src/.../transport.rs to every transport.rs in the tree. Do not go back.
    LC_ALL=C awk '/^LEAKS/ { name = $2; next } name && /^          [a-z]/ { print name "  " $1 }' \
        "$privacy_log" | sort -u >>"$leaks"
fi
# The scanner applies digest-keyed exceptions itself and says so per file:
# "clean  <path>  (N reviewed exception(s) applied)". The old whole-file
# mechanism above is empty by design, so counting only that reported "0
# reviewed exception(s)" on a tree where five were in fact honoured -- true
# of the old mechanism, and badly misleading about the scan. Count what the
# scanner actually did, and list it, so "no unreviewed exceptions" is a claim
# a reader can check rather than a number they must trust.
allowed_note=""
[ ${#allowed[@]} -eq 0 ] || allowed_note="; ${#allowed[@]} whole-file exception(s) from the legacy list"
honoured="$work/honoured"
LC_ALL=C sed -n 's/^clean  *\([^ ]*\)  *(\([0-9]*\) reviewed exception(s) applied)$/\1  \2/p' \
    "$privacy_log" | sort -u >"$honoured"
honoured_files=$(wc -l <"$honoured")
honoured_count=$(LC_ALL=C awk '{s += $2} END {print s + 0}' "$honoured")
if [ -s "$leaks" ]; then
    record FAIL identity-scan "$(cut -d' ' -f1 "$leaks" | sort -u | wc -l) file(s) name this machine, its user, or a commit author"
else
    record PASS identity-scan "$(( ${#files[@]} + ${#allowed[@]} )) file(s) clean; $honoured_count reviewed exception(s) honoured in $honoured_files file(s)${allowed_note}"
fi

cd "$out"

# 5 manifest -------------------------------------------------------------------
listing="$work/listing"
(cd "$tree" && find . -type f -print0 | sort -z | xargs -0 sha256sum | sed 's#  \./#  #') >"$listing"
digest="$(sha256sum <"$listing" | cut -d' ' -f1)"
count=$(wc -l <"$listing")
bytes=$(find "$tree" -type f -printf '%s\n' | awk '{s += $1} END {print s + 0}')

{
    echo "VELTRIS PUBLIC SOURCE SNAPSHOT — MANIFEST"
    echo
    echo "This file is for the person approving publication. It is written beside"
    echo "the tree, not inside it, and is not itself published: the source commit"
    echo "below names the private development history."
    echo
    echo "source commit    $commit"
    echo "version          $(sed -n 's/^version = "\(.*\)"/\1/p' "$tree/Cargo.toml" | head -n 1)"
    echo "files            $count"
    echo "bytes            $bytes"
    echo "tree digest      $digest   (SHA-256 of the file listing below)"
    echo "repository URL   ${repo_url:-(not given — placeholders left in place)}"
    if [ "$sanitized" = 1 ]; then
        echo "sanitized        YES — this tree is NOT byte-faithful to the commit above."
        echo "                 Every changed line is listed under SANITIZATION below."
    else
        echo "sanitized        no — byte-faithful to the commit above"
    fi
    echo
    echo "CHECKS"
    for r in "${results[@]}"; do echo "  $r"; done
    echo
    echo "EXCLUDED (scripts/public-snapshot.exclude)"
    if [ ${#excluded[@]} -eq 0 ]; then echo "  (none)"; else printf '  %s\n' "${excluded[@]}"; fi
    echo
    echo "SUBSTITUTED ($placeholder -> repository URL)"
    if [ ${#substituted[@]} -eq 0 ]; then echo "  (none)"; else printf '  %s\n' "${substituted[@]}"; fi
    if [ "$sanitized" = 1 ]; then
        echo
        echo "SANITIZATION ($sanitize)"
        sed "s/^/  /" "$sanitize_log"
    fi
    for pair in "forbidden file names:$bad_names" "executables:$bad_bins" \
        "private-key material:$bad_keys" "placeholders left:$left"; do
        f="${pair#*:}"
        [ -s "$f" ] || continue
        echo
        echo "FINDINGS — ${pair%%:*}"
        sed 's/^/  /' "$f"
    done
    echo
    echo "REVIEWED EXCEPTIONS — digest-keyed (scripts/privacy-exceptions.tsv)"
    echo "  Each exempts ONE line of ONE file in ONE category, keyed on the SHA-256"
    echo "  of that line. Check any of them without trusting this file or the"
    echo "  screens:  sed -n '<line>p' <path> | tr -d '\\r\\n' | sha256sum"
    if [ -s "$honoured" ] || [ -s "$keys_exempt" ]; then
        [ -s "$honoured" ] && sed 's/^/  identity     /' "$honoured"
        [ -s "$keys_exempt" ] && sed 's/^exempt  */  private-keys /' "$keys_exempt"
        echo "  ---"
        echo "  The committed list, in full:"
        LC_ALL=C awk -F'\t' '!/^#/ && NF >= 5 {printf "    %s  %s  %s  %s\n", $3, $4, $2, $1}' \
            "$exc" | sort
    else
        echo "  (none honoured on this tree)"
    fi
    echo
    echo "REVIEWED EXCEPTIONS — whole-file, legacy (scripts/public-snapshot.reviewed)"
    if [ ${#reviewed[@]} -eq 0 ]; then echo "  (none)"; else printf '  %s\n' "${reviewed[@]}" | sort; fi
    if [ -s "$leaks" ]; then
        echo
        echo "FINDINGS — identity scan (categories only; run check-artifact-privacy.sh"
        echo "--show on a named file to see a value, and do not paste it anywhere public)"
        sort -u "$leaks" | sed 's/^/  /'
    fi
    echo
    echo "HUMAN CHECKLIST — not verifiable by this script; see"
    echo "docs/release/Public-Snapshot.md §4 for what each item means"
    echo "  [ ] every CHECKS line above is PASS"
    echo "  [ ] the source commit is the one approved for publication"
    echo "  [ ] top-level listing below reviewed; nothing private-development-only"
    echo "  [ ] SECURITY.md 'Status of the reporting channel' matches reality"
    echo "  [ ] the first public commit uses the project identity and a +0000 date"
    echo "  [ ] no private tag, branch or remote is pushed to the public repository"
    echo "  [ ] build, docs check and privacy-safe release build run from the new"
    echo "      repository's own checkout (its commit hash differs from this one)"
    echo
    echo "TOP-LEVEL ENTRIES"
    (cd "$tree" && find . -mindepth 1 -maxdepth 1 | sed 's#^\./##' | sort | while IFS= read -r e; do
        if [ -d "$e" ]; then printf '  %-40s %6s file(s)\n' "$e/" "$(find "$e" -type f | wc -l)"
        else printf '  %s\n' "$e"; fi
    done)
    echo
    echo "FILES (sha256  path)"
    cat "$listing"
} >"$manifest"

echo
for r in "${results[@]}"; do echo "  $r"; done
echo
echo "tree       $tree"
echo "manifest   $manifest"
echo "digest     $digest"
if [ "$failed" = 0 ]; then
    echo "snapshot checks passed. Review the manifest before anything is published."
else
    echo "snapshot checks FAILED: see the FINDINGS sections of the manifest."
fi
exit "$failed"
