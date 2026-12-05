// tier: unit
package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// regression: policy-engine D249
func TestReleaseAssetUsesOnlyVerifiedDownloadsAndCache(t *testing.T) {
	cmd := exec.Command("/bin/bash", "-euo", "pipefail", "-c", `
source ./release-assets.sh
root=$1
cache="$root/cache"
dest="$root/output"
mkdir "$dest"
digest=$(printf 'release archive' | shasum -a 256 | awk '{print $1}')

curl() {
    local output
    while [[ $# -gt 1 ]]; do
        if [[ $1 == --output ]]; then
            output=$2
            shift
        fi
        shift
    done
    printf '%s\n' "$1" >> "$root/requests"
    if [[ $1 == https://test/valid ]]; then
        printf 'release archive' > "$output"
    else
        printf 'corrupt archive' > "$output"
    fi
}

fetch_release_asset "$cache" "$dest" asset "$digest" https://test/corrupt https://test/valid
asset_matches "$dest/asset" "$digest"
[[ $(cat "$root/requests") == $'https://test/corrupt\nhttps://test/valid' ]]

fetch_release_asset "$cache" "$dest" asset "$digest" https://test/unused
[[ $(wc -l < "$root/requests") -eq 2 ]]

printf 'bad cache entry' > "$cache/$digest/asset"
mkdir "$root/second"
if fetch_release_asset "$cache" "$root/second" asset "$digest" https://test/corrupt; then
    echo "accepted a corrupt cache entry or download" >&2
    exit 1
fi
[[ ! -e "$root/second/asset" ]]
`, "release-assets-test", t.TempDir())
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("%v\n%s", err, out)
	}
}

// regression: policy-engine D250
func TestDefaultBundleIncludesMaximumOnAppleSilicon(t *testing.T) {
	dir := t.TempDir()
	for name, script := range map[string]string{
		"uname": "case $1 in -s) echo Darwin ;; -m) echo \"$BUNDLE_TEST_MACHINE\" ;; esac",
		"date":  "echo 20000101",
		"git":   "echo test",
	} {
		if err := os.WriteFile(filepath.Join(dir, name), []byte("#!/bin/sh\n"+script+"\n"), 0o700); err != nil {
			t.Fatal(err)
		}
	}
	// Reserve both names so the test can read the chosen name before any downloads.
	for _, name := range []string{"arm64", "arm64-maximum", "amd64", "amd64-maximum"} {
		path := filepath.Join(dir, "garuda-20000101-test-darwin-"+name+".tar")
		if err := os.WriteFile(path, nil, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	for _, tc := range []struct{ machine, bundle string }{
		{"arm64", "arm64-maximum"},
		{"x86_64", "amd64"},
	} {
		t.Run(tc.machine, func(t *testing.T) {
			cmd := exec.Command("./build-bundle.sh")
			cmd.Env = append(os.Environ(), "PATH="+dir+":"+os.Getenv("PATH"),
				"GARUDA_BUNDLE_DIST="+dir, "BUNDLE_TEST_MACHINE="+tc.machine)
			out, err := cmd.CombinedOutput()
			if err == nil || !strings.Contains(string(out), "darwin-"+tc.bundle+".tar before rebuilding") {
				t.Fatalf("unexpected default build: %v\n%s", err, out)
			}
		})
	}
}
