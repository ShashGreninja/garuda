#!/usr/bin/env bash
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo"
source installer/builder-host.sh
go_version=$(builder_go_version "$repo")
go_dir=$HOME/.local/share/garuda/go/$go_version
export PATH="$go_dir/bin:$HOME/.local/share/garuda/bin:$HOME/.local/go/bin:$HOME/.local/bin:$PATH"
cache=${GARUDA_BUNDLE_CACHE:-$HOME/.cache/garuda-bundle}
engine=${ENGINE:-$(builder_choose_engine)}
case $engine in podman|docker) ;; *) builder_fail 'ENGINE must be podman or docker.'; exit 1;; esac
storage=$(builder_engine_root "$engine" 2>/dev/null) || {
  case $engine in podman) storage=${XDG_DATA_HOME:-$HOME/.local/share}/containers;; docker) storage=/var/lib/docker;; esac
}
builder_preflight "$cache" installer/dist "$storage"

packages=()
case $engine in podman) engine_package=podman;; docker) engine_package=docker.io;; esac
command -v "$engine" >/dev/null || packages+=("$engine_package")
command -v curl >/dev/null || packages+=(curl)
command -v objdump >/dev/null || packages+=(binutils)
command -v git >/dev/null || packages+=(git)
if ! uv export --help >/dev/null 2>&1 && ! command -v pipx >/dev/null; then packages+=(pipx); fi
if [[ $(GOTOOLCHAIN=local go version 2>/dev/null || true) != "go version go$go_version linux/amd64" ]] && ! command -v jq >/dev/null; then packages+=(jq); fi
if ((${#packages[@]})); then
  command -v apt-get >/dev/null || { builder_fail "Install these builder packages with your distro package manager: ${packages[*]}"; exit 1; }
  admin=()
  if ((EUID != 0)); then admin=(sudo); fi
  "${admin[@]}" apt-get update
  "${admin[@]}" apt-get install --no-install-recommends -y "${packages[@]}"
fi
storage=$(builder_engine_root "$engine") || { builder_fail "$engine is installed but unavailable to this account. Start it or select a usable engine with ENGINE=podman or ENGINE=docker."; exit 1; }
builder_preflight "$cache" installer/dist "$storage"
if ! uv export --help >/dev/null 2>&1; then
  PIPX_HOME="$HOME/.local/share/garuda/pipx" PIPX_BIN_DIR="$HOME/.local/share/garuda/bin" \
    pipx install --pip-args=--only-binary=:all: uv
fi
uv export --help >/dev/null
if [[ $(GOTOOLCHAIN=local go version 2>/dev/null || true) != "go version go$go_version linux/amd64" ]]; then
  work=$(mktemp -d "$HOME/.garuda-go.XXXXXXXX")
  trap 'rm -rf -- "$work"' EXIT
  archive=go$go_version.linux-amd64.tar.gz
  curl -fsSL 'https://go.dev/dl/?mode=json&include=all' -o "$work/releases.json"
  checksum=$(jq -er --arg name "$archive" '.[] | .files[] | select(.filename == $name) | .sha256' "$work/releases.json")
  curl -fsSL "https://go.dev/dl/$archive" -o "$work/$archive"
  printf '%s  %s\n' "$checksum" "$work/$archive" | sha256sum -c -
  tar -xzf "$work/$archive" -C "$work"
  mkdir -p "$(dirname "$go_dir")"
  [[ ! -e $go_dir ]] || { builder_fail "$go_dir already exists but does not contain usable Go $go_version."; exit 1; }
  mv -T "$work/go" "$go_dir"
fi
printf 'Builder ready. Run: ENGINE=%s bash installer/build-bundle.sh\n' "$engine"
