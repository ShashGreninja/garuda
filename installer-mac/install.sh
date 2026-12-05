#!/usr/bin/env bash
set -euo pipefail

usage() {
    echo "Usage: installer-mac/install.sh [--build-only]"
    echo "With no arguments, build the bundle and install it with sudo."
    echo "With --build-only, save the verified archive and checksum in"
    echo "installer-mac/dist or GARUDA_BUNDLE_DIST without sudo."
}

build_only=no
case $# in
    0) ;;
    1)
        case $1 in
            --build-only) build_only=yes ;;
            -h|--help) usage; exit 0 ;;
            *) usage >&2; exit 2 ;;
        esac
        ;;
    *) usage >&2; exit 2 ;;
esac
if [[ $(uname -s) != Darwin ]]; then
    echo "Run this installer on macOS." >&2
    exit 2
fi
if [[ $EUID -eq 0 ]]; then
    echo "Run this script as your regular user." >&2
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

if [[ $build_only == yes ]]; then
    dist=${GARUDA_BUNDLE_DIST:-$root/installer-mac/dist}
    [[ $dist == /* ]] || dist=$root/$dist
    mkdir -p "$dist"
    dist=$(cd "$dist" && pwd)
    work=$(mktemp -d "$dist/.garuda-build.XXXXXXXX")
else
    work=$(mktemp -d /tmp/garuda-install.XXXXXXXX)
fi

cleanup() {
    # Remove a checksum we published if publishing its archive failed.
    if [[ $build_only == yes && -n ${checksum:-} &&
        "$work/$checksum" -ef "$dist/$checksum" &&
        ! "$work/$archive" -ef "$dist/$archive" ]]; then
        rm -f -- "$dist/$checksum"
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
GARUDA_BUNDLE_DIST="$work" ./installer-mac/build-bundle.sh

cd "$work"
shopt -s nullglob
archives=(garuda-*.tar)
if [[ ${#archives[@]} -ne 1 || ! -f ${archives[0]} || -L ${archives[0]} ]]; then
    echo "Expected one Garuda bundle from the build." >&2
    exit 1
fi
archive=${archives[0]}
checksum=$archive.sha256
if [[ ! -f $checksum || -L $checksum ]] ||
    ! shasum -a 256 "$archive" | cmp -s - "$checksum"; then
    echo "SHA-256 verification FAILED for $archive." >&2
    exit 1
fi

if [[ $build_only == yes ]]; then
    for file in "$archive" "$checksum"; do
        if [[ -e $dist/$file || -L $dist/$file ]]; then
            echo "Release file already exists: $dist/$file" >&2
            exit 1
        fi
    done
    # Hard links publish without overwriting and keep the checksum beside the
    # archive from the moment the archive becomes visible.
    ln "$checksum" "$dist/"
    ln "$archive" "$dist/"
    printf '%s\n' "$dist/$archive" "$dist/$checksum"
    exit 0
fi

tar -xf "$archive"
cd "${archive%.tar}"
sudo ./garuda
