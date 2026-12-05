package main

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"strconv"
	"strings"
	"syscall"
)

// GPU is one graphics card Garuda could run the Q-LLM on.
type GPU struct {
	Vendor string // "nvidia" or "amd"
	Name   string
	VRAMMB int
	Driver string // NVIDIA driver version; "" when no driver answers
	GFX    string // AMD ROCm target, e.g. "gfx1100"; "" when the kernel has no KFD node for it
}

// System is everything the installation map is drawn from.
type System struct {
	Arch       string
	Distro     string // PRETTY_NAME
	Family     string // "deb", "rpm" or "" (unsupported)
	Kernel     string
	CPU        string
	Cores      int
	AVX2       bool
	RAMMB      int
	DiskFreeMB int
	Landlock   int // ABI version, 0 when the kernel has none
	GPUs       []GPU
	Has        map[string]bool // ollama, soffice, browser, systemd, sudo
}

// InstallRoot is where Garuda puts what it installs.
const InstallRoot = "/opt/garuda"

func Detect() System {
	s := System{Arch: runtime.GOARCH, Cores: runtime.NumCPU(), Has: map[string]bool{}}
	s.Distro, s.Family = parseOSRelease(read("/etc/os-release"))
	s.Kernel = strings.TrimSpace(read("/proc/sys/kernel/osrelease"))
	s.CPU, s.AVX2 = parseCPUInfo(read("/proc/cpuinfo"))
	s.RAMMB = parseMemTotalMB(read("/proc/meminfo"))
	s.DiskFreeMB = diskFreeMB("/opt", "/")
	s.Landlock = landlockABI()
	s.GPUs = append(nvidiaGPUs(), amdGPUs()...)
	for _, name := range []string{"ollama", "sudo"} {
		_, err := exec.LookPath(name)
		s.Has[name] = err == nil
	}
	s.Has["soffice"] = lookAny("soffice", "libreoffice") && lookAny("lowriter") && lookAny("localc")
	s.Has["systemd"] = exists("/run/systemd/system")
	s.Has["browser"] = len(glob(pipelineRoot+"/browsers/chromium_headless_shell-*/chrome-headless-shell-linux64/chrome-headless-shell")) > 0
	return s
}

var chromiumRevision = regexp.MustCompile(`^chromium_headless_shell-[0-9]+$`)

func hasBundleBrowser(man Manifest, owner string) bool {
	for _, component := range man.Components {
		if component.ID != "browser" {
			continue
		}
		if chromiumRevision.MatchString(component.Version) {
			browser := browserRevisionPath(pipelineRoot+"/browsers", component.Version)
			return isExecutable(browser) && checkOwnerCommand(owner, "checking installed Chromium", nil, browser, "--version") == nil
		}
		// Older manifests versioned the browser archive with the release tag.
		record, err := loadRecord()
		if err == nil && record.Release == man.Release && record.Components["browser"] == component.Version {
			for _, candidate := range glob(pipelineRoot + "/browsers/chromium_headless_shell-*/chrome-headless-shell-linux64/chrome-headless-shell") {
				if isExecutable(candidate) && checkOwnerCommand(owner, "checking installed Chromium", nil, candidate, "--version") == nil {
					return true
				}
			}
		}
	}
	return false
}

func browserRevisionPath(root, revision string) string {
	return filepath.Join(root, revision, "chrome-headless-shell-linux64", "chrome-headless-shell")
}

func isExecutable(path string) bool {
	st, err := os.Stat(path)
	return err == nil && st.Mode().IsRegular() && st.Mode().Perm()&0o111 != 0
}

func parseOSRelease(text string) (pretty, family string) {
	kv := map[string]string{}
	for _, line := range strings.Split(text, "\n") {
		if k, v, ok := strings.Cut(line, "="); ok {
			kv[k] = strings.Trim(v, `"'`)
		}
	}
	ids := " " + kv["ID"] + " " + kv["ID_LIKE"] + " "
	switch {
	case strings.Contains(ids, " debian ") || strings.Contains(ids, " ubuntu "):
		family = "deb"
	case strings.Contains(ids, " fedora ") || strings.Contains(ids, " rhel "):
		family = "rpm"
	}
	return kv["PRETTY_NAME"], family
}

