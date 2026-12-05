#!/usr/bin/env bash
# Smoke-test the signed handoff with a small bundle. No sudo or model downloads.
set -euo pipefail
cd "$(dirname "$0")"
export GARUDA_RELEASE_REPOSITORY=example/garuda   # the real one comes from git's origin
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
bundle=$tmp/bundle
mkdir "$bundle"
printf 'core fixture\n' >"$bundle/core.tar.gz"
digest=$(sha256sum "$bundle/core.tar.gz" | cut -d ' ' -f 1)
printf '{"release":"garuda-v0.0.0-test","extension_id":"efbnkdiacejkfegcmcagkbiaeofljflh","components":[{"id":"core","url":"core.tar.gz","dest":"/opt/garuda/core","sha256":"%s"}]}\n' "$digest" \
    >"$bundle/manifest.json"
openssl genpkey -algorithm Ed25519 -out "$tmp/key.pem"
openssl pkey -in "$tmp/key.pem" -pubout -outform DER -out "$tmp/key.der"
openssl pkeyutl -sign -rawin -inkey "$tmp/key.pem" -in "$bundle/manifest.json" -out "$tmp/manifest.sig"
flags="-X main.releaseManifest=$(base64 -w0 "$bundle/manifest.json") \
    -X main.releaseSignature=$(base64 -w0 "$tmp/manifest.sig") \
    -X main.releasePublicKey=$(base64 -w0 "$tmp/key.der")"
go build -ldflags="$flags" -o "$bundle/garuda" .
rm "$bundle/manifest.json" # the release launcher must use its embedded signed copy
GARUDA_RELEASE_SIGNING_KEY="$tmp/key.pem" bash ./package-release.sh "$bundle" garuda-v0.0.0-test
cd "$tmp"
name=garuda-linux-amd64.run
openssl pkeyutl -verify -pubin -rawin -inkey garuda-release.pub \
    -in "$name.sha256" -sigfile "$name.sha256.sig"
sha256sum --strict -c "$name.sha256"
sh "./$name" --check-bundle
test -f install.sh
GARUDA_PRIVATE_BUILD=true GARUDA_RELEASE_SIGNING_KEY="$tmp/key.pem" \
    bash "$OLDPWD/package-release.sh" "$bundle" garuda-test-v0.0.0
test ! -e install.sh
openssl pkeyutl -verify -pubin -rawin -inkey garuda-release.pub \
    -in "$name.sha256" -sigfile "$name.sha256.sig"
sh "./$name" --check-bundle
cp "$name" damaged.run
truncate -s -512 damaged.run
if sh ./damaged.run --check-bundle >damaged.log 2>&1; then
    echo "Garuda accepted a truncated handoff" >&2
    exit 1
fi
grep -F 'incomplete or corrupt' damaged.log
rm "$bundle/core.tar.gz"
if "$bundle/garuda" --check-bundle >missing.log 2>&1; then
    echo "Garuda accepted a handoff without core.tar.gz" >&2
    exit 1
fi
grep -F 'core.tar.gz' missing.log
