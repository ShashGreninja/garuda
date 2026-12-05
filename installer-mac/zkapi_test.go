// tier: unit
package main

import (
	"os"
	"path/filepath"
	"testing"
)

func TestZKAPIInstallerChecksProfileBeforeEnablingMode(t *testing.T) {
	const saved = "Configuration: saved.\n"
	const sepolia = "zkAPI network: sepolia\n"
	const socks = "Transport: SOCKS5 proxy enabled\n"
	for status, want := range map[string]bool{
		saved + sepolia + socks:                       true,
		saved + sepolia + "Transport: direct HTTPS\n": false,
		saved + "zkAPI network: mainnet\n" + socks:    false,
		"Configuration: not configured.\n":            false,
	} {
		if got := approvedZKAPIProfile(status); got != want {
			t.Errorf("approvedZKAPIProfile(%q) = %v, want %v", status, got, want)
		}
	}

	home := t.TempDir()
	native := filepath.Join(home, "Library", "Application Support", "zkapi-clientd")
	legacy := filepath.Join(home, ".config", "zkapi-clientd")
	if got, err := zkapiProfile(home); got != native || err != nil {
		t.Fatalf("fresh profile = %q, %v", got, err)
	}
	if err := os.MkdirAll(legacy, 0o700); err != nil {
		t.Fatal(err)
	}
	if got, err := zkapiProfile(home); got != legacy || err != nil {
		t.Fatalf("existing profile = %q, %v", got, err)
	}
}

// regression: policy-engine D248
func TestSavedProfileWithoutSepoliaCredentialCanResume(t *testing.T) {
	dir := t.TempDir()
	if hasSepoliaPassword(dir, os.Getuid()) {
		t.Fatal("accepted a profile with no saved Sepolia credential")
	}
	path := filepath.Join(dir, "sepolia-password")
	if err := os.WriteFile(path, []byte("test fixture\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	if !hasSepoliaPassword(dir, os.Getuid()) {
		t.Fatal("rejected the owner-only credential")
	}
	if err := os.Chmod(path, 0o644); err != nil {
		t.Fatal(err)
	}
	if hasSepoliaPassword(dir, os.Getuid()) {
		t.Fatal("accepted a credential readable by other users")
	}
}

func TestZKAPIBundleRequiresExecutableProgramsAndProofFiles(t *testing.T) {
	root := t.TempDir()
	proofs := filepath.Join(root, "share", "zkapi-clientd", "proof-setup")
	for _, dir := range []string{filepath.Join(root, "bin"), proofs} {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	for _, name := range []string{"zkapi-clientd", "zkapi-walletd"} {
		if err := os.WriteFile(filepath.Join(root, "bin", name), []byte("program"), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	for _, name := range []string{"request.pk", "request.vk", "withdrawal.pk", "withdrawal.vk", "manifest.json"} {
		if err := os.WriteFile(filepath.Join(proofs, name), []byte("proof asset"), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	if err := checkZKAPIBundle(root); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(filepath.Join(proofs, "request.vk")); err != nil {
		t.Fatal(err)
	}
	if err := checkZKAPIBundle(root); err == nil {
		t.Fatal("accepted missing proof file")
	}
}
