// tier: unit
package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// regression: policy-engine D268
func TestBuilderHandoffWorksFromRepoRoot(t *testing.T) {
	root := t.TempDir()
	bundle := filepath.Join(root, "path with spaces", "garuda-vm-test")
	if err := os.MkdirAll(bundle, 0o755); err != nil {
		t.Fatal(err)
	}
	launcher := filepath.Join(bundle, "garuda")
	if err := os.WriteFile(launcher, []byte("#!/bin/sh\nprintf 'called %s\\n' \"$*\"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	out, err := exec.Command("bash", "-c", `source ./builder-host.sh; builder_handoff "$1"`, "test", bundle).CombinedOutput()
	if err != nil {
		t.Fatalf("handoff failed: %v: %s", err, out)
	}
	lines := strings.Split(string(out), "\n")
	if len(lines) < 5 || !strings.Contains(string(out), bundle+".tar") {
		t.Fatalf("handoff omitted the exact archive path: %s", out)
	}
	cmd := exec.Command("bash", "-c", strings.TrimSpace(lines[2]))
	cmd.Dir = root
	result, err := cmd.CombinedOutput()
	if err != nil || string(result) != "called --check-bundle\ncalled \n" {
		t.Fatalf("printed command failed from another directory: %v: %s", err, result)
	}
}

// regression: policy-engine D268
func TestSetupBuilderReusesWorkingTools(t *testing.T) {
	home := t.TempDir()
	bin := filepath.Join(home, "bin")
	if err := os.Mkdir(bin, 0o755); err != nil {
		t.Fatal(err)
	}
	mod, err := os.ReadFile("go.mod")
	if err != nil {
		t.Fatal(err)
	}
	_, version, _ := strings.Cut(string(mod), "\ngo ")
	version, _, _ = strings.Cut(version, "\n")
	for name, script := range map[string]string{
		"docker": "printf '%s\\n' \"$HOME\"", "podman": "exit 1",
		"go": "printf 'go version go" + version + " linux/amd64\\n'",
		"uv": "test \"$*\" = 'export --help'", "apt-get": "exit 95",
		"curl": "exit 95", "pipx": "exit 95", "sudo": "exit 95",
		"df":  "printf 'header\\nfs 100000 1000 99000 1%% /\\n'",
		"awk": "if [ \"$2\" = /proc/meminfo ]; then echo 10000000; else exec /usr/bin/awk \"$@\"; fi",
	} {
		if err := os.WriteFile(filepath.Join(bin, name), []byte("#!/bin/sh\n"+script+"\n"), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	cmd := exec.Command("bash", "./setup-builder.sh")
	cmd.Env = append(os.Environ(), "HOME="+home, "PATH="+bin+":"+os.Getenv("PATH"), "ENGINE=")
	if out, err := cmd.CombinedOutput(); err != nil || !strings.Contains(string(out), "ENGINE=docker") {
		t.Fatalf("setup did not reuse the working tools: %v: %s", err, out)
	}
}
