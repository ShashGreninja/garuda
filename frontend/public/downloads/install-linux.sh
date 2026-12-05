#!/usr/bin/env bash
set -euo pipefail

site=${1:?Pass the Garuda website origin}
bundle=garuda-linux-amd64.tar
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

cd "$work"
curl -fsSLo "$bundle" "$site/downloads/$bundle"
curl -fsSLo "$bundle.sha256" "$site/downloads/$bundle.sha256"
sha256sum --check "$bundle.sha256"
mkdir unpacked
tar -xf "$bundle" --strip-components=1 -C unpacked
cd unpacked
sudo ./garuda