func parseCPUInfo(text string) (model string, avx2 bool) {
	for _, line := range strings.Split(text, "\n") {
		k, v, ok := strings.Cut(line, ":")
		if !ok {
			continue
		}
		switch strings.TrimSpace(k) {
		case "model name":
			if model == "" {
				model = strings.TrimSpace(v)
			}
		case "flags":
			avx2 = avx2 || strings.Contains(" "+v+" ", " avx2 ")
		}
	}
	return model, avx2
}

func parseMemTotalMB(text string) int {
	for _, line := range strings.Split(text, "\n") {
		if f := strings.Fields(line); len(f) >= 2 && f[0] == "MemTotal:" {
			kb, _ := strconv.Atoi(f[1])
			return kb / 1024
		}
	}
	return 0
}

// parseNvidiaSMI reads `nvidia-smi --query-gpu=name,memory.total,driver_version --format=csv,noheader,nounits`.
func parseNvidiaSMI(text string) []GPU {
	var out []GPU
	for _, line := range strings.Split(strings.TrimSpace(text), "\n") {
		f := strings.Split(line, ",")
		if len(f) != 3 {
			continue
		}
		mb, err := strconv.Atoi(strings.TrimSpace(f[1]))
		if err != nil {
			continue
		}
		out = append(out, GPU{Vendor: "nvidia", Name: strings.TrimSpace(f[0]), VRAMMB: mb, Driver: strings.TrimSpace(f[2])})
	}
	return out
}

func nvidiaGPUs() []GPU {
	smi, err := exec.Command("nvidia-smi", "--query-gpu=name,memory.total,driver_version", "--format=csv,noheader,nounits").Output()
	if err == nil {
		if g := parseNvidiaSMI(string(smi)); len(g) > 0 {
			return g
		}
	}
	// A card with no working driver still shows on the PCI bus; it can't run anything yet.
	var out []GPU
	for range pciDisplays("0x10de") {
		out = append(out, GPU{Vendor: "nvidia", Name: "NVIDIA GPU (no driver)"})
	}
	return out
}

func amdGPUs() []GPU {
	var out []GPU
	for _, dev := range pciDisplays("0x1002") {
		mb, _ := strconv.Atoi(strings.TrimSpace(read(dev + "/mem_info_vram_total")))
		out = append(out, GPU{Vendor: "amd", Name: "AMD Radeon", VRAMMB: mb / (1 << 20)})
	}
	// ROCm targets come from the KFD topology, one node per GPU, in no fixed order relative to
	// the PCI list. ponytail: with several AMD cards every card gets the first target found;
	// map nodes to cards by their PCI location if multi-AMD machines matter.
	for _, p := range glob("/sys/class/kfd/kfd/topology/nodes/*/properties") {
		if gfx := parseKFDTarget(read(p)); gfx != "" {
			for i := range out {
				out[i].GFX = gfx
				out[i].Name = "AMD Radeon (" + gfx + ")"
			}
			break
		}
	}
	return out
}

// parseKFDTarget turns `gfx_target_version 110000` into "gfx1100" (major, minor, hex stepping).
func parseKFDTarget(props string) string {
	for _, line := range strings.Split(props, "\n") {
		if f := strings.Fields(line); len(f) == 2 && f[0] == "gfx_target_version" {
			v, err := strconv.Atoi(f[1])
			if err != nil || v == 0 {
				return ""
			}
			return fmt.Sprintf("gfx%d%d%x", v/10000, v/100%100, v%100)
		}
	}
	return ""
}

// pciDisplays lists the sysfs device folders of display controllers from one vendor.
func pciDisplays(vendor string) []string {
	var out []string
	for _, dev := range glob("/sys/bus/pci/devices/*") {
		if strings.HasPrefix(read(dev+"/class"), "0x03") && strings.TrimSpace(read(dev+"/vendor")) == vendor {
			out = append(out, dev)
		}
	}
	return out
}

// landlockABI asks the kernel directly (landlock_create_ruleset with the VERSION flag) instead of
// reading securityfs, which needs no permissions and also catches Landlock compiled in but disabled.
func landlockABI() int {
	const sysLandlockCreateRuleset = 444 // x86_64; Garuda is built for amd64 only
	v, _, errno := syscall.Syscall(sysLandlockCreateRuleset, 0, 0, 1)
	if errno != 0 {
		return 0
	}
	return int(v)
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

func read(path string) string {
	b, _ := os.ReadFile(path)
	return string(b)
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
