package main

import (
	_ "embed"
	"encoding/json"
	"fmt"
	"regexp"
)

// Component is one thing Garuda installs. Exactly one of URL (a file, checked against SHA256),
// Packages (the distro's own package, per family) or Model (pulled by Ollama) is set.
type Component struct {
	ID       string            `json:"id"`
	Name     string            `json:"name"`
	Version  string            `json:"version"`
	Source   string            `json:"source"` // where it really comes from, shown to the user
	URL      string            `json:"url,omitempty"`
	SHA256   string            `json:"sha256,omitempty"`
	Packages map[string]string `json:"packages,omitempty"` // family -> package names
	Model    string            `json:"model,omitempty"`
	SizeMB   int               `json:"size_mb"`
	When     map[string]string `json:"when,omitempty"` // every key must match the plan's facts
}

type Manifest struct {
	Release    string      `json:"release"`
	Demo       bool        `json:"demo"`
	Components []Component `json:"components"`
}

//go:embed manifest.demo.json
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
		for _, set := range []bool{c.URL != "", len(c.Packages) > 0, c.Model != ""} {
			if set {
				kinds++
			}
		}
		if kinds != 1 {
			return m, fmt.Errorf("manifest: %s needs exactly one of url, packages or model", c.ID)
		}
		if c.URL != "" && !hex64.MatchString(c.SHA256) {
			return m, fmt.Errorf("manifest: %s has no valid sha256", c.ID)
		}
		if len(c.Packages) > 0 && (c.Packages["deb"] == "" || c.Packages["rpm"] == "") {
			return m, fmt.Errorf("manifest: %s needs both deb and rpm package names", c.ID)
		}
	}
	return m, nil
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
