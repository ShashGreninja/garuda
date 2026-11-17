#!/usr/bin/env bash
# Fails if a literal extension ID anywhere in the repo's install files differs from the ID the
# manifest's `key` gives. Run from anywhere: extension/native-host/check-id.sh
set -euo pipefail
HERE=$(dirname "$(readlink -f "$0")")
KEY=$(sed -n 's/.*"key": *"\([^"]*\)".*/\1/p' "$HERE/../manifest.json")
[[ -n $KEY ]] || { echo "manifest.json has no key" >&2; exit 1; }
WANT=$(printf '%s' "$KEY" | base64 -d | sha256sum | head -c 32 | tr '0-9a-f' 'a-p')
bad=0
while IFS= read -r hit; do
  id=$(printf '%s' "$hit" | grep -oE '[a-p]{32}' | head -1)
  [[ $id == "$WANT" ]] || { echo "mismatch: $hit" >&2; bad=1; }
done < <(grep -rnE 'chrome-extension://[a-p]{32}|extension ID[^`]*`[a-p]{32}`|should show `[a-p]{32}`' "$HERE/.." --include='*.md' --include='*.sh' --include='*.ps1' --include='*.json' 2>/dev/null || true)
echo "Manifest key gives: $WANT"
exit $bad
