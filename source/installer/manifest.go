package main

import (
	_ "embed"
	"encoding/json"
	"fmt"
	"path/filepath"
	"regexp"
	"strings"
)

// Component is one thing Garuda installs. Exactly one of URL (a file, checked against SHA256),
// Packages (the distro's own package, per family) or Model (pulled by Ollama) is set. A file is
// unpacked into Dest (an archive) or copied there; Run then runs, with {file} and {dest} replaced.
type Component struct {
	ID       string            `json:"id"`
	Name     string            `json:"name"`
	Version  string            `json:"version"`
	Source   string            `json:"source"` // where it really comes from, shown to the user
	URL      string            `json:"url,omitempty"`
	SHA256   string            `json:"sha256,omitempty"`
	Packages map[string]string `json:"packages,omitempty"` // family -> package names
	Model    string            `json:"model,omitempty"`
	Dest     string            `json:"dest,omitempty"`
	Run      []string          `json:"run,omitempty"`
	SizeMB   int               `json:"size_mb"`
	When     map[string]string `json:"when,omitempty"` // every key must match the plan's facts
}

type Manifest struct {
	Release     string      `json:"release"`
	Demo        bool        `json:"demo"`
	ExtensionID string      `json:"extension_id"` // the Web Store's ID, allowed by the native host
	Components  []Component `json:"components"`
	// Dir is the manifest file's folder: a component whose url is a plain file name (an
	// offline bundle) is read from there. Empty for the built-in manifest.
	Dir string `json:"-"`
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
		if c.URL != "" && !remote(c.URL) && (!filepath.IsLocal(c.URL) || strings.Contains(c.URL, ":")) {
			return m, fmt.Errorf("manifest: %s's url must be http(s) or a file name in the manifest's folder", c.ID)
		}
		if c.URL != "" && !hex64.MatchString(c.SHA256) {
			return m, fmt.Errorf("manifest: %s has no valid sha256", c.ID)
		}
		if c.URL != "" && (c.Dest == "" && len(c.Run) == 0 || c.Dest != "" && !filepath.IsAbs(c.Dest)) {
			return m, fmt.Errorf("manifest: %s needs an absolute dest, or run", c.ID)
		}
		if len(c.Packages) > 0 && (c.Packages["deb"] == "" || c.Packages["rpm"] == "") {
			return m, fmt.Errorf("manifest: %s needs both deb and rpm package names", c.ID)
		}
	}
	if !m.Demo && !extensionID.MatchString(m.ExtensionID) {
		return m, fmt.Errorf("manifest: extension_id %q is not a Chrome extension ID", m.ExtensionID)
	}
	return m, nil
}

// remote says whether a component's url is downloaded; otherwise it names a file in the bundle.
func remote(u string) bool {
	return strings.HasPrefix(u, "https://") || strings.HasPrefix(u, "http://")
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
