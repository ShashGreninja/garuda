package main

import (
	_ "embed"
	"fmt"
	"os"
	"os/exec"
	"runtime"
	"strconv"
	"strings"
	"sync"
)

//go:embed resources.sh
var resourceScript string

func tuneInstallResources() {
	ram := parseMemTotalMB(read("/proc/meminfo"))
	if ram == 0 || ram >= 6144 {
		return
	}
	runtime.GOMAXPROCS(min(2, runtime.GOMAXPROCS(0)))
	pid := strconv.Itoa(os.Getpid())
	_ = exec.Command("renice", "-n", "10", "-p", pid).Run()
	_ = exec.Command("ionice", "-c", "2", "-n", "7", "-p", pid).Run()
	fmt.Println("Low-memory install: limiting parallel work and lowering installer CPU and disk priority.")
}

type temporarySwap struct {
	mu     sync.Mutex
	file   string
	closed bool
}

func (s *temporarySwap) start(selected []Component) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.closed || s.file != "" || checkDiskWithSwap(selected, 1024) != nil {
		return
	}
	cmd := exec.Command("/bin/bash", "-c", resourceScript, "garuda-swap", "start", "1024")
	output, err := cmd.Output()
	if err == nil {
		s.file = strings.TrimSpace(string(output))
	}
}

func (s *temporarySwap) close() {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.closed = true
	if s.file == "" {
		return
	}
	if err := cleanupTemporarySwap(s.file, "cleanup-auto"); err != nil {
		fmt.Fprintf(os.Stderr, "Garuda's temporary swap remains at %s. After freeing RAM, retry with garuda --cleanup-swap %s (or run this bundle with the same option).\n", s.file, s.file)
	} else {
		fmt.Println("Removed Garuda's temporary swap.")
	}
}

func cleanupTemporarySwap(file, action string) error {
	cmd := exec.Command("/bin/bash", "-c", resourceScript, "garuda-swap", action, file)
	cmd.Stderr = os.Stderr
	return cmd.Run()
}
