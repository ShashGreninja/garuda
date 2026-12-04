// tier: unit
package main

import (
	"strings"
	"testing"
)

func ids(cs []Component) map[string]bool {
	m := map[string]bool{}
	for _, c := range cs {
		m[c.ID] = true
	}
	return m
}

func TestDemoManifestLoads(t *testing.T) {
	m, err := LoadManifest(demoManifest)
	if err != nil || !m.Demo || len(m.Components) == 0 {
		t.Fatalf("demo manifest: %v %+v", err, m)
	}
}

func TestManifestRejects(t *testing.T) {
	sha := strings.Repeat("a", 64)
	for name, body := range map[string]string{
		"no sha256":                 `{"demo":true,"components":[{"id":"x","url":"https://a","dest":"/d"}]}`,
		"short sha256":              `{"demo":true,"components":[{"id":"x","url":"https://a","sha256":"abc","dest":"/d"}]}`,
		"two kinds":                 `{"demo":true,"components":[{"id":"x","url":"https://a","sha256":"` + sha + `","dest":"/d","model":"m"}]}`,
		"no kind":                   `{"demo":true,"components":[{"id":"x"}]}`,
		"no rpm name":               `{"demo":true,"components":[{"id":"x","packages":{"deb":"p"}}]}`,
		"repeated id":               `{"demo":true,"components":[{"id":"x","model":"m"},{"id":"x","model":"n"}]}`,
		"a file going nowhere":      `{"demo":true,"components":[{"id":"x","url":"https://a","sha256":"` + sha + `"}]}`,
		"a relative dest":           `{"demo":true,"components":[{"id":"x","url":"https://a","sha256":"` + sha + `","dest":"opt/x"}]}`,
		"real, no extension":        `{"components":[{"id":"x","model":"m"}]}`,
		"real, bad extension":       `{"extension_id":"ABC","components":[{"id":"x","model":"m"}]}`,
		"not json":                  `{`,
		"a file outside the bundle": `{"demo":true,"components":[{"id":"x","url":"../core.tar.gz","sha256":"` + sha + `","dest":"/d"}]}`,
		"an absolute file":          `{"demo":true,"components":[{"id":"x","url":"/srv/core.tar.gz","sha256":"` + sha + `","dest":"/d"}]}`,
		"another scheme":            `{"demo":true,"components":[{"id":"x","url":"ftp://a/core.tar.gz","sha256":"` + sha + `","dest":"/d"}]}`,
	} {
		if _, err := LoadManifest([]byte(body)); err == nil {
			t.Errorf("%s: accepted", name)
		}
	}
	ok := `{"extension_id":"abcdefghijklmnopabcdefghijklmnop","components":[{"id":"x","url":"https://a","sha256":"` + sha + `","run":["true"]}]}`
	if _, err := LoadManifest([]byte(ok)); err != nil {
		t.Errorf("a real manifest with a run-only file: %v", err)
	}
	bundled := strings.Replace(ok, `"https://a"`, `"core.tar.gz"`, 1)
	if _, err := LoadManifest([]byte(bundled)); err != nil {
		t.Errorf("a bundle's file name: %v", err)
	}
}

func TestSelect(t *testing.T) {
	m, _ := LoadManifest(demoManifest)

	gpu := ids(m.Select(Recommend(sys(16, true, nv(12282, "575.64"))).Facts("rpm")))
	for _, want := range []string{"core", "zkapi", "ollama", "qllm-9b", "libreoffice", "browser"} {
		if !gpu[want] {
			t.Errorf("12 GB NVIDIA plan is missing %s", want)
		}
	}
	for _, not := range []string{"ollama-rocm", "qllm-4b", "vulkan", "pllm-27b"} {
		if gpu[not] {
			t.Errorf("12 GB NVIDIA plan should not have %s", not)
		}
	}

	remote := ids(m.Select(Recommend(sys(8, true)).Facts("deb")))
	for _, not := range []string{"ollama", "qllm-4b", "qllm-9b", "vulkan"} {
		if remote[not] {
			t.Errorf("a remote Q-LLM plan should not have %s", not)
		}
	}
	if !remote["zkapi"] {
		t.Error("zkAPI is always installed")
	}

	vk := Recommend(sys(16, true, GPU{Vendor: "amd", Name: "AMD", VRAMMB: 8176, GFX: "gfx1031"}))
	if !ids(m.Select(vk.Facts("deb")))["vulkan"] {
		t.Error("a Vulkan plan with a local model needs the Vulkan runtime")
	}
	vk.QLLM = "remote"
	if ids(m.Select(vk.Facts("deb")))["vulkan"] {
		t.Error("no local model, no Vulkan runtime")
	}
}
