// tier: unit
package main

import (
	"bufio"
	"bytes"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// regression: policy-engine D260
func TestChooseWalletKeystoreUsesSeparateNameForUUID(t *testing.T) {
	const uuid = "12345678-1234-1234-1234-123456789abc"
	dir := t.TempDir()
	for _, file := range []string{uuid, "savings"} {
		if err := os.WriteFile(filepath.Join(dir, file), nil, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	for _, tc := range []struct {
		name, input, wantName, wantFile string
		wantAlias                       bool
	}{
		{"UUID with invalid aliases", uuid + "\n" + uuid + "\nno.dot\nkar\n", "kar", uuid, true},
		{"existing short name", "savings\n", "savings", "savings", false},
		{"back to file selection", uuid + "\n\nsavings\n", "savings", "savings", true},
		{"end of input at the name prompt", uuid + "\n", "", "", true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			var out bytes.Buffer
			name, path, err := chooseWalletKeystore(dir, dir, bufio.NewReader(strings.NewReader(tc.input)), &out, nil)
			if tc.wantName == "" {
				if err == nil || name != "" || path != "" {
					t.Fatalf("end of input = %q, %q, %v", name, path, err)
				}
			} else if err != nil || name != tc.wantName || path != filepath.Join(dir, tc.wantFile) {
				t.Fatalf("selection = %q, %q, %v", name, path, err)
			}
			if hasPrompt := strings.Contains(out.String(), "Wallet name (1–32"); hasPrompt != tc.wantAlias {
				t.Errorf("wallet name prompt shown = %v, want %v", hasPrompt, tc.wantAlias)
			}
		})
	}
	files, err := os.ReadDir(dir)
	if err != nil || len(files) != 2 {
		t.Fatalf("selecting existing keystores changed their files: %v, %v", files, err)
	}
}

// regression: policy-engine D253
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
