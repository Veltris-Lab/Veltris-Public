#!/usr/bin/env bash
# package-testnet.sh — assemble the Linux public-testnet release bundle:
# binaries, operator documents, Linux deployment files, a configuration
# template, checksums, a manifest, and one reproducible .tar.gz of all of it.
#
#   scripts/package-testnet.sh [--out-dir DIR] [--force] [--identity-file FILE]
#                              [--sign-key SECRET --sign-pubkey PUBLIC]
#
# The Linux counterpart of package-testnet.ps1. The test of the bundle is the
# same: someone who has never seen Veltris joins the testnet from it without
# opening the source tree.
#
# It does not build. Run scripts/build-release.sh first; this script refuses
# binaries that do not match the SHA256SUMS.txt that build wrote, or that it
# built from other source (BUILD-COMMIT.txt): a different source fingerprint,
# or a different commit where both are known. So what is packaged is exactly
# what was built and privacy-checked, from this tree. git is optional: in a
# source snapshot with no history the fingerprint alone decides, and the
# archive timestamps come from SOURCE_DATE_EPOCH (else the commit time, else 0).
#
# The operator documents are the list in package-testnet.ps1, READ from that
# file, never copied, so the two bundles cannot ship different documents.
# Windows-only files are left out: deploy/testnet/windows/ and the .exe names.
#
# Writes, under DIR (default: dist/):
#   veltris-testnet-<version>-linux-x86_64/          the bundle
#   veltris-testnet-<version>-linux-x86_64.tar.gz    the archive
#   veltris-testnet-<version>-linux-x86_64.tar.gz.sha256
#   SHA256SUMS.txt                 the release manifest: the archive's checksum,
#                                  what the release signature covers
#   SHA256SUMS.txt.UNSIGNED        present until the manifest is signed: this
#                                  release is integrity-checked only, NOT
#                                  authenticated
#   SHA256SUMS.txt.minisig         with --sign-key/--sign-pubkey, or later with
#                                  scripts/sign-release.sh: the detached
#                                  minisign signature (Release-Authentication.md)
#
# One release per output directory: SHA256SUMS.txt names this run's archive.
#
# The archive is reproducible from the same bundle contents: entries sorted by
# name, every timestamp set to the commit's time, owner and group 0 with no
# names, modes normalised, and gzip written without a name or time. Two runs
# over the same commit and the same built binaries give the same archive hash.
# Nothing is claimed across machines: see docs/release/Reproducible-Builds.md.
#
# Before the archive is written, the bundle must pass: every checksum, a link
# check of the bundled documents (links to unbundled source files are rewritten
# to the public repository; dead ones and excluded ones fail), `veltris-node check` of the generated
# template, and scripts/check-artifact-privacy.sh over every file.
#
# Exit status: 0 bundle and archive written and checked; 1 a check failed;
# 2 usage error or a missing input.

set -euo pipefail
export LC_ALL=C

usage() { sed -n '2,51p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
out_dir="$root/dist"
force=0
identity=()
sign_key=""
sign_pubkey=""
while [ $# -gt 0 ]; do
    case "$1" in
        --out-dir)       [ $# -ge 2 ] || usage; out_dir="$2"; shift ;;
        --force)         force=1 ;;
        --identity-file) [ $# -ge 2 ] || usage; identity=(--identity-file "$2"); shift ;;
        --sign-key)      [ $# -ge 2 ] || usage; sign_key="$2"; shift ;;
        --sign-pubkey)   [ $# -ge 2 ] || usage; sign_pubkey="$2"; shift ;;
        -h | --help)     usage ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done

die() { echo "error: $1" >&2; exit "${2:-1}"; }
for tool in sha256sum tar gzip; do
    command -v "$tool" >/dev/null || die "$tool is not on PATH" 2
done
# Signing is all or nothing: both keys, or neither (an unsigned release).
if [ -n "$sign_key" ] || [ -n "$sign_pubkey" ]; then
    [ -n "$sign_key" ] && [ -n "$sign_pubkey" ] ||
        die "--sign-key and --sign-pubkey go together; nothing was packaged" 2
    command -v minisign >/dev/null ||
        die "signing was requested but minisign is not on PATH; nothing was packaged" 2
fi

