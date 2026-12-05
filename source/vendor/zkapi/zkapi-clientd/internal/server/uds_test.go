package server

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/ethereum/zkapi/zkapi-clientd/internal/uds"
)

func TestInferenceAPIAcceptsKeylessRequestsOverUDS(t *testing.T) {
	dir, err := os.MkdirTemp("", "zkapi-api-uds-")
	if err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(dir)
	if err := os.Chmod(dir, 0700); err != nil {
		t.Fatal(err)
	}
	listener, err := uds.Listen(filepath.Join(dir, "clientd.sock"))
	if err != nil {
		t.Fatal(err)
	}
	api, err := New(&fakeBackend{complete: func(_ context.Context, _ json.RawMessage) (*http.Response, error) {
		return &http.Response{StatusCode: 200, Header: http.Header{"Content-Type": []string{"text/event-stream"}}, Body: io.NopCloser(strings.NewReader("data: [DONE]\n\n"))}, nil
	}}, testKey, 1)
	if err != nil {
		t.Fatal(err)
	}
	server := &http.Server{Handler: api}
	done := make(chan error, 1)
	go func() { done <- server.Serve(listener) }()
	client := uds.Client(filepath.Join(dir, "clientd.sock"), time.Second)
	request, err := http.NewRequest(http.MethodPost, "http://zkapi-clientd/v1/chat/completions", strings.NewReader(`{"model":"test","stream":true,"messages":[{"role":"user","content":"test"}]}`))
	if err != nil {
		t.Fatal(err)
	}
	request.Header.Set("Content-Type", "application/json")
	response, err := client.Do(request)
	if err != nil {
		t.Fatal(err)
	}
	body, readErr := io.ReadAll(response.Body)
	_ = response.Body.Close()
	if readErr != nil || response.StatusCode != http.StatusOK || !strings.Contains(string(body), "[DONE]") {
		t.Fatalf("UDS inference response status=%d body=%q read error=%v", response.StatusCode, body, readErr)
	}
	_ = server.Close()
	<-done
}
