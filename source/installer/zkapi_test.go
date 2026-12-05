// tier: unit
package main

import (
	"errors"
	"strings"
	"testing"
)

// regression: policy-engine D248
func TestZkapiReadinessRequiresVerifiedClient(t *testing.T) {
	if err := zkapiReadiness("Stopped. Your saved configuration and wallet state are preserved.\n", nil, true); err == nil {
		t.Fatal("interrupted password entry reported readiness")
	}
	if err := zkapiReadiness("\nConfiguration ready.\n", errors.New("client failed"), false); err == nil {
		t.Fatal("a client failure reported readiness")
	}
	if err := zkapiReadiness("Deposit amount in USD (network fees are extra): ", nil, true); err == nil || !strings.Contains(err.Error(), "Funding is pending") {
		t.Fatalf("an authenticated client without a deposit should report pending funding: %v", err)
	}
	if err := zkapiReadiness("\nConfiguration ready.\n", nil, false); err != nil {
		t.Fatalf("verified configuration was rejected: %v", err)
	}
}
