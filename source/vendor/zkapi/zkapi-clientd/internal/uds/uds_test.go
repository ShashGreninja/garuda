package uds

import (
	"context"
	"io"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestHTTPClientUsesPrivateUDSListenerAndListenerOwnsCleanup(t *testing.T) {
	dir, err := os.MkdirTemp("", "zkapi-uds-test-")
	if err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(dir)
	if err := os.Chmod(dir, 0700); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(dir, "client.sock")
	listener, err := Listen(path)
	if err != nil {
		t.Fatal(err)
	}
	info, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	if got := info.Mode().Perm(); got != 0600 {
		t.Fatalf("socket mode = %o, want 600", got)
	}
	server := &http.Server{Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/healthz" {
			http.NotFound(w, r)
			return
		}
		_, _ = io.WriteString(w, "ready")
	})}
	done := make(chan error, 1)
	go func() { done <- server.Serve(listener) }()
	client := Client(path, time.Second)
	req, err := http.NewRequestWithContext(context.Background(), http.MethodGet, "http://zkapi-clientd/healthz", nil)
	if err != nil {
		t.Fatal(err)
	}
	response, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	body, err := io.ReadAll(response.Body)
	_ = response.Body.Close()
	if err != nil || string(body) != "ready" {
		t.Fatalf("response body = %q, err = %v", body, err)
	}
	if err := server.Close(); err != nil {
		t.Fatal(err)
	}
	<-done
	if _, err := os.Lstat(path); !os.IsNotExist(err) {
		t.Fatalf("listener did not remove owned socket: %v", err)
	}
}

func TestListenRecoversStaleSocketAndRejectsPathCollisions(t *testing.T) {
	dir, err := os.MkdirTemp("", "zkapi-uds-stale-")
	if err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(dir)
	if err := os.Chmod(dir, 0700); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(dir, "stale.sock")
	stale, err := net.Listen("unix", path)
	if err != nil {
		t.Fatal(err)
	}
	_ = stale.Close()
	listener, err := Listen(path)
	if err != nil {
		t.Fatalf("stale socket was not recovered: %v", err)
	}
	if _, err := Listen(path); err == nil {
		t.Fatal("second listener accepted an active socket")
	}
	_ = listener.Close()
	if err := os.WriteFile(path, []byte("occupied"), 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := Listen(path); err == nil {
		t.Fatal("listener replaced a non-socket path collision")
	}
}
