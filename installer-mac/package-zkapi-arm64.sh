#!/bin/sh
set -eu

if [ "$#" -ne 2 ]; then
    printf 'Usage: sh package-zkapi-arm64.sh ZKAPI_SOURCE OUTPUT.tar.gz\n' >&2
    exit 2
fi
if [ "$(uname -s)-$(uname -m)" != Darwin-arm64 ]; then
    printf 'Run this build on Apple Silicon.\n' >&2
    exit 2
fi
src=$(cd "$1" && pwd -P)
output=$(cd "$(dirname "$2")" && pwd -P)/$(basename "$2")
pin=ae9e8653
if [ "$(git -C "$src" rev-parse --short=8 HEAD)" != "$pin" ] ||
    ! git -C "$src" diff --quiet HEAD --; then
    printf 'Use an unchanged zkapi-source checkout at %s.\n' "$pin" >&2
    exit 2
fi

work=$(mktemp -d /private/tmp/garuda-zkapi.XXXXXXXX)
trap 'rm -rf "$work"' EXIT
bundle=$work/bundle
proofs=$bundle/share/zkapi-clientd/proof-setup
mkdir -p "$bundle/bin" "$proofs"
: "${CARGO_TARGET_DIR:=$work/target}"
export CARGO_TARGET_DIR
(
    cd "$src/zkapi-clientd"
    GOOS=darwin GOARCH=arm64 CGO_ENABLED=0 go build -mod=readonly -trimpath \
        -ldflags="-X main.version=0.1.6" -o "$bundle/bin/zkapi-clientd" ./cmd/zkapi-clientd
)
(
    cd "$src/zkapi-walletd"
    cargo build --release --locked --target aarch64-apple-darwin --bin zkapi
)
install -m 755 "$CARGO_TARGET_DIR/aarch64-apple-darwin/release/zkapi" "$bundle/bin/zkapi-walletd"
for name in manifest.json request.pk request.vk withdrawal.pk withdrawal.vk; do
    install -m 644 "$src/zkapi-walletd/protocol/setup/v2/$name" "$proofs/$name"
done
install -m 644 "$src/zkapi-clientd/LICENSE" "$bundle/share/zkapi-clientd/LICENSE"
"$bundle/bin/zkapi-clientd" --version
COPYFILE_DISABLE=1 tar -czf "$work/zkapi.tar.gz" -C "$bundle" bin share
mv "$work/zkapi.tar.gz" "$output"
shasum -a 256 "$output"
