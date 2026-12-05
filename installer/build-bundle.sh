#!/usr/bin/env bash
# Builds Garuda's offline bundle (policy-engine D235): garuda, its manifest.json and our files in
# one folder, plus a .tar of it to hand over. The person who gets it runs `./garuda` in the
# unpacked folder. The install can download Ollama, its models, distribution packages and the
# optional coding clients. Python, the pipeline's packages and Foundry's cast come from their official
# releases here, checked against the SHA-256 each publishes, and go into the bundle.
#
#   installer/build-bundle.sh [--base-url URL]
#
# --base-url writes a manifest that downloads our files from URL instead (for when they're
# hosted); the files to upload are the same.
#
# Needs: podman (or docker: ENGINE=docker), Go, uv, git, network. The Rust
# binaries are built in an Ubuntu 22.04 container with glibc 2.35.
# Run bash installer/setup-builder.sh once. The builder fetches both classifiers together.
# Output: installer/dist/garuda-RELEASE/ and installer/dist/garuda-RELEASE.tar. Caches go in
# ~/.cache/garuda-bundle.
set -euo pipefail
R=$(cd "$(dirname "$0")/.." && pwd)
cd "$R"
source installer/builder-host.sh
ENGINE=${ENGINE:-$(builder_choose_engine)}
CACHE=${GARUDA_BUNDLE_CACHE:-$HOME/.cache/garuda-bundle}
go_version=$(builder_go_version "$R")
export PATH="$HOME/.local/share/garuda/go/$go_version/bin:$HOME/.local/share/garuda/bin:$HOME/.local/go/bin:$HOME/.local/bin:$PATH"
build_started=$SECONDS
step() { echo "== $(date +%T) $*"; }
for tool in "$ENGINE" go uv git curl objdump; do
  command -v "$tool" >/dev/null || { echo "Missing build tool: $tool. Install it before building, or use a prebuilt Garuda release." >&2; exit 1; }
done
engine_root=$(builder_engine_root "$ENGINE") || { builder_fail "Cannot access $ENGINE. Run bash installer/setup-builder.sh."; exit 1; }
builder_preflight "$CACHE" "$R/installer/dist" "$engine_root"
[[ $(GOTOOLCHAIN=local go version) == "go version go$go_version linux/amd64" ]] || { builder_fail "This builder requires Go $go_version. Run bash installer/setup-builder.sh."; exit 1; }
low_resource=0
ram_kib=$(awk '/MemTotal:/ {print $2}' /proc/meminfo)
if [[ -n $ram_kib && $ram_kib -lt 8388608 ]]; then
  CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-1}
  export GOMAXPROCS=${GOMAXPROCS:-2}
  export GOFLAGS="${GOFLAGS:-} -p=2"
  renice -n 10 -p "$$" >/dev/null 2>&1 || true
  ionice -c 2 -n 7 -p "$$" >/dev/null 2>&1 || true
  low_resource=1
  step 'Low-memory build: limiting parallel work and lowering CPU and disk priority'
fi
# Third-party releases, each checked against the SHA-256 its publisher lists.
PY_BUILD=20261201 PY_VERSION=3.14.10
PY=cpython-$PY_VERSION+$PY_BUILD-x86_64-unknown-linux-gnu-install_only.tar.gz
PY_URL=https://github.com/astral-sh/python-build-standalone/releases/download/$PY_BUILD
FOUNDRY_VERSION=1.9.0
FOUNDRY=foundry_v${FOUNDRY_VERSION}_linux_amd64.tar.gz
FOUNDRY_URL=https://github.com/foundry-rs/foundry/releases/download/v$FOUNDRY_VERSION
export PY_VERSION FOUNDRY_VERSION   # for bundle-manifest.py
# fetch URL FILE SUMS_FILE: FILE into the cache, kept only if SUMS_FILE (from the same release)
# lists its SHA-256.
fetch() {
  local want
  want=$(curl -sSfL "$1/$3" | awk -v f="$2" '{n=$2; sub(/^[*.\/]+/, "", n)} n == f {print $1}')
  [[ -n $want ]] || { echo "$2 is not in $1/$3" >&2; exit 1; }
  if [[ ! -f $CACHE/$2 ]] || ! echo "$want  $CACHE/$2" | sha256sum -c --quiet 2>/dev/null; then
    curl -sSfL -o "$CACHE/$2.part" "$1/$2"
    echo "$want  $CACHE/$2.part" | sha256sum -c --quiet || { echo "$2: SHA-256 mismatch" >&2; exit 1; }
    mv "$CACHE/$2.part" "$CACHE/$2"
  fi
}

