#!/usr/bin/env bash
# Build and install zkAPI support from the repo's `zkapi-source` branch: zkapi-clientd (Go),
# zkapi-walletd (Rust) and the proof setup. The branch holds our patched sources; nothing is
# fetched from upstream. Network choice and funding happen later, in the wallet's onboarding.
# Run as the login user; setup-engine-user.sh invokes this through sudo -u, passing the repo.
#   install-zkapi-clientd.sh [path/to/repo]
set -euo pipefail

# The reviewed commit of the `zkapi-source` branch. Bump it in a PR when the branch changes.
readonly ZKAPI_SOURCE_COMMIT=ae9e86533240b58720bca304af5af091d93fe61e
readonly ZKAPI_VERSION=0.1.6
readonly GO_VERSION=1.25.14
readonly GO_SHA256=a21ae5633a269bcd7e90cf767e48225633795e99d831742cbf3397064fee7712
# The proof setup the companion needs, pinned here so a changed branch can't swap it.
readonly PROOF_SHA256="
c894b261a13f571d0df36be29734aabf2a8cd7162baddc5e08a50341aa076584  request.pk
8011244c99fa1a8524870906462d430fc86366b8ad821736c5fa726b479e6d97  request.vk
8e41398092fdd02b9ff86c6ccbecbd7ce2402e6f22ec162e6124d1d04fe0a668  withdrawal.pk
2a8ea7f07176e369a93d1d816124192a798d1466c99fd6dc47850ba82094b679  withdrawal.vk
c3a085a3881f8aa6fcae08c0a89c9ff021ca5daab035c9e48f20c8d67b7098e4  manifest.json"

fail() { echo "zkAPI install: $*" >&2; exit 1; }

[[ ${EUID} -ne 0 ]] || fail "run this helper as the login user, not root"
[[ $(uname -s) == Linux && $(uname -m) == x86_64 ]] || fail "only linux x86_64 is supported for now"
[[ $ZKAPI_SOURCE_COMMIT =~ ^[0-9a-f]{40}$ && $ZKAPI_SOURCE_COMMIT != 0000000000000000000000000000000000000000 ]] ||
  fail "ZKAPI_SOURCE_COMMIT is not pinned yet in $0"

REPO=${1:-$(cd "$(dirname "$0")/../.." && pwd)}
SOURCE_URL=${ZKAPI_SOURCE_URL:-$(git -C "$REPO" remote get-url origin)}
[[ -n $SOURCE_URL ]] || fail "no origin remote in $REPO; set ZKAPI_SOURCE_URL"

# sudo -u resets PATH: add the usual per-user tool locations.
export PATH="$HOME/.local/go/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"

missing=()
for c in git curl tar sha256sum cmake pkg-config cc; do
  command -v "$c" >/dev/null || missing+=("$c")
