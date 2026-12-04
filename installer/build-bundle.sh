#!/usr/bin/env bash
# Builds Garuda's offline bundle (policy-engine D208): garuda, its manifest.json and our files in
# one folder, plus a .tar of it to hand over. The person who gets it runs `sudo ./garuda` in the
# unpacked folder; only Python, its packages, Ollama, its models and the distribution's packages
# are downloaded during the install.
#
#   installer/build-bundle.sh [--base-url URL]
#
# --base-url writes a manifest that downloads our files from URL instead (for when they're
# hosted); the files to upload are the same.
#
# Needs: podman (or docker: ENGINE=docker), Go, uv, git, Foundry's cast, network. The Rust
# binaries are built in an Ubuntu 22.04 container, so they run on glibc 2.35 and newer (Ubuntu
# 22.04+, Debian 12+, Fedora 36+). Both injection models must be downloaded first (they're
# private; see SETUP.md):
#   uv run python -m pipeline.injection.download && uv run python -m pipeline.injection.web_download
# Output: installer/dist/garuda-RELEASE/ and installer/dist/garuda-RELEASE.tar. Caches go in
# ~/.cache/garuda-bundle.
set -euo pipefail
R=$(cd "$(dirname "$0")/.." && pwd)
ENGINE=${ENGINE:-podman}
CACHE=${GARUDA_BUNDLE_CACHE:-$HOME/.cache/garuda-bundle}
export PATH=$HOME/.local/go/bin:$HOME/.foundry/bin:$PATH
step() { echo "== $(date +%T) $*"; }

RELEASE=$(date +%Y%m%d)-$(git -C "$R" rev-parse --short HEAD)
if [[ -n $(git -C "$R" status --porcelain -- policy-engine pipeline schemas installer pyproject.toml uv.lock) ]]; then
  echo "note: uncommitted changes; the pipeline comes from HEAD, the binaries from the working tree" >&2
fi
OUT=$R/installer/dist/garuda-$RELEASE W=$CACHE/work
rm -rf "$OUT" "$W" && mkdir -p "$OUT" "$W" "$CACHE"