# The version comes from Cargo.toml, so the bundle can never claim a version the
# binaries do not have.
version="$(sed -n 's/^version *= *"\([^"]*\)".*/\1/p' "$root/Cargo.toml" | head -n 1)"
[ -n "$version" ] || die "could not read version from Cargo.toml" 2
name="veltris-testnet-$version-linux-x86_64"

# ---- what may be packaged, decided BEFORE anything is written ----------------
# THE ORDER HERE IS THE POINT. This validation used to sit where the deployment
# files are copied, by which time the binaries and every document had been
# written. Focused run 52815159377 caught the Windows equivalent: the refusal
# was correct and still left 28 files of a half-built bundle behind. A packager
# that refuses should leave nothing, so the decision is made here and the
# copying happens below.
#
# COPIED FROM A LIST, NOT A GLOB. The trees used to come from
# `deploy/testnet/config/*` and friends, which ship whatever is on disk. Neither
# the manifest nor the private-key screens closes that: the manifest proves a
# file is listed and screened, which an unwanted file would also be, and the
# screens are not universal (`.ppk`, `secring`, `.kdbx`, `.asc` are measured as
# undetected). Shared with package-testnet.ps1 so the two bundles cannot
# disagree about what the deployment files are.
deploy_list="$root/scripts/deployment-files.txt"
[ -f "$deploy_list" ] || die "scripts/deployment-files.txt is missing. It is the allowlist for the deployment trees; without it nothing is packaged, because a glob is what it replaced."

deploy_wanted=()
while IFS= read -r line || [ -n "$line" ]; do
    line="${line%%#*}"
    line="$(printf '%s' "$line" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')"
    [ -n "$line" ] && deploy_wanted+=("$line")
done <"$deploy_list"
[ "${#deploy_wanted[@]}" -gt 0 ] || die "scripts/deployment-files.txt lists no files. An empty allowlist would ship an empty deployment tree silently."

# Every listed path must exist, so the list cannot rot unnoticed.
deploy_absent=()
for rel in "${deploy_wanted[@]}"; do
    [ -f "$root/$rel" ] || deploy_absent+=("$rel")
done
if [ "${#deploy_absent[@]}" -gt 0 ]; then
    die "deployment-files.txt lists ${#deploy_absent[@]} file(s) that are not in the tree: ${deploy_absent[*]}"
fi

# And the trees must contain nothing else. The whole tree is checked, Windows
# subdirectory included -- a stray file there is just as wrong even though a
# Linux bundle would not ship it.
deploy_unexpected=()
while IFS= read -r f; do
    rel="${f#"$root"/}"
    found=0
    for want in "${deploy_wanted[@]}"; do
        [ "$rel" = "$want" ] && { found=1; break; }
    done
    [ "$found" -eq 0 ] && deploy_unexpected+=("$rel")
done < <(find "$root/deploy/testnet" "$root/deploy/public-testnet" -type f 2>/dev/null | LC_ALL=C sort)
if [ "${#deploy_unexpected[@]}" -gt 0 ]; then
    printf 'REFUSED: %d file(s) in the deployment trees are not on the reviewed allowlist:\n' \
        "${#deploy_unexpected[@]}" >&2
    printf '  %s\n' "${deploy_unexpected[@]}" >&2
    die "Nothing is packaged. Either the file does not belong there -- delete it -- or it is a deliberate addition, in which case add it to scripts/deployment-files.txt in a reviewed commit that says what a participant needs it for."
fi
echo "allowlist  ${#deploy_wanted[@]} deployment file(s) named in scripts/deployment-files.txt, and the trees hold nothing else"

mkdir -p "$out_dir"
out_dir="$(cd "$out_dir" && pwd -P)"
bundle="$out_dir/$name"
archive="$out_dir/$name.tar.gz"
sums="$out_dir/SHA256SUMS.txt"
if [ -e "$bundle" ] || [ -e "$archive" ] || [ -e "$sums" ] || [ -e "$sums.minisig" ]; then
    [ "$force" = 1 ] || die "$bundle, its archive or a release manifest already exists; pass --force to replace them" 2
    rm -rf -- "$bundle" "$archive" "$archive.sha256" "$sums" "$sums.minisig" "$sums.UNSIGNED"
fi

echo "veltris - public testnet bundle (Linux)"
echo "version    $version"
echo "out        $bundle"

# ---- binaries -----------------------------------------------------------------
bins=(veltris-node veltris-ops veltris-faucet veltris)
release="$root/target/release"
[ -f "$release/SHA256SUMS.txt" ] ||
    die "no $release/SHA256SUMS.txt. Run ./scripts/build-release.sh first." 2
for b in "${bins[@]}"; do
    [ -f "$release/$b" ] || die "$b is not built. Run ./scripts/build-release.sh first." 2
    want="$(awk -v f="$b" '$2 == f { print $1 }' "$release/SHA256SUMS.txt")"
    got="$(sha256sum "$release/$b" | cut -d' ' -f1)"
    [ -n "$want" ] && [ "$want" = "$got" ] ||
        die "$b does not match target/release/SHA256SUMS.txt; rebuild with ./scripts/build-release.sh" 2
done

# Matching checksums prove the binaries are the ones build-release.sh wrote, not
# that it wrote them from this source. The source changes the bytes, so
# binaries left over from an earlier tree would ship under this tree's
# manifest. The fingerprint needs no git; the commit is compared as well when
# both are known.
identity_now="$("$root/scripts/source-identity.sh" "$root")" ||
    die "could not fingerprint the source tree" 2
head_commit="$(sed -n 's/^commit //p' <<<"$identity_now")"
head_source="$(sed -n 's/^source //p' <<<"$identity_now")"
built_commit=""
built_tree=""
built_source=""
if [ -f "$release/BUILD-COMMIT.txt" ]; then
    built_commit="$(sed -n 's/^commit //p' "$release/BUILD-COMMIT.txt" | head -n 1)"
    built_tree="$(sed -n 's/^tree //p' "$release/BUILD-COMMIT.txt" | head -n 1)"
    built_source="$(sed -n 's/^source //p' "$release/BUILD-COMMIT.txt" | head -n 1)"
fi
if [ "$built_source" != "$head_source" ]; then
    built_from="other source ($built_source)"
    [ -n "$built_source" ] || built_from="an unrecorded source"
    die "the binaries were built from $built_from, not from this tree ($head_source). Run ./scripts/build-release.sh again." 2
fi
if [ "$head_commit" != unknown ] || [ "${built_commit:-unknown}" != unknown ]; then
    [ "$built_commit" = "$head_commit" ] ||
        die "the binaries were built at ${built_commit:-an unrecorded commit}, not at HEAD ($head_commit). Run ./scripts/build-release.sh again." 2
fi

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$bundle/docs"
for b in "${bins[@]}"; do install -m 0755 "$release/$b" "$bundle/$b"; done

# ---- documentation -----------------------------------------------------------
# Paths are preserved, not flattened: the documents link to each other by
# repository-relative path (package-testnet.ps1 says why).
ps1="$root/scripts/package-testnet.ps1"
[ -f "$ps1" ] || die "no $ps1: the document list lives there" 2
mapfile -t docs < <(awk '
    /^\$docs = @\(/ { on = 1; next }
    on && /^\)/ { exit }
    on { while (match($0, /'\''[^'\'']+'\''/)) { print substr($0, RSTART + 1, RLENGTH - 2); $0 = substr($0, RSTART + RLENGTH) } }
' "$ps1" | tr -d '\r')
[ ${#docs[@]} -gt 0 ] || die "read no document list from $ps1" 2
missing=0
for d in "${docs[@]}"; do
    if [ -f "$root/$d" ]; then
        install -D -m 0644 "$root/$d" "$bundle/$d"
    else
        echo "warning: missing from the bundle: $d" >&2
        missing=$((missing + 1))
    fi
done

# ---- deployment files ----------------------------------------------------------
# With their directory structure, because install-node.sh reads
# ../config/node.<profile>.toml and upgrade-node.sh calls verify-deployment.sh
# beside it. The Windows scripts are not part of a Linux bundle.
#
# COPIED FROM A LIST, NOT A GLOB. Until 2026-12-30 these came from
# `deploy/testnet/config/*`, `deploy/testnet/linux/*` and `deploy/public-testnet/*`,
# which ship whatever is on disk. That is fail-OPEN, and neither the manifest nor
# the private-key screens close it: the manifest proves a file is listed and
# screened, which an unwanted file would also be, and the screens are not
# universal (`.ppk`, `secring`, `.kdbx`, `.asc` are measured as undetected). The
# list is the rule -- it refuses everything it does not name. Shared with
# package-testnet.ps1 so the two bundles cannot disagree about what deployment
# files are.
# The list was read and the trees were checked at the top of this script, before
# anything was written -- deploy_wanted is already populated and already
# verified. A refusal has to happen before the first install(1), not here.
[ "${#deploy_wanted[@]}" -gt 0 ] ||
    die "the deployment allowlist was not validated at the top of this script; the ordering that guarantees a clean refusal has been broken."

# Copy exactly the listed paths, minus the Windows scripts, which a Linux bundle
# does not carry. That exclusion is the ONE difference between the two platforms'
# use of this list, and it is stated here rather than implied by a glob.
deploy_shipped=0
for rel in "${deploy_wanted[@]}"; do
    case "$rel" in deploy/testnet/windows/*) continue ;; esac
    mode=0644
    case "$rel" in *.sh) mode=0755 ;; esac
    install -D -m "$mode" "$root/$rel" "$bundle/$rel"
    deploy_shipped=$((deploy_shipped + 1))
done
echo "deploy     $deploy_shipped file(s), each one named in scripts/deployment-files.txt"
echo "deploy     and the trees hold nothing that is not on that list"
[ "$(find "$bundle/deploy" -type f | wc -l)" -eq "$deploy_shipped" ] ||
    die "the bundle's deployment tree holds a different number of files than were copied into it."

# ---- links ------------------------------------------------------------------------
# Every relative link in a bundled document must work for a reader who has only
# the bundle. A link to a file in the bundle stays as it is. A link to a file
# that exists in the source tree but is not bundled -- a planning record, a
# script, another document -- is rewritten to that file in the public source
# repository. The repository URL below is the single central placeholder that
# scripts/public-snapshot.sh --repo-url replaces when the public snapshot is cut,
# so a release built from that snapshot links to the real repository. A link to
# a file the public snapshot excludes (scripts/public-snapshot.exclude), or to
# no file at all, fails the bundle: it would be dead for every reader.
public_repo="https://github.com/Veltris-Lab/Veltris-Public"
declare -A excluded_paths=()
if [ -f "$root/scripts/public-snapshot.exclude" ]; then
    while IFS= read -r line || [ -n "$line" ]; do
        line="${line%%#*}"
        line="$(printf '%s' "$line" | sed 's/[[:space:]]*$//')"
        [ -n "$line" ] && excluded_paths["${line%/}"]=1
    done <"$root/scripts/public-snapshot.exclude"
fi
is_excluded() { # is_excluded <repository-relative path>
    local p="$1"
    while [ -n "$p" ]; do
        [ -n "${excluded_paths[$p]:-}" ] && return 0
        [ "$p" = "${p%/*}" ] && break
        p="${p%/*}"
    done
    return 1
}
fatal=0
rewritten=0
while IFS= read -r -d '' f; do
    rel="${f#"$bundle"/}"
    content="$(cat "$f"; printf x)"
    content="${content%x}"
    changed=0
    while IFS= read -r target; do
        case "$target" in [a-zA-Z]*:* | '#'*) continue ;; esac
        path="${target%%#*}"
        frag=""
        [ "$path" = "$target" ] || frag="#${target#*#}"
        [ -n "$path" ] || continue
        [ -e "$(dirname "$f")/$path" ] && continue
        resolved="$(realpath -m -- "$(dirname "$f")/$path")"
        case "$resolved" in
            "$bundle"/*) src="${resolved#"$bundle"/}" ;;
            *) echo "  BROKEN   $rel -> $target (outside the bundle root)"; fatal=$((fatal + 1)); continue ;;
        esac
        if is_excluded "$src"; then
            echo "  BROKEN   $rel -> $target (excluded from the public snapshot)"
            fatal=$((fatal + 1))
        elif [ -e "$root/$src" ]; then
            content="${content//"]($target)"/"]($public_repo/blob/main/$src$frag)"}"
            changed=1
            rewritten=$((rewritten + 1))
        else
            echo "  BROKEN   $rel -> $target (no such file in the source tree)"
            fatal=$((fatal + 1))
        fi
    done < <(grep -oE '\]\([^) ]+\)' "$f" | sed 's/^](//; s/)$//' | sort -u)
    [ "$changed" = 0 ] || printf '%s' "$content" >"$f"
done < <(find "$bundle" -type f -name '*.md' -print0 | sort -z)
echo "links      $rewritten link(s) to the source tree rewritten to the public repository"
[ "$fatal" = 0 ] || die "$fatal dead link(s) in the bundled documents; the bundle is not shippable"
# Split so that the snapshot's substitution leaves this test meaning "unsubstituted".
if grep -rqF -- "https://github.com/""OWNER/REPO/" "$bundle" 2>/dev/null; then
    echo "note       links name the placeholder repository URL: a release is built from the"
    echo "           public snapshot, where scripts/public-snapshot.sh has substituted it"
fi

# ---- configuration template -------------------------------------------------------
# Generated by the bundled node itself, so the template can never drift from what
# the binary accepts. The generated file carries this machine's data_dir and a
# freshly generated payout address; neither belongs in a template for strangers.
# The wallet policy is chosen explicitly, never defaulted (M-13 OPEN-2): the
# template shows `none`, the choice this release can complete.
"$bundle/veltris-node" init --dir "$work/tmpl" --wallet-encryption none >/dev/null
{
    cat <<'EOF'
# Veltris public testnet - node.toml template
#
# `veltris-node init` writes this file for you; this copy is here so you can see
# every option before you run anything. Values below are the defaults.
#
# [wallet] encryption has no default: `veltris-node init --wallet-encryption
# none|passphrase` records your choice, and this copy shows `none`, a plaintext
# wallet. `passphrase` creates it encrypted; the passphrase is given at a prompt,
# with --passphrase-fd, or as a systemd credential, and never in this file.
#
# The two you are most likely to change:
#   bind_address  127.0.0.1 accepts nobody from the network. Use 0.0.0.0 to be
#                 reachable, and open the ports on your firewall.
#   peers         at least one, or this node has nobody to synchronize with.
#
# Run `veltris-node check --dir <your-dir>` after editing: it validates the file
# and reports anything questionable without starting the node.

EOF
    sed -e 's/^data_dir[[:space:]]*=.*/data_dir = "veltris-testnet"/' \
        -e 's/^payout_address[[:space:]]*=.*/payout_address = ""/' "$work/tmpl/node.toml"
} >"$bundle/node.toml.template"
chmod 0644 "$bundle/node.toml.template"
grep -q '^data_dir = "veltris-testnet"$' "$bundle/node.toml.template" &&
    grep -q '^payout_address = ""$' "$bundle/node.toml.template" ||
    die "the template still carries this machine's data_dir or payout address"
# The template must be accepted by the node it ships with.
mkdir "$work/check"
cp "$bundle/node.toml.template" "$work/check/node.toml"
"$bundle/veltris-node" check --dir "$work/check" >"$work/check.log" 2>&1 ||
    { cat "$work/check.log" >&2; die "the bundled veltris-node refuses its own template"; }
echo "template   accepted by the bundled veltris-node check"

# ---- checksums -------------------------------------------------------------------
# Every file in the bundle except this list and the manifest, sorted, LF only.
(cd "$bundle" && find . -type f ! -name SHA256SUMS.txt ! -name manifest.json -print0 |
    sort -z | xargs -0 sha256sum | sed 's#  \./#  #') >"$bundle/SHA256SUMS.txt"
(cd "$bundle" && sha256sum -c --quiet SHA256SUMS.txt) || die "the checksums do not verify"

# ---- manifest ------------------------------------------------------------------------
# Deterministic: no build time, no host name, no kernel string. The date is the
# commit's, which is also every timestamp in the archive.
commit="$head_commit"
if [ -n "${SOURCE_DATE_EPOCH:-}" ]; then
    [[ "$SOURCE_DATE_EPOCH" =~ ^[0-9]+$ ]] || die "SOURCE_DATE_EPOCH must be a whole number of seconds" 2
    epoch="$SOURCE_DATE_EPOCH"
elif [ "$commit" != unknown ]; then
    epoch="$(git -C "$root" log -1 --format=%ct HEAD 2>/dev/null || echo 0)"
else
    epoch=0
fi
# null where there is no git to say: a snapshot is neither clean nor dirty.
case "$(sed -n 's/^tree //p' <<<"$identity_now")" in
    clean) tree_clean=true ;;
    dirty) tree_clean=false ;;
    *) tree_clean=null ;;
esac
network="$("$bundle/veltris-node" genesis | sed -n 's/^network[[:space:]]*//p' | head -n 1)"
# The pinned toolchain, not whatever rustc is on this PATH: rustup builds with
# the pin, and a probe would make the manifest depend on the packager's shell.
toolchain="$(sed -n 's/^channel *= *"\([^"]*\)".*/\1/p' "$root/rust-toolchain.toml" 2>/dev/null | head -n 1)"
json() { printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'; }
{
    printf '{\n'
    printf '  "name": "veltris-testnet",\n'
    printf '  "version": "%s",\n' "$(json "$version")"
    printf '  "platform": "linux-x86_64",\n'
    printf '  "network": "%s",\n' "$(json "$network")"
    printf '  "commit": "%s",\n' "$(json "$commit")"
    printf '  "source_fingerprint": "%s",\n' "$(json "$head_source")"
    printf '  "tree_clean": %s,\n' "$tree_clean"
    printf '  "binaries_built_at": "%s",\n' "$(json "$built_commit")"
    printf '  "binaries_built_from_tree": "%s",\n' "$(json "${built_tree:-unknown}")"
    printf '  "source_date_epoch": %s,\n' "$epoch"
    printf '  "rust_toolchain_pinned": "%s",\n' "$(json "${toolchain:-unknown}")"
    printf '  "binaries": [\n'
    for i in "${!bins[@]}"; do
        sep=","; [ "$i" -eq $((${#bins[@]} - 1)) ] && sep=""
        printf '    { "name": "%s", "sha256": "%s" }%s\n' "${bins[$i]}" \
            "$(sha256sum "$bundle/${bins[$i]}" | cut -d' ' -f1)" "$sep"
    done
    printf '  ],\n'
    printf '  "files": %s,\n' "$(wc -l <"$bundle/SHA256SUMS.txt")"
    printf '  "sha256sums_sha256": "%s",\n' "$(sha256sum "$bundle/SHA256SUMS.txt" | cut -d' ' -f1)"
    printf '  "reproducible": "see docs/release/Reproducible-Builds.md; binaries from scripts/build-release.sh"\n'
    printf '}\n'
} >"$bundle/manifest.json"
chmod 0644 "$bundle/manifest.json"

# ---- privacy -----------------------------------------------------------------------------
# Every file, the template and the manifest included. A leak fails the bundle.
files=()
while IFS= read -r -d '' f; do files+=("$f"); done < <(find "$bundle" -type f -print0 | sort -z)
# Exit 1 is "it found something"; anything else is "it could not finish" -- an
# unreadable file, for one. Reporting a disclosure for a file nobody could open
# would send the packager hunting for a leak that is not there, and would hide
# the fault that is. Both still refuse to package.
privacy_code=0
"$root/scripts/check-artifact-privacy.sh" "${identity[@]}" "${files[@]}" >"$work/privacy" 2>&1 ||
    privacy_code=$?
if [ "$privacy_code" -ne 0 ]; then
    grep -v '^clean ' "$work/privacy" >&2 || true
    if [ "$privacy_code" -eq 1 ]; then
        die "the bundle names this machine or its user; it is not safe to publish"
    fi
    die "the bundle could not be screened for identifying detail (see above); it is not safe to publish"
fi
echo "privacy    ${#files[@]} file(s) clean"
# A file in deploy/ is taken from the working tree, so contents are checked
# too, not only names: no private-key material ships, however it is named.
#
# AND BY NAME AS WELL, from 2026-12-30. Content detection stays primary and a
# renamed key is still caught by it; --names adds what no content category here
# can see, which is a DER or PKCS#12 container (.p12, .pfx, .jks, .keystore) --
# binary, carrying none of the three markers, and skipped by grep -I. This line
# is here because the fix for the WINDOWS packager gave that one a name screen
# (via scripts/check-private-keys.ps1), and leaving this one content-only would
# have recreated the same platform asymmetry in the opposite direction. An
# unsigned Linux bundle is screened by nothing else: sign-release.sh covers a
# release only when one is signed.
keys_code=0
"$root/scripts/check-private-keys.sh" --names "${files[@]}" >"$work/keys" 2>&1 || keys_code=$?
if [ "$keys_code" -ne 0 ]; then
    cat "$work/keys" >&2
    if [ "$keys_code" -eq 1 ]; then
        die "the bundle carries private-key material; it is not safe to publish"
    fi
    die "the bundle could not be screened for private-key material (see above); it is not safe to publish"
fi
echo "keys       ${#files[@]} file(s) carry no private key"

# ---- archive -----------------------------------------------------------------------------
# Every mode is set here, not inherited from the packager's umask, because tar
# records them: directories and executables 0755, everything else 0644.
find "$bundle" -type d -exec chmod 0755 {} +
find "$bundle" -type f -exec chmod 0644 {} +
chmod 0755 "${bins[@]/#/$bundle/}"
find "$bundle/deploy" -type f -name '*.sh' -exec chmod 0755 {} +
(cd "$out_dir" && tar --create --format=gnu --sort=name \
    --mtime="@$epoch" --owner=0 --group=0 --numeric-owner \
    --no-acls --no-xattrs --no-selinux "$name") | gzip -n -9 >"$archive"
(cd "$out_dir" && sha256sum "$name.tar.gz" >"$name.tar.gz.sha256")
# The release manifest: what a signature covers, and what a downloader checks
# the archive against (Release-Checklist.md F3/F4). Unsigned until it is signed,
# and labelled so: a checksum beside a file proves integrity, never origin.
(cd "$out_dir" && sha256sum "$name.tar.gz" >SHA256SUMS.txt)
cat >"$sums.UNSIGNED" <<EOF
This release is NOT authenticated.

SHA256SUMS.txt has no signature yet. Checking it proves only that the archive
is intact (tier 1, integrity); it says nothing about who produced it.
An authenticated release has SHA256SUMS.txt.minisig, made with the project's
published key (docs/release/Release-Authentication.md), and no UNSIGNED file.
EOF
# THE NOTICE HAS TO BE COVERED BY THE MANIFEST IT QUALIFIES.
#
# Verifying-Downloads.md section 2 tells a downloader: "The UNSIGNED notice is
# itself listed in SHA256SUMS.txt, so deleting it to make a bundle look signed
# leaves the manifest failing its own check in step 1." Measured in the shipped
# artifacts of run 53207730333, that was NOT TRUE here: SHA256SUMS.txt held
# exactly one line -- the archive -- so the notice beside it was covered by
# nothing and could be deleted without any check failing.
#
# ONLY WHEN NOTHING WILL BE SIGNED. sign-release.sh removes the notice on
# success (its `rm -f -- "$unsigned"`), so a manifest that listed it would,
# on a SIGNED release, name a file that no longer exists and fail its own
# check -- turning a fix for unsigned releases into a defect in signed ones.
# The signing path is left exactly as it was: one line, notice removed.
if [ -z "$sign_key" ]; then
    (cd "$out_dir" && sha256sum SHA256SUMS.txt.UNSIGNED >>SHA256SUMS.txt)
    # Prove it rather than restate it: the manifest must verify both its lines,
    # which is the check a participant is actually told to run.
    (cd "$out_dir" && sha256sum -c --quiet SHA256SUMS.txt)
fi
# The archive itself, decompressed, gets the same scan: tar headers are text.
gzip -dc "$archive" >"$work/bundle.tar"
"$root/scripts/check-artifact-privacy.sh" "${identity[@]}" "$work/bundle.tar" >"$work/privacy-tar" 2>&1 ||
    { cat "$work/privacy-tar" >&2; die "the archive names this machine or its user"; }

echo
echo "bundle     $bundle ($(wc -l <"$bundle/SHA256SUMS.txt") checksummed files, $missing missing document(s))"
echo "archive    $archive"
echo "sha256     $(cut -d' ' -f1 "$archive.sha256")"
case "$tree_clean" in
    false) echo "note       the working tree is not clean; manifest.json says so" ;;
    null) echo "note       no git metadata (a source snapshot): identified by its source fingerprint" ;;
esac
echo "epoch      $epoch$([ -n "${SOURCE_DATE_EPOCH:-}" ] && echo ' (SOURCE_DATE_EPOCH)')"

if [ -n "$sign_key" ]; then
    echo
    "$root/scripts/sign-release.sh" --dir "$out_dir" --secret-key "$sign_key" \
        --public-key "$sign_pubkey" --trusted-comment "veltris-testnet $version" ||
        die "signing failed: the release is UNSIGNED and not authenticated (SHA256SUMS.txt.UNSIGNED)"
else
    echo "UNSIGNED   $sums: integrity only, not authenticated. Sign it with"
    echo "           scripts/sign-release.sh before publishing (Release-Checklist.md F3)."
fi
echo
echo "Bundle ready. Start with START-HERE.md, at the top of the bundle."
