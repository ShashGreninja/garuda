// tier: unit
package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"testing"
)

// regression: policy-engine D247
func TestRestrictKeystoreUsesMacOSChmod(t *testing.T) {
	path := filepath.Join(t.TempDir(), "existing wallet")
	if err := os.WriteFile(path, nil, 0o644); err != nil {
		t.Fatal(err)
	}
	if err := restrictKeystore(exec.Command, path); err != nil {
		t.Fatal(err)
	}
	info, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	if got := info.Mode().Perm(); got != 0o600 {
		t.Errorf("keystore permissions = %o, want 600", got)
	}
}