done
((${#missing[@]} == 0)) ||
  fail "missing: ${missing[*]}. On Debian/Ubuntu: sudo apt install git curl tar coreutils cmake pkg-config build-essential"

work=$(mktemp -d "${TMPDIR:-/tmp}/zkapi-install.XXXXXX")
trap 'rm -rf "$work"' EXIT

# Go: the pinned release from go.dev, checked against the hash above, if go is missing or old.
go_ok() {
  command -v go >/dev/null || return 1
  local v
  v=$(go env GOVERSION 2>/dev/null | sed 's/^go//')
  [[ $(printf '%s\n1.25.0\n' "$v" | sort -V | head -1) == 1.25.0 ]]
}
if ! go_ok; then
  echo "Installing Go $GO_VERSION to ~/.local/go"
  tarball=$work/go.tar.gz
  curl -fsSL "https://go.dev/dl/go${GO_VERSION}.linux-amd64.tar.gz" -o "$tarball"
  echo "$GO_SHA256  $tarball" | sha256sum --check --quiet - || fail "Go download failed its checksum"
  rm -rf "$HOME/.local/go"
  install -d "$HOME/.local"
  tar -C "$HOME/.local" -xzf "$tarball"
  go_ok || fail "Go $GO_VERSION did not install"
fi

# Rust: the wallet build already needs it; install with rustup only if cargo is missing.
if ! command -v cargo >/dev/null; then
  echo "Installing Rust with rustup"
  curl -fsSL https://static.rust-lang.org/rustup/dist/x86_64-unknown-linux-gnu/rustup-init -o "$work/rustup-init"
  expected=$(curl -fsSL https://static.rust-lang.org/rustup/dist/x86_64-unknown-linux-gnu/rustup-init.sha256 | cut -d' ' -f1)
  echo "$expected  $work/rustup-init" | sha256sum --check --quiet - || fail "rustup download failed its checksum"
  chmod +x "$work/rustup-init"
  "$work/rustup-init" -y --profile minimal --no-modify-path
  command -v cargo >/dev/null || fail "cargo did not install"
fi

# Source: exactly the pinned commit of the zkapi-source branch.
echo "Fetching zkapi-source at $ZKAPI_SOURCE_COMMIT"
src=$work/src
git init --quiet "$src"
git -C "$src" fetch --quiet --depth 1 "$SOURCE_URL" "$ZKAPI_SOURCE_COMMIT" ||
  fail "could not fetch $ZKAPI_SOURCE_COMMIT from $SOURCE_URL (check your GitHub access)"
git -C "$src" checkout --quiet --detach FETCH_HEAD
[[ $(git -C "$src" rev-parse HEAD) == "$ZKAPI_SOURCE_COMMIT" ]] || fail "source commit mismatch"
[[ -d $src/zkapi-clientd && -d $src/zkapi-walletd ]] || fail "the source commit lacks zkapi-clientd/ or zkapi-walletd/"

proofs=$src/zkapi-walletd/protocol/setup/v2
(cd "$proofs" && sha256sum --check --strict --quiet <<<"${PROOF_SHA256#$'\n'}") ||
  fail "proof setup does not match the pinned hashes"

echo "Building zkapi-clientd (Go). This can take a few minutes."
(cd "$src/zkapi-clientd" && CGO_ENABLED=0 go build -trimpath \
  -ldflags="-s -w -X main.version=$ZKAPI_VERSION" -o "$work/zkapi-clientd" ./cmd/zkapi-clientd)
echo "Building zkapi-walletd (Rust). This can take several minutes."
(cd "$src/zkapi-walletd" && cargo build --quiet --release --locked --bin zkapi --target-dir "$work/target")

# Old binaries and proof files go first, so nothing stale survives a reinstall or upgrade.
# Only what this script installs: config, keys and wallet state in ~/.config/zkapi-clientd stay.
rm -f "$HOME/.local/bin/zkapi-clientd" "$HOME/.local/bin/zkapi-walletd"
rm -rf "$HOME/.local/share/zkapi-clientd/proof-setup"
install -d -m 0755 "$HOME/.local/bin" "$HOME/.local/share/zkapi-clientd/proof-setup"
install -m 0755 "$work/zkapi-clientd" "$HOME/.local/bin/zkapi-clientd"
install -m 0755 "$work/target/release/zkapi" "$HOME/.local/bin/zkapi-walletd"
install -m 0644 "$proofs"/* "$HOME/.local/share/zkapi-clientd/proof-setup/"

reported=$("$HOME/.local/bin/zkapi-clientd" --version)
[[ $reported == "zkapi-clientd $ZKAPI_VERSION" ]] || fail "installed client reports '$reported', expected $ZKAPI_VERSION"

printf 'Installed %s, zkapi-walletd and the proof setup from %s.\n' "$reported" "$ZKAPI_SOURCE_COMMIT"
echo "Choose a network and fund zkAPI in the wallet: its first-run onboarding, or F7 later."
