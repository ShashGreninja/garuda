#!/usr/bin/env bash
# Runs Garuda's real install and uninstall (container_test.go) as root in throwaway Debian and
# Fedora containers. Needs podman (or docker: ENGINE=docker) and network for apt and dnf.
set -euo pipefail
cd "$(dirname "$0")"
ENGINE=${ENGINE:-podman}
BIN=$(mktemp -d)
trap 'rm -rf "$BIN"' EXIT
CGO_ENABLED=0 go test -c -o "$BIN/garuda.test" .
for image in docker.io/library/debian:13 registry.fedoraproject.org/fedora:44; do
  echo "== $image"
  "$ENGINE" run --rm -v "$BIN:/t:ro,Z" -e GARUDA_CONTAINER=1 "$image" \
    /t/garuda.test -test.run 'TestContainer' -test.v
done
