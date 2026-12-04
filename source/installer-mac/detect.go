package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"syscall"
)

// System is everything the installation map is drawn from.
type System struct {
	Arch         string // "arm64" (Apple Silicon) or "amd64" (Intel)
	OS           string // "macOS 26.6.2"
	Major        int    // macOS major version
	Kernel       string // Darwin release
	CPU          string
	Cores        int
	AppleSilicon bool
	AVX2         bool // Intel only
	RAMMB        int  // unified memory on Apple Silicon: the GPU shares it
	DiskFreeMB   int
	Seatbelt     bool            // the kernel sandbox the pipeline runs in (sandbox-exec works)
	Has          map[string]bool // ollama, soffice, browser, brew, sudo
}

// InstallRoot is where Garuda puts what it installs.
const InstallRoot = "/opt/garuda"

// MinMacOS is the oldest macOS Garuda installs on (Python 3.14 and current Ollama need 14).
const MinMacOS = 14

func Detect() System {
	s := System{Arch: runtime.GOARCH, Cores: runtime.NumCPU(), Has: map[string]bool{}}
	s.OS, s.Major = parseSwVers(output("sw_vers"))
	k := parseSysctl(output("sysctl", "kern.osrelease", "machdep.cpu.brand_string", "hw.memsize",
		"hw.optional.arm64", "hw.optional.avx2_0"))
	s.Kernel = k["kern.osrelease"]
	s.CPU = k["machdep.cpu.brand_string"]
	mem, _ := strconv.ParseInt(k["hw.memsize"], 10, 64)
	s.RAMMB = int(mem >> 20)
	s.AppleSilicon = k["hw.optional.arm64"] == "1"
	s.AVX2 = k["hw.optional.avx2_0"] == "1"
	s.DiskFreeMB = diskFreeMB("/opt", "/")
	s.Seatbelt = seatbeltWorks()
	for _, name := range []string{"ollama", "brew", "sudo"} {
		_, err := exec.LookPath(name)
		s.Has[name] = err == nil
	}
	s.Has["soffice"] = exists("/Applications/LibreOffice.app") || lookAny("soffice", "libreoffice")
	s.Has["browser"] = len(glob(InstallRoot+"/browsers/chromium_headless_shell-*")) > 0
	return s
}

// parseSwVers reads `sw_vers`: "ProductName: macOS", "ProductVersion: 26.6.2".
func parseSwVers(text string) (pretty string, major int) {
	kv := parseSysctl(text)
	v := kv["ProductVersion"]
	major, _ = strconv.Atoi(strings.SplitN(v, ".", 2)[0])
	return strings.TrimSpace(kv["ProductName"] + " " + v), major
}

// parseSysctl reads "key: value" lines (sysctl, sw_vers).
func parseSysctl(text string) map[string]string {
	kv := map[string]string{}
	for _, line := range strings.Split(text, "\n") {
		if k, v, ok := strings.Cut(line, ":"); ok {
			kv[strings.TrimSpace(k)] = strings.TrimSpace(v)
		}
	}
	return kv
}

// seatbeltWorks runs a no-op under a deny-by-default profile: the same mechanism the wallet uses
// for the pipeline child on macOS (policy-engine D195).
func seatbeltWorks() bool {
	if !exists("/usr/bin/sandbox-exec") {
		return false
	}
	err := exec.Command("/usr/bin/sandbox-exec", "-p",
		`(version 1)(deny default)(allow process-exec)(allow process-fork)(allow file-read*)(allow sysctl-read)(allow mach-lookup)`,
		"/usr/bin/true").Run()
	return err == nil
}

func diskFreeMB(paths ...string) int {
	for _, p := range paths {
		var st syscall.Statfs_t
		if syscall.Statfs(p, &st) == nil {
			return int(st.Bavail * uint64(st.Bsize) >> 20)
		}
	}
	return 0
}

func output(name string, args ...string) string {
	out, _ := exec.Command(name, args...).Output()
	return string(out)
}

func exists(path string) bool {
	_, err := os.Stat(path)
	return err == nil
}

func glob(pattern string) []string {
	m, _ := filepath.Glob(pattern)
	return m
}

func lookAny(names ...string) bool {
	for _, n := range names {
		if _, err := exec.LookPath(n); err == nil {
			return true
		}
	}
	return false
}
