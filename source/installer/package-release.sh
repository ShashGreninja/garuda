#!/usr/bin/env bash
set -euo pipefail
bundle=$1
tag=$2
name=garuda-linux-amd64.run
dest=$(dirname "$bundle")
key=${GARUDA_RELEASE_SIGNING_KEY:?An Ed25519 release signing key is required}
repo=${GARUDA_RELEASE_REPOSITORY:-$(git -C "$(dirname "$0")" remote get-url origin | sed -E 's#\.git$##; s#^.*github\.com[:/]##')}
[[ $repo =~ ^[a-zA-Z0-9_.-]+/[a-zA-Z0-9_.-]+$ ]] || { echo "Set GARUDA_RELEASE_REPOSITORY to OWNER/REPO: origin is not a GitHub repository" >&2; exit 1; }
[[ $tag =~ ^[a-zA-Z0-9][a-zA-Z0-9._-]*$ && $repo =~ ^[a-zA-Z0-9_.-]+/[a-zA-Z0-9_.-]+$ ]]
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
tar -cf "$work/payload.tar" -C "$bundle" .
digest=$(sha256sum "$work/payload.tar" | cut -d ' ' -f 1)
size=$(stat -c %s "$work/payload.tar")
{
  printf '#!/bin/sh\npayload_sha256=%s\npayload_size=%s\n' "$digest" "$size"
  cat <<'RUN'
set -eu
if [ "$(uname -s)/$(uname -m)" != Linux/x86_64 ]; then
    echo "Garuda requires x86-64 Linux or WSL 2." >&2
    exit 1
fi
ram_kib=$(awk '/MemTotal:/ {print $2}' /proc/meminfo)
if [ "${ram_kib:-6291456}" -lt 6291456 ]; then
    renice -n 10 -p "$$" >/dev/null 2>&1 || true
    ionice -c 2 -n 7 -p "$$" >/dev/null 2>&1 || true
fi
# Use the guest filesystem even when the artifact was downloaded under /mnt/c.
free_kib=$(df -Pk /var/tmp | awk 'NR==2 {print $4}')
if [ "${free_kib:-0}" -lt "$((payload_size / 1024 + 65536))" ]; then
    echo "Not enough free space in /var/tmp to extract Garuda." >&2
    exit 1
fi
dir=$(mktemp -d /var/tmp/garuda-release.XXXXXXXX)
trap 'rm -rf -- "$dir"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
start=$(awk '/^GARUDA_PAYLOAD$/ {print NR+1; exit}' "$0")
verify_started=$(date +%s)
if [ -z "$start" ] || [ "$(tail -n +"$start" "$0" | sha256sum | cut -d ' ' -f 1)" != "$payload_sha256" ]; then
    echo "Garuda bundle is incomplete or corrupt. Download the release again." >&2
    exit 1
fi
printf 'Verification (outer payload): %ss\n' "$(( $(date +%s) - verify_started ))"
extract_started=$(date +%s)
tail -n +"$start" "$0" | tar -xf - -C "$dir"
printf 'Bundle extraction: %ss\n' "$(( $(date +%s) - extract_started ))"
"$dir/garuda" "$@"
exit
GARUDA_PAYLOAD
RUN
  cat "$work/payload.tar"
} >"$dest/$name"
chmod 755 "$dest/$name"
(cd "$dest" && sha256sum "$name" >"$name.sha256")
openssl pkeyutl -sign -rawin -inkey "$key" -in "$dest/$name.sha256" -out "$dest/$name.sha256.sig"
openssl pkey -in "$key" -pubout -out "$dest/garuda-release.pub"

if [[ ${GARUDA_PRIVATE_BUILD:-false} == true ]]; then
  rm -f -- "$dest/install.sh"
  exit 0
fi

{
  printf '#!/bin/sh\nbase=https://github.com/%s/releases/download/%s\n' "$repo" "$tag"
  cat <<'BOOTSTRAP'
set -eu
if [ "$(uname -s)/$(uname -m)" != Linux/x86_64 ]; then
    echo "Garuda requires x86-64 Linux or WSL 2." >&2
    exit 1
fi
for command in curl openssl sha256sum; do
    command -v "$command" >/dev/null || { echo "Install $command and retry." >&2; exit 1; }
done
dir=$(mktemp -d /var/tmp/garuda-download.XXXXXXXX)
trap 'rm -rf -- "$dir"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
name=garuda-linux-amd64.run
cat >"$dir/release.pub" <<'GARUDA_PUBLIC_KEY'
BOOTSTRAP
  cat "$dest/garuda-release.pub"
  cat <<'BOOTSTRAP'
GARUDA_PUBLIC_KEY
download() {
    curl --fail --show-error --silent --location --retry 3 --proto '=https' --proto-redir '=https' \
        "$base/$1" -o "$dir/$1"
}
download "$name.sha256"
download "$name.sha256.sig"
openssl pkeyutl -verify -pubin -rawin -inkey "$dir/release.pub" \
    -in "$dir/$name.sha256" -sigfile "$dir/$name.sha256.sig"
download_started=$(date +%s)
download "$name"
printf 'Release download: %ss\n' "$(( $(date +%s) - download_started ))"
(cd "$dir" && sha256sum --strict -c "$name.sha256")
sh "$dir/$name" "$@" </dev/tty
BOOTSTRAP
} >"$dest/install.sh"
