// tier: unit

package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"testing"
)

// regression: policy engine D248
func TestLauncherLifecycle(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "garuda")
	if err := os.WriteFile(filepath.Join(dir, "wallet"), []byte("#!/bin/sh\nprintf '%s' \"$1\"\n"), 0700); err != nil {
		t.Fatal(err)
	}
	for range 2 {
		if err := installLauncher(path); err != nil {
			t.Fatal(err)
		}
	}
	if out, err := exec.Command(path, "--agent").Output(); err != nil || string(out) != "--agent" {
		t.Fatalf("launch: %q, %v", out, err)
	}
	if err := removeLauncher(path); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Lstat(path); !os.IsNotExist(err) {
		t.Fatalf("launcher still exists: %v", err)
	}
	if err := os.WriteFile(path, []byte("existing command"), 0700); err != nil {
		t.Fatal(err)
	}
	if err := installLauncher(path); err == nil {
		t.Fatal("replaced existing command")
	}
	if err := removeLauncher(path); err != nil {
		t.Fatal(err)
	}
	if data, err := os.ReadFile(path); err != nil || string(data) != "existing command" {
		t.Fatalf("existing command: %q, %v", data, err)
	}
}
