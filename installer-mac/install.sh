#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 0 ]]; then
    echo "Usage: installer-mac/install.sh"
    if [[ $# -eq 1 && ( $1 == --help || $1 == -h ) ]]; then exit 0; fi
    exit 2
fi
if [[ $(uname -s) != Darwin ]]; then
    echo "Run this installer on macOS." >&2
    exit 2
fi
if [[ $EUID -eq 0 ]]; then
    echo "Run this script as your regular user. Garuda asks for sudo at installation." >&2
    exit 2
fi

missing=0
for tool in git go rustc cargo uv; do
    if ! command -v "$tool" >/dev/null; then
        case $tool in
            git) echo "Missing Git. Install Xcode Command Line Tools or Git." >&2 ;;
            go) echo "Missing Go. Install the Go toolchain listed in installer-mac/go.mod." >&2 ;;
            rustc) echo "Missing Rust. Install the Rust toolchain with rustup." >&2 ;;
            cargo) echo "Missing Cargo. Install the Rust toolchain with rustup." >&2 ;;
            uv) echo "Missing uv. Install the uv package manager." >&2 ;;
        esac
        missing=1
    fi
done
if ! xcode-select -p >/dev/null 2>&1 || ! xcrun --find clang >/dev/null 2>&1; then
    echo "Missing Xcode Command Line Tools. Run: xcode-select --install" >&2
    missing=1
fi
if [[ $missing -eq 1 ]]; then exit 1; fi

cd "$(dirname "$0")/.."
root=$PWD
uv sync --locked
INJECTION_MODEL_DIR="$root/pipeline/injection/models/injection_classifier" \
    uv run --no-sync python -m pipeline.injection.download --anonymous-first
WEB_INJECTION_MODEL_DIR="$root/pipeline/injection/models/web_classifier" \
    uv run --no-sync python -m pipeline.injection.web_download --anonymous-first

work=$(mktemp -d /tmp/garuda-install.XXXXXXXX)
trap 'rm -rf "$work"' EXIT
GARUDA_BUNDLE_DIST="$work" ./installer-mac/build-bundle.sh

cd "$work"
archives=(garuda-*.tar)
if [[ ${#archives[@]} -ne 1 || ! -f ${archives[0]} ]]; then
    echo "Expected one Garuda bundle from the build." >&2
    exit 1
fi
archive=${archives[0]}
shasum -a 256 -c "$archive.sha256"
tar -xf "$archive"
cd "${archive%.tar}"
sudo ./garuda
