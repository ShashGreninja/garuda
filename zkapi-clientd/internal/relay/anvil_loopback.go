package relay

// ANVIL TEST BUILD ONLY (see internal/zkapi/anvil.go).

import (
	"context"
	"errors"
	"net"
	"net/http"
	"time"
)

// LoopbackClient is the anvil network's transport: plain HTTP that can only
// dial literal loopback IPs, with no environment proxy and no redirects.
func LoopbackClient() *http.Client {
	dialer := &net.Dialer{Timeout: 10 * time.Second}
	t := &http.Transport{
		Proxy: nil,
		DialContext: func(ctx context.Context, network, address string) (net.Conn, error) {
			host, _, err := net.SplitHostPort(address)
			if ip := net.ParseIP(host); err != nil || ip == nil || !ip.IsLoopback() {
				return nil, errors.New("the anvil test transport only reaches loopback IPs")
			}
			return dialer.DialContext(ctx, network, address)
		},
		ForceAttemptHTTP2:     false,
		MaxIdleConns:          8,
		IdleConnTimeout:       30 * time.Second,
		ResponseHeaderTimeout: 4 * time.Minute,
	}
	return &http.Client{
		Transport:     t,
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}
}
