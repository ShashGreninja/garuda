#!/usr/bin/env bash
# Build and install only zkapi-clientd from the pinned upstream source.
# Run as the login user; setup-engine-user.sh invokes this through sudo -u.
set -euo pipefail

readonly ZKAPI_REPOSITORY=https://github.com/ethereum/zkapi.git
readonly ZKAPI_COMMIT=32b97d19c6ceb2c2c1b5ef99a9ecac2266467255
readonly ZKAPI_VERSION=0.1.6

for command in go git install; do
  command -v "$command" >/dev/null || {
    echo "zkAPI client install requires $command" >&2
    exit 1
  }
done

[[ ${EUID} -ne 0 ]] || {
  echo "run this helper as the login user, not root" >&2
  exit 1
}

work=$(mktemp -d "${TMPDIR:-/tmp}/zkapi-clientd.XXXXXX")
trap 'rm -rf "$work"' EXIT
source_dir=$work/source

git clone --quiet --no-checkout "$ZKAPI_REPOSITORY" "$source_dir"
git -C "$source_dir" checkout --quiet --detach "$ZKAPI_COMMIT"
actual_commit=$(git -C "$source_dir" rev-parse HEAD)
[[ $actual_commit == "$ZKAPI_COMMIT" ]] || {
  echo "zkAPI source commit mismatch: expected $ZKAPI_COMMIT, got $actual_commit" >&2
  exit 1
}

module_dir=$source_dir/zkapi-clientd
[[ -f $module_dir/go.mod ]] || {
  echo "pinned zkAPI source does not contain zkapi-clientd/go.mod" >&2
  exit 1
}

main_package=$(cd "$module_dir" && go list -f '{{if eq .Name "main"}}{{.ImportPath}}{{end}}' ./... \
  | awk '/\/zkapi-clientd$/ { print; exit }')
[[ -n $main_package ]] || {
  echo "pinned zkAPI source does not expose a zkapi-clientd Go command" >&2
  exit 1
}

client=$work/zkapi-clientd
(cd "$module_dir" && go build -trimpath -buildvcs=true \
  -ldflags="-X main.version=$ZKAPI_VERSION" -o "$client" "$main_package")
[[ -x $client ]] || {
  echo "zkapi-clientd build did not produce $client" >&2
  exit 1
}

build_info=$(go version -m "$client")
[[ $build_info == *"vcs.revision=$ZKAPI_COMMIT"* && $build_info == *"vcs.modified=false"* ]] || {
  echo "zkapi-clientd binary does not report the pinned clean source commit" >&2
  exit 1
}

reported_version=$("$client" --version)
[[ $reported_version == *"$ZKAPI_VERSION"* ]] || {
  echo "zkapi-clientd version mismatch: expected $ZKAPI_VERSION, got $reported_version" >&2
  exit 1
}

install -d "$HOME/.local/bin"
install -m 0755 "$client" "$HOME/.local/bin/zkapi-clientd"
installed_version=$("$HOME/.local/bin/zkapi-clientd" --version)
[[ $installed_version == *"$ZKAPI_VERSION"* ]] || {
  echo "installed zkapi-clientd verification failed: $installed_version" >&2
  exit 1
}

printf 'Installed and verified %s from commit %s at %s\n' \
  "$installed_version" "$ZKAPI_COMMIT" "$HOME/.local/bin/zkapi-clientd"
