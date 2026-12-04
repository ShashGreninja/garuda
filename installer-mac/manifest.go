package main

import (
	_ "embed"
	"encoding/json"
	"fmt"
	"path/filepath"
	"regexp"
)

// Component is one thing Garuda installs on macOS. Exactly one of URL (a file, checked against
// SHA256) or Model (pulled by Ollama) is set: macOS has no distribution packages, so LibreOffice is
// its disk image. A file is unpacked into Dest (an archive, or a disk image's app) or copied there;
// Run then runs, with {file} and {dest} replaced.
type Component struct {
	ID      string            `json:"id"`
	Name    string            `json:"name"`
	Version string            `json:"version"`
	Source  string            `json:"source"` // where it really comes from, shown to the user
	URL     string            `json:"url,omitempty"`
	SHA256  string            `json:"sha256,omitempty"`
	Model   string            `json:"model,omitempty"`
	Dest    string            `json:"dest,omitempty"`
	Run     []string          `json:"run,omitempty"`
	SizeMB  int               `json:"size_mb"`
	When    map[string]string `json:"when,omitempty"` // every key must match the plan's facts
}

type Manifest struct {
	Dir               string      `json:"-"`
	Arch              string      `json:"arch,omitempty"`
	Release           string      `json:"release"`
	Demo              bool        `json:"demo"`
	ExtensionID       string      `json:"extension_id"` // the extension ID allowed by the native host
	ExtensionUnpacked bool        `json:"extension_unpacked,omitempty"`
	Components        []Component `json:"components"`
}

const zkapiComponentID = "zkapi-arm64"

//go:embed manifest.mac.demo.json
var demoManifest []byte

var hex64 = regexp.MustCompile(`^[0-9a-f]{64}$`)

func LoadManifest(b []byte) (Manifest, error) {
	var m Manifest
	if err := json.Unmarshal(b, &m); err != nil {
		return m, fmt.Errorf("manifest: %w", err)
	}
	seen := map[string]bool{}
	for _, c := range m.Components {
		if c.ID == "" || seen[c.ID] {
			return m, fmt.Errorf("manifest: missing or repeated id %q", c.ID)
		}
		seen[c.ID] = true
		kinds := 0
		for _, set := range []bool{c.URL != "", c.Model != ""} {
			if set {
				kinds++
			}
		}
		if kinds != 1 {
			return m, fmt.Errorf("manifest: %s needs exactly one of url or model", c.ID)
		}
		if c.URL != "" && !hex64.MatchString(c.SHA256) {
			return m, fmt.Errorf("manifest: %s has no valid sha256", c.ID)
		}
		if c.URL != "" && (c.Dest == "" && len(c.Run) == 0 || c.Dest != "" && !filepath.IsAbs(c.Dest)) {
			return m, fmt.Errorf("manifest: %s needs an absolute dest, or run", c.ID)
		}
		if c.ID == zkapiComponentID && (c.URL == "" || c.Dest != zkapiDir || len(c.Run) != 0 ||
			len(c.When) != 2 || c.When["arch"] != "arm64" || c.When["privacy"] != "maximum") {
			return m, fmt.Errorf("manifest: %s needs a bundle for Apple Silicon and Maximum privacy", c.ID)
		}
	}
	if !m.Demo && !extensionID.MatchString(m.ExtensionID) {
		return m, fmt.Errorf("manifest: extension_id %q is not a Chrome extension ID", m.ExtensionID)
	}
	return m, nil
}

func (m Manifest) offersZKAPI(s System) bool {
	if !s.AppleSilicon || s.Arch != "arm64" || !s.Seatbelt {
		return false
	}
	for _, c := range m.Components {
		if c.ID == zkapiComponentID {
			return true
		}
	}
	return false
}

// Select keeps the components whose `when` matches the plan's facts.
func (m Manifest) Select(facts map[string]string) []Component {
	var out []Component
	for _, c := range m.Components {
		ok := true
		for k, v := range c.When {
			ok = ok && facts[k] == v
		}
		if ok {
			out = append(out, c)
		}
	}
	return out
}

func TotalMB(cs []Component) (n int) {
	for _, c := range cs {
		n += c.SizeMB
	}
	return n
}
