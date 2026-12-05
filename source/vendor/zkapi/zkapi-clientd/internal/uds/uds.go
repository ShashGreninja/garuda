// Package uds provides the private Unix-socket transport used for local zkAPI
// HTTP boundaries. These transports never fall back to TCP.
package uds

import (
	"context"
	"errors"
	"fmt"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"time"
)

type ownedListener struct {
	net.Listener
	path string
	info os.FileInfo
	once sync.Once
	err  error
}

// Listen binds path as a private HTTP-over-UDS listener. It rejects path
// collisions, removes only a verified stale socket, and unlinks only the
// socket inode created by this listener.
func Listen(path string) (net.Listener, error) {
	if !filepath.IsAbs(path) || strings.IndexByte(path, 0) >= 0 || len([]byte(path)) >= 108 {
		return nil, errors.New("UDS path must be absolute and shorter than 108 bytes")
	}
	parent := filepath.Dir(path)
	if err := os.MkdirAll(parent, 0700); err != nil {
		return nil, fmt.Errorf("create UDS directory: %w", err)
	}
	parentInfo, err := os.Lstat(parent)
	if err != nil || !parentInfo.IsDir() || parentInfo.Mode()&os.ModeSymlink != 0 || parentInfo.Mode().Perm()&0077 != 0 {
		return nil, errors.New("UDS parent must be a private real directory (0700)")
	}

	if existing, err := os.Lstat(path); err == nil {
		if existing.Mode()&os.ModeSocket == 0 {
			return nil, errors.New("UDS path collides with a non-socket file")
		}
		conn, dialErr := net.DialTimeout("unix", path, 200*time.Millisecond)
		if dialErr == nil {
			_ = conn.Close()
			return nil, errors.New("UDS socket is already accepting connections")
		}
		if !errors.Is(dialErr, syscall.ECONNREFUSED) && !errors.Is(dialErr, syscall.ENOENT) {
			return nil, fmt.Errorf("cannot verify existing UDS socket: %w", dialErr)
		}
		current, statErr := os.Lstat(path)
		if statErr != nil || !os.SameFile(existing, current) || current.Mode()&os.ModeSocket == 0 {
			return nil, errors.New("UDS path changed while checking a stale socket")
		}
		if err := os.Remove(path); err != nil {
			return nil, fmt.Errorf("remove stale UDS socket: %w", err)
		}
	} else if !errors.Is(err, os.ErrNotExist) {
		return nil, fmt.Errorf("inspect UDS path: %w", err)
	}

	listener, err := net.Listen("unix", path)
	if err != nil {
		return nil, fmt.Errorf("bind UDS socket: %w", err)
	}
	info, err := os.Lstat(path)
	if err != nil {
		_ = listener.Close()
		return nil, fmt.Errorf("inspect bound UDS socket: %w", err)
	}
	cleanup := func() {
		_ = listener.Close()
		if current, statErr := os.Lstat(path); statErr == nil && os.SameFile(current, info) && current.Mode()&os.ModeSocket != 0 {
			_ = os.Remove(path)
		}
	}
	if err := os.Chmod(path, 0600); err != nil {
		cleanup()
		return nil, fmt.Errorf("secure UDS socket: %w", err)
	}
	if err := Verify(path); err != nil {
		cleanup()
		return nil, fmt.Errorf("verify UDS socket: %w", err)
	}
	info, err = os.Lstat(path)
	if err != nil {
		cleanup()
		return nil, fmt.Errorf("inspect secured UDS socket: %w", err)
	}
	return &ownedListener{Listener: listener, path: path, info: info}, nil
}

func (l *ownedListener) Close() error {
	l.once.Do(func() {
		l.err = l.Listener.Close()
		if current, err := os.Lstat(l.path); err == nil && os.SameFile(current, l.info) && current.Mode()&os.ModeSocket != 0 {
			if removeErr := os.Remove(l.path); l.err == nil {
				l.err = removeErr
			}
		}
	})
	return l.err
}

// Transport returns an HTTP transport whose every dial goes to path over UDS.
func Transport(path string) *http.Transport {
	return &http.Transport{
		Proxy: nil,
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			if err := Verify(path); err != nil {
				return nil, err
			}
			return (&net.Dialer{}).DialContext(ctx, "unix", path)
		},
	}
}

// Verify rejects symlinks, non-sockets, permissive sockets/directories, and
// sockets owned by another user before a client connects.
func Verify(path string) error {
	if !filepath.IsAbs(path) || len([]byte(path)) >= 108 {
		return errors.New("UDS path must be absolute and shorter than 108 bytes")
	}
	parent, err := os.Lstat(filepath.Dir(path))
	if err != nil || !parent.IsDir() || parent.Mode()&os.ModeSymlink != 0 || parent.Mode().Perm()&0077 != 0 {
		return errors.New("UDS parent must be a private real directory (0700)")
	}
	parentStat, ok := parent.Sys().(*syscall.Stat_t)
	if !ok || int(parentStat.Uid) != os.Geteuid() {
		return errors.New("UDS parent must be owned by the current user")
	}
	info, err := os.Lstat(path)
	if err != nil {
		return fmt.Errorf("inspect UDS socket: %w", err)
	}
	if info.Mode()&os.ModeSocket == 0 || info.Mode().Perm() != 0600 {
		return errors.New("UDS path must be a socket with mode 0600")
	}
	stat, ok := info.Sys().(*syscall.Stat_t)
	if !ok || int(stat.Uid) != os.Geteuid() {
		return errors.New("UDS socket must be owned by the current user")
	}
	return nil
}

// Client returns an HTTP client that can only reach the server at path.
func Client(path string, timeout time.Duration) *http.Client {
	return &http.Client{
		Transport:     Transport(path),
		Timeout:       timeout,
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}
}

func DialContext(ctx context.Context, path string) (net.Conn, error) {
	return (&net.Dialer{}).DialContext(ctx, "unix", path)
}
