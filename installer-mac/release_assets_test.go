// tier: unit
package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// regression: policy-engine D255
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

// regression: policy-engine D256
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

// regression: policy-engine D262
func TestBundleIgnoresAnOldOfficeImage(t *testing.T) {
	root := t.TempDir()
	assets := filepath.Join(root, "assets")
	if err := os.Mkdir(assets, 0o700); err != nil {
		t.Fatal(err)
	}
	// Four supported assets have valid sidecars. The legacy image deliberately has none.
	const digest = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
	for _, name := range []string{"python.tar.gz", "foundry.tar.gz", "tor.tar.gz", "Ollama-darwin.zip"} {
		if err := os.WriteFile(filepath.Join(assets, name), nil, 0o600); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(assets, name+".sha256"), []byte(digest+"\n"), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.WriteFile(filepath.Join(assets, "LibreOffice.dmg"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	for name, script := range map[string]string{
		"uname": `case $1 in -s) echo Darwin ;; -m) echo arm64 ;; esac`,
		"git":   `echo test`,
		"tar": `
set -eu
test "$1" = -xzf
test "$2" = "$GARUDA_BUNDLE_DIST/assets/foundry.tar.gz"
set -- "$GARUDA_BUNDLE_DIST"/.build.*/garuda-*
test "$#" -eq 1
test -f "$1/python.tar.gz"
test -f "$1/Ollama-darwin.zip"
test ! -e "$1/LibreOffice.dmg"
echo "staged known archives only"
exit 23
`,
	} {
		if err := os.WriteFile(filepath.Join(root, name), []byte("#!/bin/sh\n"+script+"\n"), 0o700); err != nil {
			t.Fatal(err)
		}
	}
	cmd := exec.Command("./build-bundle.sh", assets)
	cmd.Env = append(os.Environ(), "PATH="+root+":"+os.Getenv("PATH"), "GARUDA_BUNDLE_DIST="+root)
	out, err := cmd.CombinedOutput()
	exit, ok := err.(*exec.ExitError)
	if !ok || exit.ExitCode() != 23 || !strings.Contains(string(out), "staged known archives only") {
		t.Fatalf("unexpected build: %v\n%s", err, out)
	}

	cmd = exec.Command("./build-bundle.sh", "--with-libreoffice")
	cmd.Env = append(os.Environ(), "PATH="+root+":"+os.Getenv("PATH"), "GARUDA_BUNDLE_DIST="+root)
	out, err = cmd.CombinedOutput()
	exit, ok = err.(*exec.ExitError)
	if !ok || exit.ExitCode() != 2 || strings.Contains(string(out), "--with-libreoffice") {
		t.Fatalf("unexpected result from removed flag: %v\n%s", err, out)
	}
}
