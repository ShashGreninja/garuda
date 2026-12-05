// tier: unit
package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func installScriptFixture(t *testing.T) (repo, entry string) {
	t.Helper()
	script, err := os.ReadFile("install.sh")
	if err != nil {
		t.Fatal(err)
	}
	repo = t.TempDir()
	bin := filepath.Join(repo, "bin")
	installer := filepath.Join(repo, "installer-mac")
	for _, dir := range []string{bin, installer} {
		if err := os.Mkdir(dir, 0o700); err != nil {
			t.Fatal(err)
		}
	}
	entry = filepath.Join(installer, "install.sh")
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
/usr/bin/shasum -a 256 "$bundle.tar" > "$bundle.tar.sha256"
rm -rf "$bundle"
if test "$CORRUPT_BUNDLE" = yes; then printf corrupt >> "$bundle.tar"; fi
`,
		filepath.Join(bin, "shasum"): `
printf 'verify\n' >> "$TRACE"
exec /usr/bin/shasum "$@"
`,
		filepath.Join(bin, "tar"): `
if test "$1" = -xf; then printf 'extract\n' >> "$TRACE"; fi
exec /usr/bin/tar "$@"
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
	return repo, entry
}

const installerBuildTrace = "uv sync --locked\n" +
	"uv run --no-sync python -m pipeline.injection.download --anonymous-first\n" +
	"uv run --no-sync python -m pipeline.injection.web_download --anonymous-first\nbuild\nverify\n"

func runInstallScript(t *testing.T, repo, entry, missingXcode, corrupt, dist string, args ...string) (string, string, error) {
	t.Helper()
	trace := filepath.Join(t.TempDir(), "trace")
	cmd := exec.Command(entry, args...)
	cmd.Dir = filepath.Dir(entry)
	cmd.Env = append(os.Environ(), "PATH="+filepath.Join(repo, "bin")+":/usr/bin:/bin",
		"TRACE="+trace, "TEST_REPO="+repo, "MISSING_XCODE="+missingXcode,
		"CORRUPT_BUNDLE="+corrupt, "GARUDA_BUNDLE_DIST="+dist)
	out, runErr := cmd.CombinedOutput()
	got, err := os.ReadFile(trace)
	if err != nil && !os.IsNotExist(err) {
		t.Fatal(err)
	}
	return string(out), string(got), runErr
}

// regression: policy-engine D257
func TestInstallScriptChecksPrerequisitesAndBundleBeforeSudo(t *testing.T) {
	repo, entry := installScriptFixture(t)
	cases := []struct {
		name, missingXcode, corrupt, output, trace string
	}{
		{"valid", "no", "no", "", installerBuildTrace + "extract\nsudo ./garuda\n"},
		{"bad checksum", "no", "yes", "FAILED", installerBuildTrace},
		{"missing Xcode tools", "yes", "no", "xcode-select --install", ""},
	}
	if os.Geteuid() == 0 {
		cases = cases[:1]
		cases[0].output = "Run this script as your regular user"
		cases[0].trace = ""
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			out, trace, err := runInstallScript(t, repo, entry, tc.missingXcode, tc.corrupt, "")
			if tc.output == "" && err != nil || tc.output != "" && (err == nil || !strings.Contains(out, tc.output)) {
				t.Fatalf("unexpected installer result: %v\n%s", err, out)
			}
			if trace != tc.trace {
				t.Errorf("invocations:\n%s\nwant:\n%s", trace, tc.trace)
			}
		})
	}
}

func TestInstallScriptBuildOnly(t *testing.T) {
	if os.Geteuid() == 0 {
		t.Skip("install.sh requires a regular user")
	}
	const archive = "garuda-test-darwin-arm64-maximum.tar"
	const checksum = archive + ".sha256"
	cases := []struct {
		name, customDist, corrupt, existing, failure string
	}{
		{name: "default output", corrupt: "no"},
		{name: "custom output", customDist: "build output", corrupt: "no"},
		{name: "bad checksum", corrupt: "yes", failure: "SHA-256 verification FAILED"},
		{name: "existing archive", corrupt: "no", existing: archive, failure: "Release file already exists"},
		{name: "existing checksum", corrupt: "no", existing: checksum, failure: "Release file already exists"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			repo, entry := installScriptFixture(t)
			dist := filepath.Join(repo, tc.customDist)
			if tc.customDist == "" {
				dist = filepath.Join(repo, "installer-mac", "dist")
			}
			if tc.existing != "" {
				if err := os.Mkdir(dist, 0o700); err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(filepath.Join(dist, tc.existing), []byte("previous release"), 0o600); err != nil {
					t.Fatal(err)
				}
			}

			out, trace, err := runInstallScript(t, repo, entry, "no", tc.corrupt, tc.customDist, "--build-only")
			if trace != installerBuildTrace {
				t.Errorf("invocations:\n%s\nwant:\n%s", trace, installerBuildTrace)
			}
			files, readErr := os.ReadDir(dist)
			if readErr != nil {
				t.Fatal(readErr)
			}
			if tc.failure != "" {
				if err == nil || !strings.Contains(out, tc.failure) {
					t.Fatalf("expected %q: %v\n%s", tc.failure, err, out)
				}
				if tc.existing == "" {
					if len(files) != 0 {
						t.Fatalf("unexpected files after failure: %v", files)
					}
					return
				}
				if len(files) != 1 || files[0].Name() != tc.existing {
					t.Fatalf("expected only the existing release file: %v", files)
				}
				got, err := os.ReadFile(filepath.Join(dist, tc.existing))
				if err != nil || string(got) != "previous release" {
					t.Fatalf("existing release file changed: %q, %v", got, err)
				}
				return
			}

			if err != nil || len(files) != 2 || files[0].Name() != archive || files[1].Name() != checksum {
				t.Fatalf("unexpected build result: %v, %v\n%s", err, files, out)
			}
			for _, name := range []string{archive, checksum} {
				path := filepath.Join(dist, name)
				if !strings.Contains(out, path+"\n") {
					t.Errorf("missing published path %s in output:\n%s", path, out)
				}
			}
			verify := exec.Command("/usr/bin/shasum", "-a", "256", "-c", checksum)
			verify.Dir = dist
			if got, err := verify.CombinedOutput(); err != nil {
				t.Fatalf("published checksum failed: %v\n%s", err, got)
			}
		})
	}
}
