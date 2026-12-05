package zkapi

import (
	"context"
	"errors"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/ethereum/zkapi/zkapi-clientd/internal/uds"
)

func TestCompanionRequestUsesUDSAndBearerAuthentication(t *testing.T) {
	dir, err := os.MkdirTemp("", "zkapi-companion-uds-")
	if err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(dir)
	if err := os.Chmod(dir, 0700); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(dir, "walletd.sock")
	listener, err := uds.Listen(path)
	if err != nil {
		t.Fatal(err)
	}
	seen := make(chan bool, 4)
	expected := []struct{ method, path string }{
		{http.MethodGet, "/oa/v1/status"},
		{http.MethodPost, "/oa/v1/lease"},
		{http.MethodPost, "/wallet/settle"},
		{http.MethodGet, "/wallet/status"},
	}
	server := &http.Server{Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		valid := false
		for _, route := range expected {
			if r.Method == route.method && r.URL.Path == route.path {
				valid = true
				break
			}
		}
		seen <- valid && r.Header.Get("Authorization") == "Bearer "+testBridgeToken
		_, _ = io.WriteString(w, `{"ok":true}`)
	})}
	done := make(chan error, 1)
	go func() { done <- server.Serve(listener) }()
	client, err := New(Config{ClientSocketPath: path, BridgeToken: testBridgeToken, Network: "mainnet", HTTPClient: &http.Client{Transport: http.DefaultTransport}, KeyReuseWindow: 0})
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	for _, route := range expected {
		result, err := client.request(ctx, route.method, route.path, nil)
		if err != nil || string(result) != `{"ok":true}` {
			t.Fatalf("request %s %s result %s, err %v", route.method, route.path, result, err)
		}
		if !<-seen {
			t.Fatalf("companion request %s %s omitted its route or Bearer token", route.method, route.path)
		}
	}
	_ = server.Close()
	<-done
}

func TestClientRequiresCompanionSocketAndHasNoTCPDefault(t *testing.T) {
	_, err := New(Config{ClientURL: "http://127.0.0.1:43134", BridgeToken: testBridgeToken, HTTPClient: &http.Client{Transport: http.DefaultTransport}})
	if err == nil {
		t.Fatal("client accepted a TCP companion URL without a UDS path")
	}
}

func TestCompanionSocketPathStaysShortAndProfileScoped(t *testing.T) {
	path, err := CompanionSocketPath(filepath.Join("/home/test/.config/zkapi-clientd", "zkapi"), "mainnet")
	if err != nil {
		t.Fatal(err)
	}
	if path != "/home/test/.config/zkapi-clientd/walletd.sock" || len(path) >= 108 {
		t.Fatalf("companion socket path = %q, want short profile-level path", path)
	}
}

func TestCompanionSocketFailureDoesNotFallBackToTCP(t *testing.T) {
	dir, err := os.MkdirTemp("", "zkapi-companion-missing-")
	if err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(dir)
	path := filepath.Join(dir, "missing.sock")
	client, err := New(Config{ClientSocketPath: path, BridgeToken: testBridgeToken, Network: "mainnet", HTTPClient: &http.Client{Transport: http.DefaultTransport}})
	if err != nil {
		t.Fatal(err)
	}
	_, err = client.request(context.Background(), http.MethodGet, "/oa/v1/status", nil)
	var apiError *Error
	if !errors.As(err, &apiError) || apiError.Code != "companion_unavailable" {
		t.Fatalf("missing companion UDS returned %v; want safe companion_unavailable without TCP fallback", err)
	}
}
