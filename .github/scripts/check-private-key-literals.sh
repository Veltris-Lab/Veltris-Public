#!/bin/sh
# Fail if a private-key literal appears in a tracked text file, EXCEPT for
# occurrences whose exact text has been reviewed and recorded by digest in
# .github/private-key-literal-allowlist.sha256.
#
# This is a script rather than inline YAML so that the code which runs in CI is
# the code that can be exercised locally, which is the same reason
# harness/VeltrisSuiteState.ps1 is dot-sourced rather than copied. The inline
# version of this check could never pass -- see the allowlist file for why --
# and nothing could demonstrate otherwise without a way to run it.
#
# Exit 0 = clean. Exit 1 = something to look at. Nothing else.

set -eu

allow="${1:-.github/private-key-literal-allowlist.sha256}"
pattern='BEGIN [A-Z ]*PRIVATE KEY'

if [ ! -f "$allow" ]; then
  echo "::error::$allow is missing; the private-key check cannot be evaluated, so it fails."
  exit 1
fi

matches=$(git grep -nI "$pattern" -- . || true)
fail=0
seen=""

if [ -n "$matches" ]; then
  while IFS= read -r m; do
    [ -z "$m" ] && continue
    path=${m%%:*}
    rest=${m#*:}
    content=${rest#*:}
    # Normalise the line ending before hashing. A Windows checkout with
    # core.autocrlf=true hands `git grep` a trailing CR, so the same reviewed
    # line hashes differently there than on the Linux runner -- which would make
    # the allowlist pass in CI and fail on a maintainer's machine, or the
    # reverse. The digest must describe the line, not the checkout.
    content=$(printf '%s' "$content" | tr -d '\r')
    digest=$(printf '%s|%s' "$path" "$content" | sha256sum | cut -d' ' -f1)
    if grep -q "^$digest " "$allow"; then
      echo "  reviewed fixture: $path ($digest)"
      seen="$seen $digest"
    else
      echo "::error::Private key material found in $path, and it is NOT a reviewed fixture (digest $digest). If it is a fixture, review the line and add it to $allow. If it is a real key, remove it from the history and rotate it."
      fail=1
    fi
  done <<EOF
$matches
EOF
fi

# An allowlist entry that matches nothing is a standing exemption for text that
# is no longer there, and the next line to hash to it would be waved through
# without ever being reviewed. Prune it.
while read -r digest _rest; do
  case "$digest" in '' | \#*) continue ;; esac
  case " $seen " in
    *" $digest "*) ;;
    *)
      echo "::error::$allow has an entry that matched nothing ($digest). Remove it: an exemption for absent text is an exemption waiting to be reused."
      fail=1
      ;;
  esac
done < "$allow"

if [ "$fail" -ne 0 ]; then
  exit 1
fi

echo "OK: every private-key literal in the tree is a reviewed fixture."
