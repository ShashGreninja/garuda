// tier: unit
package main

import (
	"errors"
	"strings"
	"testing"

	tea "github.com/charmbracelet/bubbletea"
	"github.com/charmbracelet/lipgloss"
	"github.com/charmbracelet/x/ansi"
)

func press(m model, keys ...string) model {
	for _, k := range keys {
		var msg tea.KeyMsg
		switch k {
		case "enter":
			msg = tea.KeyMsg{Type: tea.KeyEnter}
		case "up":
			msg = tea.KeyMsg{Type: tea.KeyUp}
		case "down":
			msg = tea.KeyMsg{Type: tea.KeyDown}
		case "left":
			msg = tea.KeyMsg{Type: tea.KeyLeft}
		case "right":
			msg = tea.KeyMsg{Type: tea.KeyRight}
		default:
			msg = tea.KeyMsg{Type: tea.KeyRunes, Runes: []rune(k)}
		}
		next, _ := m.Update(msg)
		m = next.(model)
	}
	return m
}

func started(t *testing.T, s System) model {
	t.Helper()
	man, _ := LoadManifest(demoManifest)
	m := newModel(man, true, "alice")
	next, _ := m.Update(detectedMsg(s))
	next, _ = next.(model).Update(splashDoneMsg{})
	return next.(model)
}

func TestFlowToDone(t *testing.T) {
	m := started(t, sys(16, true, nv(12282, "575.64")))
	if m.screen != scMap {
		t.Fatalf("screen %d, want the map", m.screen)
	}
	t.Log("\n" + m.View())

	m = press(m, "m")
	if m.screen != scModel || !strings.Contains(m.View(), "qwen3.5:9b") {
		t.Fatal("m must show the suggested model")
	}
	t.Log("\n" + m.View())
	m = press(m, "x", "right") // back to the map, then switch the Q-LLM to remote
	if m.plan.QLLM != "remote" || !strings.Contains(m.View(), "changed") {
		t.Fatalf("the Q-LLM row didn't change: %s", m.plan.QLLM)
	}
	m = press(m, "r")
	if m.plan.QLLM != "local" {
		t.Fatal("r must restore the recommendation")
	}
	m = press(m, "down", "down", "right") // Select Quick from the install-profile row.
	if m.plan.Office != "skip" {
		t.Fatalf("office = %s", m.plan.Office)
	}

	m = press(m, "enter")
	if m.screen != scPrivacy {
		t.Fatal("enter on the map opens the privacy selector")
	}
	t.Log("\n" + m.View())
	m = press(m, "left", "enter")
	if m.screen != scInstall || m.plan.Privacy != "regular" {
		t.Fatalf("screen %d privacy %s", m.screen, m.plan.Privacy)
	}
	for _, s := range m.steps {
		if strings.Contains(s.label, "LibreOffice") {
			t.Fatal("LibreOffice was skipped on the map but is still installed")
		}
	}
	w, h := lipgloss.Width(m.viewInstall()), lipgloss.Height(m.viewInstall())
	for i := 0; i < 10000 && m.screen == scInstall; i++ {
		if gw, gh := lipgloss.Width(m.viewInstall()), lipgloss.Height(m.viewInstall()); gw != w || gh != h {
			t.Fatalf("the install box changed size at step %d: %dx%d, was %dx%d", m.stepAt, gw, gh, w, h)
		}
		next, _ := m.Update(tickMsg{})
		m = next.(model)
	}
	if m.screen != scDone {
		t.Fatal("the simulated install never finished")
	}
	t.Log("\n" + m.View())
}

// regression: policy-engine D249
func TestFullAndQuickInstallProfiles(t *testing.T) {
	for _, installed := range []bool{false, true} {
		s := sys(4, true)
		s.Has["soffice"], s.Has["browser"] = installed, installed
		m := started(t, s)
		want := "install"
		if installed {
			want = "present"
		}
		if m.plan.Office != want || m.plan.Browser != want {
			t.Fatalf("Full with installed=%v: %+v", installed, m.plan)
		}
		selected := ids(m.selected())
		if selected["libreoffice"] != !installed || selected["browser"] != !installed || selected["browser-libs"] != !installed {
			t.Fatalf("Full selected wrong components with installed=%v: %v", installed, selected)
		}
		m = press(m, "down", "down", "right")
		selected = ids(m.selected())
		if selected["libreoffice"] || selected["browser"] || selected["browser-libs"] || !selected["core"] {
			t.Fatalf("Quick selected wrong components: %v", selected)
		}
		m = press(m, "left")
		if m.plan.Office != want || m.plan.Browser != want {
			t.Fatalf("switching back to Full did not restore %s: %+v", want, m.plan)
		}
	}
}