step "both injection models, checked against the pipeline's pins"
for m in "document-model injection_classifier pipeline.injection.download" \
         "web-model web_classifier pipeline.injection.web_download"; do
  read -r file dir module <<<"$m"
  (cd "$R" && uv run -q --no-sync python -I -c "
import hashlib, importlib, sys
pins = importlib.import_module('$module').SHA256
for name, want in pins.items():
    got = hashlib.sha256(open('pipeline/injection/models/$dir/' + name, 'rb').read()).hexdigest()
    if got != want: sys.exit('$dir/' + name + ' does not match its pin: download it again')
") || { echo "the $file is missing or wrong: run the download above" >&2; exit 1; }
  tar czf "$OUT/$file.tar.gz" -C "$R/pipeline/injection/models/$dir" model_int8.onnx tokenizer.json calibration.json
done

step "zkAPI source at its pinned commit"
eval "$(grep -E '^readonly (ZKAPI_SOURCE_COMMIT|ZKAPI_VERSION)=' "$R/policy-engine/scripts/install-zkapi-clientd.sh")"
git init -q "$W/zksrc"
git -C "$W/zksrc" fetch -q --depth 1 "$(git -C "$R" remote get-url origin)" "$ZKAPI_SOURCE_COMMIT"
git -C "$W/zksrc" checkout -q --detach FETCH_HEAD

step "Rust binaries in Ubuntu 22.04 (glibc 2.35)"
mkdir -p "$CACHE/rust"
"$ENGINE" run --rm -v "$R:/src:ro,Z" -v "$W/zksrc:/zk:ro,Z" -v "$CACHE/rust:/cache:Z" \
  docker.io/library/ubuntu:22.04 bash -euc '
    export DEBIAN_FRONTEND=noninteractive RUSTUP_HOME=/cache/rustup CARGO_HOME=/cache/cargo PATH=/cache/cargo/bin:$PATH
    apt-get update -qq && apt-get install -y -qq curl ca-certificates gcc g++ make pkg-config libssl-dev >/dev/null
    [ -x /cache/cargo/bin/cargo ] || curl -sSf https://sh.rustup.rs | sh -s -- -q -y --profile minimal --no-modify-path
    rustup -q update stable >/dev/null
    cargo build -q --release --locked --manifest-path /src/policy-engine/Cargo.toml --workspace --bins --target-dir /cache/target
    cargo build -q --release --locked --manifest-path /src/policy-engine/bridge/Cargo.toml --target-dir /cache/target-bridge
    cargo build -q --release --locked --manifest-path /zk/zkapi-walletd/Cargo.toml --bin zkapi --target-dir /cache/target-zk'
newest_glibc() { objdump -T "$1" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -1; }

step core
mkdir -p "$W/core"
cp "$CACHE/rust/target/release/"{policy-engine,wallet} "$CACHE/rust/target-bridge/release/wallet-host" \
   "$R/policy-engine/scripts/policy-engine.service" "$W/core/"
tar czf "$OUT/core.tar.gz" -C "$W/core" .

step cast
mkdir -p "$W/cast" && cp "$(command -v cast)" "$W/cast/" && tar czf "$OUT/cast.tar.gz" -C "$W/cast" .

step zkapi
z=$W/zkapi && mkdir -p "$z/bin" "$z/share/zkapi-clientd/proof-setup"
(cd "$W/zksrc/zkapi-clientd" && CGO_ENABLED=0 go build -trimpath -ldflags="-s -w -X main.version=$ZKAPI_VERSION" \
  -o "$z/bin/zkapi-clientd" ./cmd/zkapi-clientd)
cp "$CACHE/rust/target-zk/release/zkapi" "$z/bin/zkapi-walletd"
cp "$W/zksrc/zkapi-walletd/protocol/setup/v2/"* "$z/share/zkapi-clientd/proof-setup/"
tar czf "$OUT/zkapi.tar.gz" -C "$z" .

for b in "$W/core/"{policy-engine,wallet,wallet-host} "$z/bin/zkapi-walletd" "$W/cast/cast"; do
  echo "   $(basename "$b") needs $(newest_glibc "$b")"
done

step "pipeline, from HEAD, and its locked packages (no PyTorch, D209)"
mkdir -p "$W/app" && git -C "$R" archive HEAD pipeline schemas pipeline-outputs pyproject.toml README.md | tar -x -C "$W/app"
rm -rf "$W/app/pipeline/injection/models" && tar czf "$OUT/pipeline.tar.gz" -C "$W/app" .
(cd "$R" && uv export -q --frozen --no-dev --no-emit-project --emit-index-url) > "$OUT/requirements.lock"

step "headless browser"
(cd "$R" && PLAYWRIGHT_BROWSERS_PATH=$W/browsers uv run -q --no-sync python -m playwright install --only-shell chromium >/dev/null)
tar czf "$OUT/browsers.tar.gz" -C "$W/browsers" .

step garuda
(cd "$R/installer" && CGO_ENABLED=0 go build -trimpath -ldflags="-s -w" -o "$OUT/garuda" .)
uv run -q --no-project python -I "$R/installer/bundle-manifest.py" "$OUT" "$RELEASE" "$@"

step "the bundle"
tar cf "$OUT.tar" -C "$(dirname "$OUT")" "$(basename "$OUT")"
(cd "$(dirname "$OUT")" && sha256sum "$(basename "$OUT").tar" > "$(basename "$OUT").tar.sha256")
du -sh "$OUT.tar" && cat "$OUT.tar.sha256"
echo "Hand over $OUT.tar; on the other machine: tar xf garuda-$RELEASE.tar && cd garuda-$RELEASE && sudo ./garuda"
