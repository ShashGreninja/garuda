#!/usr/bin/env bash
set -euo pipefail

usage() {
    echo "Usage on macOS: installer-mac/build-bundle.sh [--with-libreoffice] [--zkapi-source DIR]" >&2
    echo "Custom assets: installer-mac/build-bundle.sh VERIFIED_ASSETS_DIR [ZKAPI_SOURCE]" >&2
    echo "Apple Silicon builds include zkAPI by default." >&2
}

if [[ $(uname -s) != Darwin ]]; then
    usage
    exit 2
fi
root=$(cd "$(dirname "$0")/.." && pwd)
assets= zkapi_source= download_office=no download_zkapi=no
while [[ $# -gt 0 ]]; do
    case $1 in
        --with-libreoffice) download_office=yes ;;
        --with-zkapi) download_zkapi=yes ;;
        --zkapi-source)
            if [[ $# -lt 2 || -n $zkapi_source ]]; then usage; exit 2; fi
            shift
            zkapi_source=$1
            ;;
        -h|--help) usage; exit 0 ;;
        -*) usage; exit 2 ;;
        *)
            if [[ -z $assets ]]; then
                assets=$1
            elif [[ -z $zkapi_source ]]; then
                zkapi_source=$1
            else
                usage
                exit 2
            fi
            ;;
    esac
    shift
done
if [[ ( $download_zkapi == yes && -n $zkapi_source ) || ( $download_office == yes && -n $assets ) ]]; then
    usage
    exit 2
fi
case $(uname -m) in
    arm64) arch=arm64; target=aarch64-apple-darwin ;;
    x86_64) arch=amd64; target=x86_64-apple-darwin ;;
    *) echo "Unsupported Mac architecture" >&2; exit 2 ;;
esac
if [[ $arch != arm64 && ( -n $zkapi_source || $download_zkapi == yes ) ]]; then
    echo "The zkAPI bundle requires Apple Silicon." >&2
    exit 2
fi
if [[ $arch == arm64 && -z $zkapi_source ]]; then
    download_zkapi=yes