func TestLandlockMissingAsksFirst(t *testing.T) {
	s := sys(16, true)
	s.Landlock = 0
	m := started(t, s)
	if m.screen != scLandlock {
		t.Fatalf("screen %d, want the Landlock warning", m.screen)
	}
	if m = press(m, "enter"); !m.quitting {
		t.Fatal("the first choice on the Landlock warning must quit")
	}
	m = press(started(t, s), "down", "enter")
	if m.screen != scMap {
		t.Fatal("choosing to continue opens the map")
	}
}

// regression: policy-engine D236
// Nothing installed uses PyTorch, so an old NVIDIA driver no longer stops at a question.
func TestOldDriverGoesStraightToTheMap(t *testing.T) {
	m := started(t, sys(16, true, nv(12282, "535.1")))
	if m.screen != scMap {
		t.Fatalf("screen %d, want the map", m.screen)
	}
	for _, r := range m.rows() {
		if strings.Contains(r.label, "PyTorch") {
			t.Fatal("the map still offers a PyTorch build")
		}
	}
}

// A real install runs each step once, in order, and stops at the first error with it on screen.
// regression: policy-engine D226
func TestRealInstallStopsAtTheFirstError(t *testing.T) {
	m := started(t, sys(16, true))
	m.inst = &Installer{Manifest: m.manifest, Owner: "alice"}
	m = press(m, "enter", "enter") // the map, then enhanced privacy (Tor), highlighted first
	if m.screen != scInstall {
		t.Fatalf("screen %d, want the install", m.screen)
	}
	var ran []int
	for i := range m.steps {
		m.steps[i].run = func() error {
			ran = append(ran, i)
			if i == 2 {
				return errors.New("the download's SHA-256 is not the manifest's")
			}
			return nil
		}
	}
	cmd := m.runStep()
	for cmd != nil {
		next, c := m.Update(cmd())
		m, cmd = next.(model), c
	}
	if len(ran) != 3 || ran[2] != 2 {
		t.Fatalf("ran steps %v, want 0, 1, 2 and no more", ran)
	}
	if m.screen != scDone || m.err == nil || !strings.Contains(m.View(), "The install stopped") {
		t.Fatalf("screen %d err %v:\n%s", m.screen, m.err, m.View())
	}
	if m.inst.Plan.Privacy != "enhanced" {
		t.Errorf("the installer got privacy %q", m.inst.Plan.Privacy)
	}
	// Debian once ran dnf: the family never reached the installer.
	if m.inst.Family != "rpm" {
		t.Errorf("the installer got family %q, want the detected rpm", m.inst.Family)
	}
}

// Highlighting maximum privacy shows what zkAPI's setup will involve, before anything is
// chosen; the other levels, or a machine without zkAPI, show none of it.
// regression: policy-engine D230
func TestMaximumPrivacyPreviewsTheZkapiSetup(t *testing.T) {
	m := press(started(t, sys(16, true)), "enter") // the map, then the privacy screen
	if strings.Contains(ansi.Strip(m.View()), "What zkAPI setup involves") {
		t.Error("the preview shows with enhanced privacy highlighted")
	}
	m = press(m, "right")
	plain := func(m model) string {
		return strings.Join(strings.Fields(strings.NewReplacer("│", " ", "┃", " ").Replace(ansi.Strip(m.View()))), " ")
	}
	v := plain(m)
	for _, want := range []string{"What zkAPI setup involves", "Sepolia (test ETH)",
		"testnet password", "Back that folder up", "network fees are extra", "checks every 5 seconds",
		"maximum network fee", "wallet's zkAPI panel (F7)", "run garuda again"} {
		if !strings.Contains(v, want) {
			t.Errorf("the preview lacks %q:\n%s", want, m.View())
		}
	}
	if strings.Contains(strings.ToLower(v), "mainnet") {
		t.Error("Maximum privacy offered mainnet")
	}
	if strings.Contains(plain(press(m, "left", "left")), "What zkAPI setup involves") {
		t.Error("the preview shows with regular privacy highlighted")
	}
	s := sys(16, true)
	s.Arch = "arm64"
	m = press(started(t, s), "enter", "right")
	if strings.Contains(plain(m), "What zkAPI setup involves") || m.cursor != 1 {
		t.Errorf("a machine without zkAPI reached maximum (cursor %d)", m.cursor)
	}
}