RELEASE=${GARUDA_RELEASE_TAG:-$(date +%Y%m%d)-$(git -C "$R" rev-parse --short HEAD)}
[[ $RELEASE =~ ^[a-zA-Z0-9][a-zA-Z0-9._-]*$ ]] || { echo "Invalid release name" >&2; exit 1; }
if [[ -n ${GARUDA_RELEASE_SIGNING_KEY:-} ]]; then
  [[ -z $(git -C "$R" status --porcelain) ]] || { echo "Release builds need a clean checkout" >&2; exit 1; }
  [[ $(git -C "$R" rev-parse "refs/tags/$RELEASE^{commit}") == "$(git -C "$R" rev-parse HEAD)" ]] ||
    { echo "Check out the release tag before building" >&2; exit 1; }
  [[ $# == 0 && $(uname -m) == x86_64 ]] || { echo "Signed releases require the x86-64 local bundle" >&2; exit 1; }
fi
if [[ -n $(git -C "$R" status --porcelain -- policy-engine pipeline schemas installer pyproject.toml uv.lock) ]]; then
  echo "note: uncommitted changes; the pipeline comes from HEAD, the binaries from the working tree" >&2
fi
OUT=$R/installer/dist/garuda-$RELEASE W=$CACHE/work
mkdir -p "$CACHE"
exec 8>"$CACHE/build.lock"
flock -n 8 || { echo "Another Garuda build is using $CACHE" >&2; exit 1; }
if [[ -n $ram_kib && $ram_kib -lt 6291456 ]]; then
  swap_helper=$R/installer/resources.sh
  swap_command=(bash "$swap_helper")
  if [[ $EUID -ne 0 ]]; then swap_command=(sudo -n "${swap_command[@]}"); fi
  coproc GARUDA_SWAP { "${swap_command[@]}" hold 8192 2>/dev/null; }
  swap_pid=${GARUDA_SWAP_PID:-}
  swap_output=${GARUDA_SWAP[0]:-}
  swap_input=${GARUDA_SWAP[1]:-}
  if [[ -n $swap_pid && -n $swap_output && -n $swap_input ]] && IFS= read -r -u "$swap_output" swapfile; then
    cleanup_build_swap() {
      printf '\n' >&"$swap_input" 2>/dev/null || true
      if wait "$swap_pid" && [[ -n $swapfile ]]; then
        step 'Removed Garuda temporary swap'
      elif [[ -n $swapfile ]]; then
        printf 'Temporary swap remains. After freeing RAM, retry with: sudo bash %q cleanup %q\n' "$swap_helper" "$swapfile" >&2
      fi
    }
    trap cleanup_build_swap EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    if [[ -n $swapfile ]]; then step "Added 1 GiB of temporary swap at $swapfile"; fi
  fi
fi
rm -rf "$OUT" "$W" && mkdir -p "$OUT" "$W" "$CACHE"

step "both injection models, checked against the pipeline's pins"
if [[ ${GARUDA_CLASSIFIERS_PREFETCHED:-0} != 1 ]]; then
  HF_TOKEN= HF_TOKEN_DOCS= HF_TOKEN_WEB= uv sync --frozen
  uv run --no-sync python -I installer/fetch-classifiers.py
fi
unset HF_TOKEN HF_TOKEN_DOCS HF_TOKEN_WEB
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
if ! git -C "$R" cat-file -e "$ZKAPI_SOURCE_COMMIT^{commit}" 2>/dev/null; then
  git -C "$R" fetch -q origin "$ZKAPI_SOURCE_COMMIT"
fi
mkdir -p "$W/zksrc"
git -C "$R" archive "$ZKAPI_SOURCE_COMMIT" zkapi-clientd zkapi-walletd | tar -xf - -C "$W/zksrc"

step "Rust binaries in Ubuntu 22.04 (glibc 2.35)"
mkdir -p "$CACHE/rust"
"$ENGINE" run --rm -e "CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-}" -e "GARUDA_LOW_RESOURCE=$low_resource" -v "$R:/src:ro,Z" -v "$W/zksrc:/zk:ro,Z" -v "$CACHE/rust:/cache:Z" \
  docker.io/library/ubuntu:22.04 bash -euc '
    export DEBIAN_FRONTEND=noninteractive RUSTUP_HOME=/cache/rustup CARGO_HOME=/cache/cargo PATH=/cache/cargo/bin:$PATH
    [ -n "$CARGO_BUILD_JOBS" ] || unset CARGO_BUILD_JOBS
    if [ "$GARUDA_LOW_RESOURCE" = 1 ]; then
      renice -n 10 -p "$$" >/dev/null 2>&1 || true
      ionice -c 2 -n 7 -p "$$" >/dev/null 2>&1 || true
    fi
    apt-get update -qq && apt-get install -y -qq curl ca-certificates gcc g++ make pkg-config libssl-dev >/dev/null
    [ -x /cache/cargo/bin/cargo ] || curl -sSf https://sh.rustup.rs | sh -s -- -q -y --profile minimal --no-modify-path
    rustup -q update stable >/dev/null
    cargo build -q --release --locked --manifest-path /src/policy-engine/Cargo.toml --workspace --bins --target-dir /cache/target
    cargo build -q --release --locked --manifest-path /src/policy-engine/bridge/Cargo.toml --target-dir /cache/target-bridge
    cargo build -q --release --locked --manifest-path /zk/zkapi-walletd/Cargo.toml --bin zkapi --target-dir /cache/target-zk'
check_glibc() {
  local newest
  newest=$(objdump -T "$1" 2>/dev/null | awk 'match($0, /GLIBC_[0-9.]+/) {print substr($0, RSTART+6, RLENGTH-6)}' | sort -Vu | tail -1) || true
  [[ -n $newest ]] || return 0 # static executable or object with no glibc version dependency
  [[ $(printf '%s\n' 2.35 "$newest" | sort -V | tail -1) == 2.35 ]] ||
    { echo "$1 requires glibc $newest (release maximum is 2.35)" >&2; exit 1; }
}

step core
mkdir -p "$W/core"
cp "$CACHE/rust/target/release/"{policy-engine,wallet} "$CACHE/rust/target-bridge/release/wallet-host" \
   "$R/policy-engine/scripts/"{policy-engine.service,wallet-mcp} "$W/core/"
tar czf "$OUT/core.tar.gz" -C "$W/core" .

step "cast, from Foundry $FOUNDRY_VERSION"
fetch "$FOUNDRY_URL" "$FOUNDRY" "foundry_v${FOUNDRY_VERSION}_linux_amd64.sha256"
mkdir -p "$W/cast" && tar xzf "$CACHE/$FOUNDRY" -C "$W/cast" cast anvil && tar czf "$OUT/cast.tar.gz" -C "$W/cast" cast anvil

step zkapi
z=$W/zkapi && mkdir -p "$z/bin" "$z/share/zkapi-clientd/proof-setup"
(cd "$W/zksrc/zkapi-clientd" && CGO_ENABLED=0 go build -trimpath -ldflags="-s -w -X main.version=$ZKAPI_VERSION" \
  -o "$z/bin/zkapi-clientd" ./cmd/zkapi-clientd)
cp "$CACHE/rust/target-zk/release/zkapi" "$z/bin/zkapi-walletd"
cp "$W/zksrc/zkapi-walletd/protocol/setup/v2/"* "$z/share/zkapi-clientd/proof-setup/"
tar czf "$OUT/zkapi.tar.gz" -C "$z" .

for b in "$W/core/"{policy-engine,wallet,wallet-host} "$z/bin/zkapi-walletd" "$W/cast/"{cast,anvil}; do
  check_glibc "$b"
done

step "Python $PY_VERSION"
fetch "$PY_URL" "$PY" SHA256SUMS
cp "$CACHE/$PY" "$OUT/python.tar.gz"

step "pipeline, from HEAD, and its locked packages as wheels (no PyTorch, D236)"
mkdir -p "$W/app" && git -C "$R" archive HEAD pipeline schemas pipeline-outputs agent-skill agent-config pyproject.toml README.md | tar -x -C "$W/app"
install -D -m 0644 "$R/installer/connect-agent.py" "$W/app/installer/connect-agent.py"
rm -rf "$W/app/pipeline/injection/models" && tar czf "$OUT/pipeline.tar.gz" -C "$W/app" .
mkdir -p "$W/wheels/wheels" "$W/py" && tar xzf "$CACHE/$PY" -C "$W/py"
(cd "$R" && uv export -q --frozen --no-dev --no-emit-project --emit-index-url) > "$W/wheels/requirements.lock"
# Wheels for glibc 2.35 (Ubuntu 22.04) and older, whatever the build machine has; each is checked
# against the lock's hashes. pip takes each platform tag literally, so every level is listed.
plats=(--platform manylinux2014_x86_64 --platform manylinux2010_x86_64 --platform manylinux1_x86_64)
for v in $(seq 5 35); do plats+=(--platform "manylinux_2_${v}_x86_64"); done
"$W/py/python/bin/python3" -m pip download -q --disable-pip-version-check --require-hashes --no-deps \
  --only-binary=:all: "${plats[@]}" -d "$W/wheels/wheels" -r "$W/wheels/requirements.lock"
tar czf "$OUT/wheels.tar.gz" -C "$W/wheels" .

step "headless browser"
(cd "$R" && PLAYWRIGHT_HOST_PLATFORM_OVERRIDE=ubuntu22.04-x64 PLAYWRIGHT_BROWSERS_PATH=$W/browsers \
  uv run -q --no-sync python -m playwright install --only-shell chromium >/dev/null)
browser_shells=("$W/browsers/"chromium_headless_shell-*)
[[ ${#browser_shells[@]} -eq 1 && -x ${browser_shells[0]}/chrome-headless-shell-linux64/chrome-headless-shell ]] ||
  { echo 'Expected one bundled Playwright Chromium executable' >&2; exit 1; }
export CHROMIUM_REVISION=${browser_shells[0]##*/}
tar czf "$OUT/browsers.tar.gz" -C "$W/browsers" .
while IFS= read -r -d '' b; do
  check_glibc "$b"
done < <(find "$W/py/python" "$W/browsers" -type f \( -name '*.so*' -o -name 'python3.14' -o -name 'chrome-headless-shell' \) -print0)

step garuda
install -m 0644 "$R/installer/Connect-CodexDesktop.ps1" "$OUT/Connect-CodexDesktop.ps1"
install -m 0644 "$R/installer/Connect-AgentWindows.ps1" "$OUT/Connect-AgentWindows.ps1"
uv run -q --no-project python -I "$R/installer/bundle-manifest.py" "$OUT" "$RELEASE" "$@"
ldflags="-s -w"
if [[ -n ${GARUDA_RELEASE_SIGNING_KEY:-} ]]; then
  openssl pkey -in "$GARUDA_RELEASE_SIGNING_KEY" -pubout -outform DER -out "$W/release-key.der"
  openssl pkeyutl -sign -rawin -inkey "$GARUDA_RELEASE_SIGNING_KEY" -in "$OUT/manifest.json" -out "$W/manifest.sig"
  ldflags+=" -X main.releaseManifest=$(base64 -w0 "$OUT/manifest.json")"
  ldflags+=" -X main.releaseSignature=$(base64 -w0 "$W/manifest.sig")"
  ldflags+=" -X main.releasePublicKey=$(base64 -w0 "$W/release-key.der")"
fi
(cd "$R/installer" && CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -trimpath -ldflags="$ldflags" -o "$OUT/garuda" .)
if [[ $# == 0 ]]; then
  "$OUT/garuda" --check-bundle
fi

step "the bundle"
tar cf "$OUT.tar" -C "$(dirname "$OUT")" "$(basename "$OUT")"
(cd "$(dirname "$OUT")" && sha256sum "$(basename "$OUT").tar" > "$(basename "$OUT").tar.sha256")
du -sh "$OUT.tar" && cat "$OUT.tar.sha256"
builder_handoff "$OUT"
if [[ -n ${GARUDA_RELEASE_SIGNING_KEY:-} ]]; then
  bash "$R/installer/package-release.sh" "$OUT" "$RELEASE"
fi
printf 'Source build elapsed: %ss\n' "$((SECONDS - build_started))"
