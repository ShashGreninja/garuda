#!/usr/bin/env bash
# Shared source-builder checks. Sourced by setup and the actual build.

builder_fail() { echo "$*" >&2; return 1; }

builder_engine_root() {
  case $1 in
    podman) podman info --format '{{.Store.GraphRoot}}' ;;
    docker) docker info --format '{{.DockerRootDir}}' ;;
    *) return 1 ;;
  esac
}

builder_choose_engine() {
  local engine
  for engine in podman docker; do
    if builder_engine_root "$engine" >/dev/null 2>&1; then printf '%s\n' "$engine"; return; fi
  done
  printf '%s\n' podman
}

builder_preflight() {
  local cache=$1 output=$2 engine_storage=$3 target free ram
  [[ $(uname -s)/$(uname -m) == Linux/x86_64 ]] || { builder_fail 'Use an x86-64 Linux builder.'; return 1; }
  ram=$(awk '$1 == "MemTotal:" {print $2; exit}' /proc/meminfo)
  [[ ${ram:-0} -ge 4194304 ]] || { builder_fail 'Source builds require 4 GiB of RAM. Use a prebuilt installer.'; return 1; }
  for target in "$PWD" "$cache" "$output" "$engine_storage" "${TMPDIR:-/tmp}"; do
    [[ -n $target ]] || { builder_fail 'Could not determine a builder storage path.'; return 1; }
    while [[ ! -d $target ]]; do target=$(dirname -- "$target"); done
    free=$(df -Pm -- "$target" | awk 'NR == 2 {print $4}')
    [[ ${free:-0} -ge 8192 ]] || { builder_fail "Source builds need 8 GiB free at $target (found ${free:-0} MiB). Use a prebuilt installer."; return 1; }
  done
}

builder_go_version() { awk '$1 == "go" {print $2; exit}' "$1/installer/go.mod"; }

builder_handoff() {
  printf '\nVerify and run here:\n  %q --check-bundle && %q\n' "$1/garuda" "$1/garuda"
  printf 'Archive to copy to the VM: %s.tar\n' "$1"
  printf 'In the VM, from the directory containing the copied archive:\n  tar -xf %q && cd %q && ./garuda\n' "${1##*/}.tar" "${1##*/}"
}
