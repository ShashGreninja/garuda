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
		"no sha256":            `{"demo":true,"components":[{"id":"x","url":"https://a","dest":"/d"}]}`,
		"short sha256":         `{"demo":true,"components":[{"id":"x","url":"https://a","sha256":"abc","dest":"/d"}]}`,
		"two kinds":            `{"demo":true,"components":[{"id":"x","url":"https://a","sha256":"` + sha + `","dest":"/d","model":"m"}]}`,
		"no kind":              `{"demo":true,"components":[{"id":"x"}]}`,
		"distro packages":      `{"demo":true,"components":[{"id":"x","packages":{"deb":"p"}}]}`,
		"repeated id":          `{"demo":true,"components":[{"id":"x","model":"m"},{"id":"x","model":"n"}]}`,
		"a file going nowhere": `{"demo":true,"components":[{"id":"x","url":"https://a","sha256":"` + sha + `"}]}`,
		"a relative dest":      `{"demo":true,"components":[{"id":"x","url":"https://a","sha256":"` + sha + `","dest":"opt/x"}]}`,
		"ungated zkAPI":        `{"demo":true,"components":[{"id":"zkapi-arm64","url":"https://a","sha256":"` + sha + `","dest":"/opt/garuda/zkapi"}]}`,
		"real, no extension":   `{"components":[{"id":"x","model":"m"}]}`,
		"real, bad extension":  `{"extension_id":"ABC","components":[{"id":"x","model":"m"}]}`,
		"not json":             `{`,
	} {
		if _, err := LoadManifest([]byte(body)); err == nil {
			t.Errorf("%s: accepted", name)
		}
	}
	ok := `{"extension_id":"abcdefghijklmnopabcdefghijklmnop","components":[{"id":"x","url":"https://a","sha256":"` + sha + `","run":["true"]}]}`
	if _, err := LoadManifest([]byte(ok)); err != nil {
		t.Errorf("a real manifest with a run-only file: %v", err)
	}
}

func TestSelect(t *testing.T) {
	m, _ := LoadManifest(demoManifest)

	arm := ids(m.Select(Recommend(mac(24, false, false)).Facts("arm64")))
	for _, want := range []string{"core-arm64", "torch-mps", "ollama", "qllm-9b", "libreoffice-arm64", "browser", "tesseract", "tor-arm64"} {
		if !arm[want] {
			t.Errorf("24 GB Apple Silicon plan is missing %s", want)
		}
	}
	for _, not := range []string{"core-amd64", "torch-intel", "libreoffice-amd64", "qllm-4b", "pllm-27b"} {
		if arm[not] {
			t.Errorf("24 GB Apple Silicon plan should not have %s", not)
		}
	}

	intel := ids(m.Select(Recommend(mac(8, true, true)).Facts("amd64")))
	for _, not := range []string{"ollama", "qllm-4b", "qllm-9b", "core-arm64", "torch-mps"} {
		if intel[not] {
			t.Errorf("a remote Q-LLM on Intel should not have %s", not)
		}
	}
	if !intel["core-amd64"] || !intel["torch-intel"] || !intel["tor-amd64"] || intel["tor-arm64"] {
		t.Error("an Intel Mac gets the Intel core, the last Intel PyTorch and Intel Tor")
	}
	for _, c := range m.Components {
		if c.ID == "libreoffice-arm64" && c.Dest != "/Applications" {
			t.Errorf("LibreOffice's app goes to /Applications, got %q", c.Dest)
		}
	}
}
