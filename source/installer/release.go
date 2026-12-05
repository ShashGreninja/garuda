package main

import (
	"crypto/ed25519"
	"crypto/sha256"
	"crypto/x509"
	"encoding/base64"
	"encoding/hex"
	"fmt"
	"io"
	"os"
	"path/filepath"
)

// The release builder supplies these values to the linker. Developer builds use the demo
// or an explicitly supplied local manifest.
var releaseManifest, releaseSignature, releasePublicKey string

func embeddedManifest() ([]byte, error) {
	raw, err := base64.StdEncoding.DecodeString(releaseManifest)
	if err != nil {
		return nil, fmt.Errorf("decode release manifest: %w", err)
	}
	sig, err := base64.StdEncoding.DecodeString(releaseSignature)
	if err != nil {
		return nil, fmt.Errorf("decode release signature: %w", err)
	}
	der, err := base64.StdEncoding.DecodeString(releasePublicKey)
	if err != nil {
		return nil, fmt.Errorf("decode release key: %w", err)
	}
	key, err := x509.ParsePKIXPublicKey(der)
	if err != nil {
		return nil, fmt.Errorf("parse release key: %w", err)
	}
	pub, ok := key.(ed25519.PublicKey)
	if !ok || !ed25519.Verify(pub, raw, sig) {
		return nil, fmt.Errorf("Garuda release manifest signature is invalid")
	}
	return raw, nil
}

// checkBundle catches incomplete handoffs before elevation. Component fetches also verify
// their root-owned copies before the installer extracts or runs anything from them.
func checkBundle(man Manifest) error {
	for _, c := range man.Components {
		if c.URL == "" || remote(c.URL) {
			continue
		}
		name := filepath.Join(man.Dir, c.URL)
		if err := checkFile(name, c.SHA256); err != nil {
			return fmt.Errorf("%s: %w; download the complete Garuda release", c.ID, err)
		}
	}
	return nil
}

func checkFile(name, digest string) error {
	info, err := os.Stat(name)
	if err != nil {
		return err
	}
	if !info.Mode().IsRegular() {
		return fmt.Errorf("%s is not a regular file", name)
	}
	f, err := os.Open(name)
	if err != nil {
		return err
	}
	defer f.Close()
	hash := sha256.New()
	if _, err := io.Copy(hash, f); err != nil {
		return err
	}
	if hex.EncodeToString(hash.Sum(nil)) != digest {
		return fmt.Errorf("%s failed SHA-256 verification", name)
	}
	return nil
}