fi
if [[ -n $assets ]]; then assets=$(cd "$assets" && pwd); fi
if [[ -n $zkapi_source ]]; then zkapi_source=$(cd "$zkapi_source" && pwd); fi
source "$root/installer-mac/release-assets.sh"
export COPYFILE_DISABLE=1
release=$(date +%Y%m%d)-$(git -C "$root" rev-parse --short HEAD)-darwin-$arch
if [[ -n $zkapi_source || $download_zkapi == yes ]]; then release=$release-maximum; fi
if [[ $download_office == yes ]]; then release=$release-office; fi
dist=${GARUDA_BUNDLE_DIST:-$root/installer-mac/dist}
mkdir -p "$dist"
dist=$(cd "$dist" && pwd)
work=$(mktemp -d "$dist/.build.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
out=$work/garuda-$release
if [[ -e $dist/garuda-$release.tar ]]; then
    echo "Move the existing $dist/garuda-$release.tar before rebuilding." >&2
    exit 1
fi
mkdir -p "$out" "$work/core" "$work/app/installer" "$work/wheels/wheels" "$work/python" "$work/cast"

# Check the release assets before copying them. The sidecar contains the trusted publisher or
# maintainer SHA-256 as its first field and may include the original upstream file name.
verified() {
    local name=$1 want
    want=$(awk 'NR == 1 {print $1}' "$assets/$name.sha256")
    if ! asset_matches "$assets/$name" "$want"; then
        echo "$name: SHA-256 mismatch" >&2
        exit 1
    fi
}
if [[ -z $assets ]]; then
    assets=$work/assets
    mkdir "$assets"
    download_release_assets "$arch" "${GARUDA_BUNDLE_CACHE:-$HOME/.cache/garuda-bundle-mac}" "$assets" "$download_office"
    prepare_downloaded_tor "$assets/tor.tar.gz" "$work/tor-expert"
else
    for asset in python.tar.gz foundry.tar.gz tor.tar.gz Ollama-darwin.zip; do
        verified "$asset"
    done
    if [[ -f $assets/LibreOffice.dmg ]]; then verified LibreOffice.dmg; fi
fi
cp "$assets/python.tar.gz" "$assets/tor.tar.gz" "$assets/Ollama-darwin.zip" "$out/"
if [[ -f $assets/LibreOffice.dmg ]]; then
    cp "$assets/LibreOffice.dmg" "$out/"
fi
tar -xzf "$assets/foundry.tar.gz" -C "$work/cast" cast
tar -czf "$out/cast.tar.gz" -C "$work/cast" cast
tar -xzf "$out/python.tar.gz" -C "$work/python"
py=$work/python/python/bin/python3.14
"$py" -I -c 'import platform, sys; assert platform.machine() == sys.argv[1]' "$(uname -m)"
mkdir "$work/tor-check"
tar -xzf "$out/tor.tar.gz" -C "$work/tor-check"
/usr/bin/codesign --verify --strict "$work/tor-check/tor/tor"
"$work/tor-check/tor/tor" --version
"$work/cast/cast" --version

cd "$root"
for model in "document-model injection_classifier pipeline.injection.download" \
             "web-model web_classifier pipeline.injection.web_download"; do
    read -r file dir module <<<"$model"
    model_dir=$root/pipeline/injection/models/$dir
    uv run --no-sync python -c '
import hashlib, importlib, sys
from pathlib import Path
module, directory = sys.argv[1:]
for name, expected in importlib.import_module(module).SHA256.items():
    path = Path(directory) / name
    if not path.is_file() or hashlib.sha256(path.read_bytes()).hexdigest() != expected:
        sys.exit(f"{path} is missing or differs from its pin. Run uv run python -m {module}.")
' "$module" "$model_dir"
    tar -czf "$out/$file.tar.gz" -C "$model_dir" model_int8.onnx tokenizer.json calibration.json
done
git archive HEAD pipeline schemas pipeline-outputs agent-skill agent-config pyproject.toml README.md |
    tar -x -C "$work/app"
install -m 0644 installer/connect-agent.py "$work/app/installer/connect-agent.py"
tar --exclude='pipeline/injection/models' -czf "$out/pipeline.tar.gz" -C "$work/app" .
mkdir "$work/chrome"
git ls-files extension | grep -E '^extension/(manifest\.json$|[^/]+\.(html|js|css)$|design/tokens\.css$|icons/|fonts/)' |
    tar -cf - -T - | tar -xf - -C "$work/chrome"
tar -czf "$out/extension.tar.gz" -C "$work/chrome/extension" .

uv export --frozen --no-dev --no-emit-project > "$work/wheels/requirements.lock"
"$py" -I -m pip download --disable-pip-version-check --only-binary=:all: --require-hashes --no-deps \
    -d "$work/wheels/wheels" -r "$work/wheels/requirements.lock"
tar -czf "$out/wheels.tar.gz" -C "$work/wheels" .
"$py" -I -m venv "$work/browser-venv"
browser_py=$work/browser-venv/bin/python
"$browser_py" -I -m pip install --disable-pip-version-check --no-index \
    --find-links "$work/wheels/wheels" --require-hashes --no-deps -r "$work/wheels/requirements.lock"
PLAYWRIGHT_BROWSERS_PATH=$work/browsers "$browser_py" -I -m playwright install --only-shell chromium
tar -czf "$out/browsers.tar.gz" -C "$work/browsers" .

cargo build --release --locked --manifest-path policy-engine/Cargo.toml \
    --target "$target" --target-dir "$root/policy-engine/target" --bin policy-engine --bin wallet
cargo build --release --locked --manifest-path policy-engine/bridge/Cargo.toml \
    --target "$target" --target-dir "$root/policy-engine/bridge/target"
cp "policy-engine/target/$target/release/policy-engine" "policy-engine/target/$target/release/wallet" \
    "policy-engine/bridge/target/$target/release/wallet-host" policy-engine/scripts/wallet-mcp "$work/core/"
tar -czf "$out/core.tar.gz" -C "$work/core" .
if [[ $download_zkapi == yes ]]; then
    zkapi_pin=$(sed -n 's/^readonly ZKAPI_SOURCE_COMMIT=//p' policy-engine/scripts/install-zkapi-clientd.sh)
    zkapi_remote=$root
    if ! git cat-file -e "$zkapi_pin^{commit}" 2>/dev/null; then
        zkapi_remote=$(git remote get-url origin)
    fi
    zkapi_source=$work/zkapi-source
    git init -q "$zkapi_source"
    git -C "$zkapi_source" fetch -q --depth 1 "$zkapi_remote" "$zkapi_pin"
    git -C "$zkapi_source" checkout -q --detach "$zkapi_pin"
fi
if [[ -n $zkapi_source ]]; then
    sh installer-mac/package-zkapi-arm64.sh "$zkapi_source" "$out/zkapi.tar.gz"
fi
(cd installer-mac && CGO_ENABLED=0 GOARCH=$arch go build -trimpath -o "$out/garuda" .)
uv run --no-project python -I installer-mac/bundle-manifest.py "$out" "$release" "$arch" extension/manifest.json
tar -cf "$work/garuda-$release.tar" -C "$work" "garuda-$release"
mv "$work/garuda-$release.tar" "$dist/"
(cd "$dist" && shasum -a 256 "garuda-$release.tar" > "garuda-$release.tar.sha256")
echo "$dist/garuda-$release.tar"
