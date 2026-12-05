#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 || $(uname -s) != Darwin ]]; then
    echo "Usage on macOS: bash installer-mac/build-bundle.sh VERIFIED_ASSETS_DIR [ZKAPI_SOURCE]" >&2
    exit 2
fi
root=$(cd "$(dirname "$0")/.." && pwd)
assets=$(cd "$1" && pwd)
zkapi_source=${2:-}
case $(uname -m) in
    arm64) arch=arm64; target=aarch64-apple-darwin ;;
    x86_64) arch=amd64; target=x86_64-apple-darwin ;;
    *) echo "Unsupported Mac architecture" >&2; exit 2 ;;
esac
if [[ -n $zkapi_source && $arch != arm64 ]]; then
    echo "The zkAPI bundle requires Apple Silicon." >&2
    exit 2
fi
export COPYFILE_DISABLE=1
release=$(date +%Y%m%d)-$(git -C "$root" rev-parse --short HEAD)-darwin-$arch
dist=$root/installer-mac/dist
mkdir -p "$dist"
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
    local name=$1 want got
    want=$(awk 'NR == 1 {print $1}' "$assets/$name.sha256")
    got=$(shasum -a 256 "$assets/$name" | awk '{print $1}')
    if [[ $want != "$got" ]]; then
        echo "$name: SHA-256 mismatch" >&2
        exit 1
    fi
}
for asset in python.tar.gz foundry.tar.gz tor.tar.gz Ollama-darwin.zip; do
    verified "$asset"
done
cp "$assets/python.tar.gz" "$assets/tor.tar.gz" "$assets/Ollama-darwin.zip" "$out/"
if [[ -f $assets/LibreOffice.dmg ]]; then
    verified LibreOffice.dmg
    cp "$assets/LibreOffice.dmg" "$out/"
fi
tar -xzf "$assets/foundry.tar.gz" -C "$work/cast" cast
tar -czf "$out/cast.tar.gz" -C "$work/cast" cast
tar -xzf "$out/python.tar.gz" -C "$work/python"
py=$work/python/python/bin/python3.14
"$py" -I -c 'import platform, sys; assert platform.machine() == sys.argv[1]' "$(uname -m)"
tar -xzf "$out/tor.tar.gz" -C "$work" tor
/usr/bin/codesign --verify --strict "$work/tor/tor"
"$work/tor/tor" --version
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
if [[ -n $zkapi_source ]]; then
    sh installer-mac/package-zkapi-arm64.sh "$zkapi_source" "$out/zkapi.tar.gz"
fi
(cd installer-mac && CGO_ENABLED=0 GOARCH=$arch go build -trimpath -o "$out/garuda" .)
uv run --no-project python -I installer-mac/bundle-manifest.py "$out" "$release" "$arch" extension/manifest.json
tar -cf "$work/garuda-$release.tar" -C "$work" "garuda-$release"
mv "$work/garuda-$release.tar" "$dist/"
(cd "$dist" && shasum -a 256 "garuda-$release.tar" > "garuda-$release.tar.sha256")
echo "$dist/garuda-$release.tar"
