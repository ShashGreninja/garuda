// tier: unit

package main

import (
	"crypto/ed25519"
	"crypto/sha256"
	"crypto/x509"
	"encoding/base64"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// regression: policy-engine D264
func TestEmbeddedReleaseRejectsAlteredManifest(t *testing.T) {
	oldManifest, oldSignature, oldKey := releaseManifest, releaseSignature, releasePublicKey
	t.Cleanup(func() { releaseManifest, releaseSignature, releasePublicKey = oldManifest, oldSignature, oldKey })
	pub, private, err := ed25519.GenerateKey(nil)
	if err != nil {
		t.Fatal(err)
	}
	der, err := x509.MarshalPKIXPublicKey(pub)
	if err != nil {
		t.Fatal(err)
	}
	manifest := []byte(`{"release":"garuda-v1.0.0"}`)
	encode := base64.StdEncoding.EncodeToString
	releaseManifest = encode(manifest)
	releaseSignature = encode(ed25519.Sign(private, manifest))
	releasePublicKey = encode(der)
	if got, err := embeddedManifest(); err != nil || string(got) != string(manifest) {
		t.Fatalf("valid manifest read as %q: %v", got, err)
	}
	releaseManifest = encode([]byte(`{"release":"changed"}`))
	if _, err := embeddedManifest(); err == nil {
		t.Fatal("modified manifest was accepted")
	}
}

// regression: policy-engine D264
func TestCheckBundleRejectsMissingAndCorruptPayload(t *testing.T) {
	dir := t.TempDir()
	content := []byte("core archive")
	file := filepath.Join(dir, "core.tar.gz")
	man := Manifest{Dir: dir, Components: []Component{
		{ID: "core", URL: "core.tar.gz", SHA256: fmt.Sprintf("%x", sha256.Sum256(content))},
		{ID: "ollama", URL: "https://example.invalid/ollama.tar.zst"},
	}}
	if err := checkBundle(man); err == nil || !strings.Contains(err.Error(), "core.tar.gz") {
		t.Fatalf("missing file error = %v", err)
	}
	if err := os.WriteFile(file, []byte("different"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := checkBundle(man); err == nil || !strings.Contains(err.Error(), "SHA-256") {
		t.Fatalf("corrupt file error = %v", err)
	}
	if err := os.WriteFile(file, content, 0o600); err != nil {
		t.Fatal(err)
	}
	if err := checkBundle(man); err != nil {
		t.Fatal(err)
	}
}

// regression: policy-engine D264
func TestPlatformChecksTheWalletSandboxMinimum(t *testing.T) {
	for _, tc := range []struct {
		name string
		host System
		libc string
	}{
		{"supported", System{Arch: "amd64", Family: "deb", Landlock: 4}, "glibc 2.35"},
		{"supported", System{Arch: "amd64", Family: "rpm", Landlock: 6}, "glibc 2.42"},
		{"Landlock", System{Arch: "amd64", Family: "deb", Landlock: 3}, "glibc 2.35"},
		{"glibc", System{Arch: "amd64", Family: "deb", Landlock: 4}, "glibc 2.34"},
		{"x86-64", System{Arch: "arm64", Family: "deb", Landlock: 4}, "glibc 2.42"},
		{"Debian- or Fedora-family", System{Arch: "amd64", Family: "", Landlock: 4}, "glibc 2.42"},
	} {
		err := checkPlatform(tc.host, tc.libc)
		if tc.name == "supported" {
			if err != nil {
				t.Error(err)
			}
		} else if err == nil || !strings.Contains(err.Error(), tc.name) {
			t.Errorf("%s: got %v", tc.name, err)
		}
	}
}
