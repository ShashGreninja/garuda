// tier: unit
package main

import (
	"encoding/json"
	"slices"
	"strings"
	"testing"
)

// mac is a Mac with ramGB of memory; Apple Silicon unless intel is set.
func mac(ramGB int, intel, avx2 bool) System {
	s := System{Arch: "arm64", Major: 26, RAMMB: ramGB*1024 - 300, AppleSilicon: !intel, AVX2: avx2,
		Seatbelt: true, Has: map[string]bool{}}
	if intel {
		s.Arch = "amd64"
	}
	return s
}

func TestRecommendTiers(t *testing.T) {
	cases := []struct {
		name               string
		s                  System
		qllm, model, where string
		accel, torch       string
		plannerPossible    bool
	}{
		{"M-series, 8 GB", mac(8, false, false), "remote", "qwen3.5:4b", "gpu", "metal", "mps", false},
		{"M-series, 16 GB", mac(16, false, false), "local", "qwen3.5:4b", "gpu", "metal", "mps", false},
		{"M-series, 24 GB", mac(24, false, false), "local", "qwen3.5:9b", "gpu", "metal", "mps", false},
		{"M-series, 36 GB", mac(36, false, false), "local", "qwen3.5:9b", "gpu", "metal", "mps", false},
		{"M-series, 64 GB can run the planner", mac(64, false, false), "local", "qwen3.5:9b", "gpu", "metal", "mps", true},
		{"Intel, 16 GB, AVX2", mac(16, true, true), "local", "qwen3.5:4b", "cpu", "cpu", "cpu", false},
		{"Intel, 32 GB, no AVX2", mac(32, true, false), "remote", "qwen3.5:4b", "cpu", "cpu", "cpu", false},
		{"Intel, 8 GB", mac(8, true, true), "remote", "qwen3.5:4b", "cpu", "cpu", "cpu", false},
	}
	for _, c := range cases {
		p := Recommend(c.s)
		if p.QLLM != c.qllm || p.QModel != c.model || p.QWhere != c.where || p.Accel != c.accel ||
			p.Torch != c.torch || p.PLocal != c.plannerPossible {
			t.Errorf("%s: got qllm=%s model=%s where=%s accel=%s torch=%s plocal=%v",
				c.name, p.QLLM, p.QModel, p.QWhere, p.Accel, p.Torch, p.PLocal)
		}
		if p.PLLM != "remote" {
			t.Errorf("%s: the planner must start remote, got %s", c.name, p.PLLM)
		}
		if !slices.Contains(p.Torches, p.Torch) {
			t.Errorf("%s: torch %s is not among its options %v", c.name, p.Torch, p.Torches)
		}
	}
}

func TestRecommendSystemPieces(t *testing.T) {
	s := mac(16, false, false)
	s.Has["soffice"], s.Has["browser"] = true, true
	p := Recommend(s)
	if p.Office != "present" || p.Browser != "present" {
		t.Fatalf("got %+v", p)
	}
	// zkAPI's client has no macOS build: no Maximum, said in a note; Enhanced (Tor) is the
	// default, as on Linux (D203).
	if p.ZKAPI || p.Privacy != "enhanced" || !slices.ContainsFunc(p.Notes, func(n string) bool { return strings.Contains(n, "zkAPI") }) {
		t.Fatalf("macOS must default to Enhanced and say Maximum isn't offered: %+v", p)
	}
	old := mac(16, false, false)
	old.Major = 13
	if !slices.ContainsFunc(Recommend(old).Notes, func(n string) bool { return strings.Contains(n, "macOS 13") }) {
		t.Error("a macOS older than the minimum must be named in a note")
	}
	if intel := Recommend(mac(16, true, true)); !slices.ContainsFunc(intel.Notes, func(n string) bool { return strings.Contains(n, "Intel") }) {
		t.Error("an Intel Mac's limits must be named in a note")
	}
}

func TestFacts(t *testing.T) {
	p := Recommend(mac(24, false, false))
	f := p.Facts("arm64")
	if f["ollama"] != "yes" || f["qmodel"] != "qwen3.5:9b" || f["torch"] != "mps" || f["arch"] != "arm64" || f["accel"] != "metal" {
		t.Fatalf("got %v", f)
	}
	p.QLLM = "remote"
	if f := p.Facts("arm64"); f["ollama"] != "no" || f["qmodel"] != "" {
		t.Fatalf("a remote Q-LLM needs no Ollama and no model: %v", f)
	}
	p.PLLM = "local"
	if f := p.Facts("arm64"); f["ollama"] != "yes" || f["pmodel"] != plannerLocal {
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
	// Model calls go through Tor at every level but Regular (D203).
	for level, want := range map[string]bool{"regular": false, "enhanced": true, "maximum": true} {
		var v struct{ Tor bool }
		json.Unmarshal(modelSettings(Plan{QLLM: "remote", PLLM: "remote", Privacy: level}), &v)
		if v.Tor != want {
			t.Errorf("%s: models.json tor = %v", level, v.Tor)
		}
	}
}
