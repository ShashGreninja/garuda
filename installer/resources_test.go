// tier: unit
package main

import (
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// regression: policy-engine D267
func TestTemporarySwapThresholdsAndOwnership(t *testing.T) {
	const checks = `
source ./resources.sh
can_start_swap 4500000 1800000 0 3072 1024 || exit 10
if can_start_swap 4500000 1800000 0 1800 1024; then exit 11; fi
if can_start_swap 4500000 1800000 1048576 9000 1024; then exit 12; fi
if can_start_swap 8200000 1800000 0 9000 1024; then exit 13; fi
can_release_swap 65536 1000000 || exit 14
if can_release_swap 1363148 1500000; then exit 15; fi
if can_release_swap 65536 800000; then exit 16; fi
if cleanup /swapfile; then exit 17; fi
if can_release_swap 512000 1600000; then exit 18; fi
can_release_swap 512000 1600000 1048576 || exit 19
`
	if out, err := exec.Command("bash", "-c", checks).CombinedOutput(); err != nil {
		t.Fatalf("temporary swap decision check failed: %v\n%s", err, out)
	}
}

// regression: policy-engine D267
func TestBuilderSwapHelperCleansUpOnPipeClose(t *testing.T) {
	const checks = `
source ./resources.sh
exec 9>"$1"
flock 9
start() { printf '%s\n' /test/swapfile; }
cleanup() { printf 'removed %s\n' "$1"; }
hold 8192
`
	cmd := exec.Command("bash", "-c", checks, "swap-test", filepath.Join(t.TempDir(), "lock"))
	cmd.Stdin = strings.NewReader("")
	out, err := cmd.CombinedOutput()
	if err != nil || string(out) != "/test/swapfile\nremoved /test/swapfile\n" {
		t.Fatalf("temporary swap helper did not clean up after EOF: %v\n%s", err, out)
	}
}
