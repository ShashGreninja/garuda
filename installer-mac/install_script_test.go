// tier: unit
package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// regression: policy-engine D257
func TestInstallScriptChecksPrerequisitesAndBundleBeforeSudo(t *testing.T) {
	script, err := os.ReadFile("install.sh")
	if err != nil {
		t.Fatal(err)
	}
	repo := t.TempDir()
	bin := filepath.Join(repo, "bin")
	installer := filepath.Join(repo, "installer-mac")
	for _, dir := range []string{bin, installer} {
		if err := os.Mkdir(dir, 0o700); err != nil {
			t.Fatal(err)
		}
	}
	entry := filepath.Join(installer, "install.sh")
	if err := os.WriteFile(entry, script, 0o700); err != nil {
		t.Fatal(err)
	}
	for file, contents := range map[string]string{
		filepath.Join(bin, "uname"):        "echo Darwin",
		filepath.Join(bin, "xcode-select"): "exit 0",
		filepath.Join(bin, "xcrun"):        "test \"$MISSING_XCODE\" = no",
		filepath.Join(bin, "go"):           "exit 0",
		filepath.Join(bin, "git"):          "exit 0",
		filepath.Join(bin, "cargo"):        "exit 0",
		filepath.Join(bin, "rustc"):        "exit 0",
		filepath.Join(bin, "uv"): `
test "$PWD" -ef "$TEST_REPO"
case "$*" in
    *pipeline.injection.download*) test "$INJECTION_MODEL_DIR" = "$PWD/pipeline/injection/models/injection_classifier" ;;
    *pipeline.injection.web_download*) test "$WEB_INJECTION_MODEL_DIR" = "$PWD/pipeline/injection/models/web_classifier" ;;
esac
printf 'uv %s\n' "$*" >> "$TRACE"
`,
		filepath.Join(installer, "build-bundle.sh"): `
test "$PWD" -ef "$TEST_REPO"
test "$#" -eq 0
printf 'build\n' >> "$TRACE"
cd "$GARUDA_BUNDLE_DIST"
bundle=garuda-test-darwin-arm64-maximum
mkdir "$bundle"
printf '#!/bin/sh\nexit 0\n' > "$bundle/garuda"
chmod +x "$bundle/garuda"
printf '{}\n' > "$bundle/manifest.json"
tar -cf "$bundle.tar" "$bundle"
shasum -a 256 "$bundle.tar" > "$bundle.tar.sha256"
rm -rf "$bundle"
if test "$CORRUPT_BUNDLE" = yes; then printf corrupt >> "$bundle.tar"; fi
`,
		filepath.Join(bin, "sudo"): `
test "$*" = ./garuda
test -x ./garuda
test -f ./manifest.json
printf 'sudo ./garuda\n' >> "$TRACE"
`,
	} {
		if err := os.WriteFile(file, []byte("#!/bin/sh\nset -e\n"+contents+"\n"), 0o700); err != nil {
			t.Fatal(err)
		}
	}

	const beforeSudo = "uv sync --locked\n" +
		"uv run --no-sync python -m pipeline.injection.download --anonymous-first\n" +
		"uv run --no-sync python -m pipeline.injection.web_download --anonymous-first\nbuild\n"
	cases := []struct {
		name, missingXcode, corrupt, output, trace string
	}{
		{"valid", "no", "no", "", beforeSudo + "sudo ./garuda\n"},
		{"bad checksum", "no", "yes", "FAILED", beforeSudo},
		{"missing Xcode tools", "yes", "no", "xcode-select --install", ""},
	}
	if os.Geteuid() == 0 {
		cases = cases[:1]
		cases[0].output = "Run this script as your regular user"
		cases[0].trace = ""
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			trace := filepath.Join(t.TempDir(), "trace")
			cmd := exec.Command(entry)
			cmd.Dir = installer
			cmd.Env = append(os.Environ(), "PATH="+bin+":/usr/bin:/bin",
				"TRACE="+trace, "TEST_REPO="+repo, "MISSING_XCODE="+tc.missingXcode, "CORRUPT_BUNDLE="+tc.corrupt)
			out, err := cmd.CombinedOutput()
			if tc.output == "" && err != nil || tc.output != "" && (err == nil || !strings.Contains(string(out), tc.output)) {
				t.Fatalf("unexpected installer result: %v\n%s", err, out)
			}
			got, err := os.ReadFile(trace)
			if err != nil && !os.IsNotExist(err) {
				t.Fatal(err)
			}
			if string(got) != tc.trace {
				t.Errorf("invocations:\n%s\nwant:\n%s", got, tc.trace)
			}
		})
	}
}
