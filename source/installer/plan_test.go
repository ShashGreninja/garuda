// tier: unit
package main

import (
	"encoding/json"
	"testing"
)

func sys(ramGB int, avx2 bool, gpus ...GPU) System {
	return System{Arch: "amd64", Family: "rpm", RAMMB: ramGB*1024 - 400, AVX2: avx2, Landlock: 6, GPUs: gpus, Has: map[string]bool{}}
}

func nv(vramMB int, driver string) GPU {
	return GPU{Vendor: "nvidia", Name: "RTX", VRAMMB: vramMB, Driver: driver}
}

func TestRecommendTiers(t *testing.T) {
	cases := []struct {
		name                      string
		s                         System
		qllm, model, where, accel string
		plannerPossible           bool
	}{
		{"12 GB NVIDIA", sys(16, true, nv(12282, "575.64")), "local", "qwen3.5:9b", "gpu", "cuda", false},
		{"8 GB NVIDIA", sys(16, true, nv(8188, "580.1")), "local", "qwen3.5:4b", "gpu", "cuda", false},
		{"4 GB NVIDIA falls to the CPU tier", sys(32, true, nv(4096, "580.1")), "local", "qwen3.5:4b", "cpu", "cuda", false},
		{"CPU only, 16 GB, AVX2", sys(16, true), "local", "qwen3.5:4b", "cpu", "cpu", false},
		{"CPU only, no AVX2", sys(32, false), "remote", "qwen3.5:4b", "cpu", "cpu", false},
		{"CPU only, 8 GB", sys(8, true), "remote", "qwen3.5:4b", "cpu", "cpu", false},
		{"an old NVIDIA driver still gets the card for Ollama", sys(16, true, nv(24564, "535.183")), "local", "qwen3.5:9b", "gpu", "cuda", false},
		{"NVIDIA without a driver doesn't count", sys(8, true, GPU{Vendor: "nvidia", VRAMMB: 0}), "remote", "qwen3.5:4b", "cpu", "cpu", false},
		{"32 GB NVIDIA can run the planner", sys(64, true, nv(32607, "580.1")), "local", "qwen3.5:9b", "gpu", "cuda", true},
		{"AMD on ROCm's list", sys(32, true, GPU{Vendor: "amd", Name: "AMD", VRAMMB: 16368, GFX: "gfx1100"}), "local", "qwen3.5:9b", "gpu", "rocm", false},
		{"AMD off ROCm's list runs on Vulkan", sys(16, true, GPU{Vendor: "amd", Name: "AMD", VRAMMB: 8176, GFX: "gfx1031"}), "local", "qwen3.5:4b", "gpu", "vulkan", false},
		{"AMD integrated GPU", sys(16, true, GPU{Vendor: "amd", Name: "AMD", VRAMMB: 512, GFX: "gfx1103"}), "local", "qwen3.5:4b", "cpu", "vulkan", false},
	}
	for _, c := range cases {
		p := Recommend(c.s)
		if p.QLLM != c.qllm || p.QModel != c.model || p.QWhere != c.where || p.Accel != c.accel ||
			p.PLocal != c.plannerPossible {
			t.Errorf("%s: got qllm=%s model=%s where=%s accel=%s plocal=%v",
				c.name, p.QLLM, p.QModel, p.QWhere, p.Accel, p.PLocal)
		}
		if p.PLLM != "remote" {
			t.Errorf("%s: the planner must start remote, got %s", c.name, p.PLLM)
		}
	}
}

func TestRecommendSystemPieces(t *testing.T) {
	s := sys(16, true)
	s.Has["soffice"], s.Has["browser"] = true, true
	p := Recommend(s)
	if p.Office != "present" || p.Browser != "present" || p.Privacy != "enhanced" || !p.ZKAPI {
		t.Fatalf("got %+v", p)
	}
	s.Arch = "arm64"
	if p := Recommend(s); p.ZKAPI || p.Privacy != "enhanced" || len(p.Notes) == 0 {
		t.Fatalf("arm64 must not offer maximum privacy, and say so: %+v", p)
	}
}

func TestFacts(t *testing.T) {
	p := Recommend(sys(16, true, nv(12282, "575.64")))
	f := p.Facts("deb")
	if f["ollama"] != "yes" || f["qmodel"] != "qwen3.5:9b" || f["accel"] != "cuda" || f["family"] != "deb" {
		t.Fatalf("got %v", f)
	}
	p.QLLM = "remote"
	if f := p.Facts("deb"); f["ollama"] != "no" || f["qmodel"] != "" {
		t.Fatalf("a remote Q-LLM needs no Ollama and no model: %v", f)
	}
	p.PLLM = "local"
	if f := p.Facts("deb"); f["ollama"] != "yes" || f["pmodel"] != plannerLocal {
		t.Fatalf("a local planner needs Ollama: %v", f)
	}
}

// regression: policy-engine D194
func TestModelSettings(t *testing.T) {
	type role struct{ Provider, Model string }
	read := func(p Plan) (planner role, extractor *role) {
		var v struct {
			Planner   role  `json:"planner"`
			Extractor *role `json:"extractor"`
		}
		if err := json.Unmarshal(modelSettings(p), &v); err != nil {
			t.Fatal(err)
		}
		return v.Planner, v.Extractor
	}
	// The engine stores the Tor preference for every level (D231).
	for _, level := range []string{"regular", "enhanced", "maximum"} {
		var v map[string]json.RawMessage
		if err := json.Unmarshal(modelSettings(Plan{Privacy: level}), &v); err != nil {
			t.Fatal(err)
		}
		if _, exists := v["tor"]; exists {
			t.Errorf("%s: models.json carries a separate Tor preference", level)
		}
	}
	pl, ex := read(Plan{QLLM: "local", QModel: "qwen3.5:9b", PLLM: "remote"})
	if pl.Provider != "openrouter" || ex == nil || *ex != (role{"ollama", "qwen3.5:9b"}) {
		t.Errorf("local extractor: %+v %+v", pl, ex)
	}
	if pl, ex := read(Plan{QLLM: "remote", PLLM: "remote"}); pl.Provider != "openrouter" || ex != nil {
		t.Errorf("a remote extractor is the planner's (null): %+v %+v", pl, ex)
	}
	if pl, ex := read(Plan{QLLM: "remote", PLLM: "local"}); pl != (role{"ollama", plannerLocal}) || ex == nil || ex.Provider != "openrouter" {
		t.Errorf("a remote extractor beside a local planner: %+v %+v", pl, ex)
	}
}
