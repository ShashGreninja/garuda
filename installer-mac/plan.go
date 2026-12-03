package main

import "fmt"

// Thresholds in MiB, a little under the nominal size. On Apple Silicon the GPU shares the machine's
// memory, and macOS lets Metal wire about two thirds of it (three quarters above 36 GB), so the
// tiers are set on total memory, leaving room for the system, the wallet and the pipeline.
const (
	ram16GB = 15500
	ram24GB = 23500
	ram64GB = 63000
)

// Q-LLM tiers on Apple Silicon (Metal). Qwen 3.5 runs with thinking off, as on Linux (D192).
var qTiers = []struct {
	minRAM int
	model  string
}{
	{ram24GB, "qwen3.5:9b"},
	{ram16GB, "qwen3.5:4b"},
}

const (
	qCPUModel     = "qwen3.5:4b"
	plannerLocal  = "qwen3.8:27b"
	plannerRemote = "remote provider (set on the wallet's first run)"
)

var modelSizeGB = map[string]float64{"qwen3.5:9b": 6.6, "qwen3.5:4b": 3.3, "qwen3.8:27b": 18}

// Plan is the installation map: what Garuda recommends, then what the user changed.
type Plan struct {
	QLLM    string // "local" or "remote"
	QModel  string // the model a local Q-LLM uses
	QWhere  string // "gpu" (Metal) or "cpu"
	QReason string // why this tier, shown with the model
	PLLM    string // "remote" or "local"
	PLocal  bool   // the machine can run the P-LLM locally (64 GB of unified memory)
	Accel   string // Ollama runner: "metal" or "cpu"
	Torch   string // "mps" or "cpu"
	Torches []string
	Office  string // "install", "skip" or "present"
	Browser string // "install" or "present"
	Privacy string // "regular", "enhanced" (Tor) or "maximum" (Tor and zkAPI), as on Linux (D203)
	ZKAPI   bool   // maximum privacy is available on this machine
	Notes   []string
}

func Recommend(s System) Plan {
	p := Plan{QLLM: "remote", PLLM: "remote", Accel: "cpu", Torch: "cpu", Torches: []string{"cpu"},
		Office: "install", Browser: "install", Privacy: "enhanced"}
	if s.Has["soffice"] {
		p.Office = "present"
	}
	if s.Has["browser"] {
		p.Browser = "present"
	}

	if s.AppleSilicon {
		p.Accel, p.Torch, p.Torches = "metal", "mps", []string{"mps", "cpu"}
		for _, t := range qTiers {
			if s.RAMMB >= t.minRAM {
				p.QLLM, p.QModel, p.QWhere = "local", t.model, "gpu"
				p.QReason = fmt.Sprintf("Apple Silicon with %.0f GB of unified memory, used through Metal", gb(s.RAMMB))
				break
			}
		}
		p.PLocal = s.RAMMB >= ram64GB
	} else {
		// Intel Macs: Ollama has no GPU runner there, and PyTorch stopped publishing x86_64 macOS
		// wheels after 2.2, so the classifier runs on the CPU with the last one.
		p.Notes = append(p.Notes, "Intel Mac: models run on the processor, and PyTorch is the last Intel build (2.2).")
		if s.RAMMB >= ram16GB && s.AVX2 {
			p.QLLM, p.QModel, p.QWhere = "local", qCPUModel, "cpu"
			p.QReason = fmt.Sprintf("no usable GPU, but %.0f GB of memory and an AVX2 processor", gb(s.RAMMB))
		}
	}
	if p.QLLM == "remote" {
		// Kept so the user can still switch to local; the map warns them it's below the baseline.
		p.QModel, p.QWhere = qCPUModel, "cpu"
		if s.AppleSilicon {
			p.QWhere = "gpu"
		}
		p.QReason = "this machine is below the baseline for reliable local extraction"
	}
	// zkAPI's client ships for Linux x86_64 only (D192), so Maximum isn't offered on macOS yet.
	p.Notes = append(p.Notes, "Maximum privacy (zkAPI) has no macOS build yet, so it isn't offered.")
	if s.Major > 0 && s.Major < MinMacOS {
		p.Notes = append(p.Notes, fmt.Sprintf("macOS %d is older than %d: Python 3.14 and Ollama may not run.", s.Major, MinMacOS))
	}
	return p
}

// UseOllama: Ollama is installed only when a model runs locally.
func (p Plan) UseOllama() bool { return p.QLLM == "local" || p.PLLM == "local" }

// Facts are what manifest components select on with `when`.
func (p Plan) Facts(arch string) map[string]string {
	f := map[string]string{
		"torch": p.Torch, "accel": p.Accel, "office": p.Office, "browser": p.Browser, "arch": arch,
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
