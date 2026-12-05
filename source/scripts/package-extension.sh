#!/usr/bin/env bash
# Build the Chrome files and a Linux amd64 companion from the same committed tree.
set -euo pipefail

if (( $# < 1 || $# > 2 )); then
  echo "Usage: $0 <--unpacked|--draft|store-extension-id> [output-directory]" >&2
  exit 2
fi
store_id=$1
draft=false
unpacked=false
[[ $store_id == --unpacked || $store_id == --draft || $store_id =~ ^[a-p]{32}$ ]] || { echo "Use --unpacked for a private unpacked build." >&2; exit 2; }
[[ $(uname -s) == Linux && $(uname -m) == x86_64 ]] || { echo "Build on Linux amd64." >&2; exit 2; }

repo=$(cd "$(dirname "$0")/.." && pwd)
git_root=$(git -C "$repo" rev-parse --show-toplevel)
output=${2:-"$repo/extension/dist"}
mkdir -p "$output"
output=$(realpath "$output")
commit=$(git -C "$git_root" rev-parse HEAD)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
src=$work/source
store=$work/store
companion=$work/companion
mkdir -p "$src" "$store" "$companion"
git -C "$git_root" archive "$commit:source" | tar -x -C "$src"

# Ship the same reviewed Foundry tools on every machine. Only the build host needs Foundry.
foundry_version=1.9.0
for tool in anvil cast; do
  if [[ -n ${EF_RELEASE_FOUNDRY_DIR:-} ]]; then
    binary=$EF_RELEASE_FOUNDRY_DIR/$tool
  else
    binary=$(command -v "$tool" || true)
  fi
  if [[ ! -x $binary ]] || ! version_output=$("$binary" --version) ||
     [[ ${version_output%%$'\n'*} != "$tool Version: $foundry_version" ]]; then
    echo "Install Foundry $foundry_version on the build machine or set EF_RELEASE_FOUNDRY_DIR to its bin directory (missing $tool)." >&2
    exit 1
  fi
  install -D -m 0755 "$binary" "$companion/foundry/$tool"
done
for license in MIT APACHE; do
  curl -fsSL "https://raw.githubusercontent.com/foundry-rs/foundry/v$foundry_version/LICENSE-$license" \
    -o "$companion/foundry/LICENSE-$license"
done

version=$(sed -n 's/^  "version": "\([0-9.]*\)",$/\1/p' "$src/extension/manifest.json")
[[ -n $version ]] || { echo "Can't read the extension manifest version." >&2; exit 1; }
name=ai-wallet-$version-${commit:0:12}
for asset in manifest.json approve.html panel.html approve.js background.js cards.js common.js icons.js menu.js panel.js sessions.js setup.js site-launch.js theme.js ui.css fonts icons; do
  cp -a "$src/extension/$asset" "$store/"
done
zip_suffix=store
if [[ $store_id == --unpacked || $store_id == --draft ]]; then
  draft=true
  if [[ $store_id == --unpacked ]]; then
    unpacked=true
    name=$name-private
    zip_suffix=unpacked
    touch "$companion/unpacked-build"
  else
    name=$name-draft
  fi
  key=$(sed -n 's/.*"key": *"\([^"]*\)".*/\1/p' "$store/manifest.json")
  store_id=$(printf '%s' "$key" | base64 -d | sha256sum | cut -c 1-32 | tr '0-9a-f' 'a-p')
else
  # The Web Store supplies its own key. The checked-in key is for unpacked development.
  (cd "$src" && uv run --no-project python -c 'import json, pathlib, sys; p = pathlib.Path(sys.argv[1]); m = json.loads(p.read_text()); del m["key"]; p.write_text(json.dumps(m, indent=2) + "\n")' "$store/manifest.json")
fi

cargo build --locked --release --manifest-path "$src/policy-engine/Cargo.toml" --target-dir "$work/engine-target" -p policy-engine -p wallet
cargo build --locked --release --manifest-path "$src/policy-engine/bridge/Cargo.toml" --target-dir "$work/host-target" --bin wallet-host
mkdir -p "$companion/policy-engine/target/release" "$companion/policy-engine/bridge/target/release" "$companion/extension"
cp "$work/engine-target/release/"{policy-engine,wallet} "$companion/policy-engine/target/release/"
cp "$work/host-target/release/wallet-host" "$companion/policy-engine/bridge/target/release/"
cp -a "$src/policy-engine/scripts" "$companion/policy-engine/"
cp -a "$src/vendor" "$companion/"
cp -a "$src/extension/native-host" "$companion/extension/"
cp "$src/extension/native-host/companion.sh" "$companion/"
cp -a "$src/"{pipeline,schemas,pipeline-outputs,uv.lock,pyproject.toml,README.md} "$companion/"
rm -rf -- "$companion/pipeline/tests"
cp "$src/reference/policy-engine/EXTENSION-RELEASE.md" "$companion/SETUP.md"

(
  cd "$src"
  uv sync --locked --no-dev
  PLAYWRIGHT_BROWSERS_PATH="$companion/browsers" uv run --no-sync playwright install chromium --only-shell
  if ! $draft || { $unpacked && [[ -n ${EF_RELEASE_CLASSIFIER_DIR:-} ]]; }; then
    if [[ -n ${EF_RELEASE_CLASSIFIER_DIR:-} ]]; then
      mkdir "$companion/classifier"
      for asset in model_int8.onnx tokenizer.json calibration.json; do   # the document model (pipeline D117)
        if [[ -f $EF_RELEASE_CLASSIFIER_DIR/$asset ]]; then
          cp -L -- "$EF_RELEASE_CLASSIFIER_DIR/$asset" "$companion/classifier/"
        fi
      done
      INJECTION_MODEL_DIR="$companion/classifier" uv run --no-sync python -c 'from pipeline.injection.download import model_present; raise SystemExit(0 if model_present() else "Incomplete classifier snapshot")'
    else
      INJECTION_MODEL_DIR="$companion/classifier" uv run --no-sync python -m pipeline.injection.download
    fi
    rm -rf -- "$companion/classifier/.cache"
  fi
)
rm -rf -- "$companion/browsers/.links"
printf '%s\n' "$store_id" > "$companion/extension-id"
printf 'version=%s\ncommit=%s\nextension_id=%s\n' "$version" "$commit" "$store_id" > "$companion/BUILD"
extension_zip=$name-$zip_suffix.zip
(cd "$store" && uv run --no-project python -m zipfile -c "$work/$extension_zip" ./*)
tar -czf "$work/$name-companion-linux-amd64.tar.gz" -C "$companion" .
mv "$work/$extension_zip" "$work/$name-companion-linux-amd64.tar.gz" "$output/"
(cd "$output" && sha256sum "$extension_zip" "$name-companion-linux-amd64.tar.gz" > "$name-SHA256SUMS")
printf 'Packages and checksums: %s/%s-*\n' "$output" "$name"
