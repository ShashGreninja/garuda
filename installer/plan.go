package main

import (
	"fmt"
	"strconv"
	"strings"
)

// Thresholds in MiB, set a little under the nominal size: a "12 GB" card reports 12282 MiB, and a
// 16 GB machine's MemTotal is 15-15.6 GiB after the firmware and an integrated GPU take their share.
const (
	vram12GB = 11500
	vram6GB  = 5500
	vram32GB = 30000
	ram16GB  = 14500

	// CUDA 12.8 (the torch build Garuda installs) needs NVIDIA driver 570 or newer on Linux.
	minCUDADriver = 570
)

// Q-LLM tiers (approved 2026-12-02). Qwen 3.5 runs with thinking off.
var qTiers = []struct {
	minVRAM int
	model   string
}{
	{vram12GB, "qwen3.5:9b"},
	{vram6GB, "qwen3.5:4b"},
}

const (
	qCPUModel     = "qwen3.5:4b"
	plannerLocal  = "qwen3.8:27b"
	plannerRemote = "remote provider (set on the wallet's first run)"
)

// rocmTargets mirrors Ollama's Linux ROCm support list; any other AMD card runs Ollama on Vulkan.
// ponytail: hand-copied, refresh it when the bundled Ollama version changes.
var rocmTargets = map[string]bool{
	"gfx1030": true, "gfx1100": true, "gfx1101": true, "gfx1102": true, "gfx1151": true,
	"gfx1200": true, "gfx1201": true, "gfx906": true, "gfx908": true, "gfx90a": true, "gfx942": true,
}

var modelSizeGB = map[string]float64{"qwen3.5:9b": 6.6, "qwen3.5:4b": 3.3, "qwen3.8:27b": 18}

// Plan is the installation map: what Garuda recommends, then what the user changed.
type Plan struct {
	QLLM    string // "local" or "remote"
	QModel  string // the model a local Q-LLM uses
	QWhere  string // "gpu" or "cpu"
	QReason string // why this tier, shown with the model
	PLLM    string // "remote" or "local"
	PLocal  bool   // the machine can run the P-LLM locally (≥32 GB VRAM)
	Accel   string // Ollama runner: "cuda", "rocm", "vulkan" or "cpu"
	Torch   string // "cpu", "cuda" or "rocm"
	Torches []string
	Office  string // "install", "skip" or "present"
	Browser string // "install" or "present"
	Privacy string // "enhanced" or "regular"
	ZKAPI   bool   // enhanced privacy is available on this machine
	GPU     *GPU   // the card the plan uses, nil for none
	Notes   []string

	DriverOld bool // NVIDIA driver too old for CUDA torch: the user decides
}

func Recommend(s System) Plan {
	p := Plan{QLLM: "remote", PLLM: "remote", Accel: "cpu", Torch: "cpu", Torches: []string{"cpu"},
		Office: "install", Browser: "install", Privacy: "enhanced", ZKAPI: s.Arch == "amd64"}
	if s.Has["soffice"] {
		p.Office = "present"
	}
	if s.Has["browser"] {
		p.Browser = "present"
	}

	g := bestGPU(s.GPUs)
	if g != nil {
		p.GPU = g
		switch {
		case g.Vendor == "nvidia":
			p.Accel = "cuda"
			if driverMajor(g.Driver) >= minCUDADriver {
				p.Torch, p.Torches = "cuda", []string{"cuda", "cpu"}
			} else {
				p.DriverOld = true
			}
		case rocmTargets[g.GFX]:
			p.Accel, p.Torch, p.Torches = "rocm", "rocm", []string{"rocm", "cpu"}
		default:
			// Not on ROCm's list: Ollama still uses the card through Vulkan, torch stays on the CPU.
			p.Accel = "vulkan"
			p.Notes = append(p.Notes, "Your AMD card isn't on ROCm's list, so the local model runs through Vulkan.")
		}
	}

	vram := 0
	if g != nil {
		vram = g.VRAMMB
	}
	for _, t := range qTiers {
		if vram >= t.minVRAM {
			p.QLLM, p.QModel, p.QWhere = "local", t.model, "gpu"
			p.QReason = fmt.Sprintf("%s has %.0f GB of video memory", g.Name, float64(vram)/1024)
			break
		}
	}
	if p.QLLM == "remote" && s.RAMMB >= ram16GB && s.AVX2 {
		p.QLLM, p.QModel, p.QWhere = "local", qCPUModel, "cpu"
		p.QReason = fmt.Sprintf("no usable GPU, but %.0f GB of memory and an AVX2 processor", float64(s.RAMMB)/1024)
	}
	if p.QLLM == "remote" {
		// Kept so the user can still switch to local; the map warns them it's below the baseline.
		p.QModel, p.QWhere = qCPUModel, "cpu"
		p.QReason = "this machine is below the baseline for reliable local extraction"
	}
	if vram >= vram32GB {
		p.PLocal = true
	}
	if !p.ZKAPI {
		p.Privacy = "regular"
		p.Notes = append(p.Notes, "Enhanced privacy (zkAPI) needs an x86_64 machine, so only regular privacy is offered.")
	}
	return p
}

// bestGPU is the usable card with the most video memory. An NVIDIA card without a driver can't run
// anything, so it doesn't count.
func bestGPU(gpus []GPU) *GPU {
	var best *GPU
	for i := range gpus {
		g := &gpus[i]
		if g.Vendor == "nvidia" && g.Driver == "" {
			continue
		}
		if best == nil || g.VRAMMB > best.VRAMMB {
			best = g
		}
	}
	return best
}

func driverMajor(v string) int {
	n, _ := strconv.Atoi(strings.SplitN(v, ".", 2)[0])
	return n
}

// UseOllama: Ollama is installed only when a model runs locally.
func (p Plan) UseOllama() bool { return p.QLLM == "local" || p.PLLM == "local" }

// Facts are what manifest components select on with `when`.
func (p Plan) Facts(family string) map[string]string {
	f := map[string]string{
		"torch": p.Torch, "accel": p.Accel, "office": p.Office, "browser": p.Browser, "family": family,
		"ollama": "no", "qllm": p.QLLM, "pllm": p.PLLM,
	}
	if p.UseOllama() {
		f["ollama"] = "yes"
	}
	if p.QLLM == "local" {
		f["qmodel"] = p.QModel
	}
	if p.PLLM == "local" {
		f["pmodel"] = plannerLocal
	}
	return f
}
