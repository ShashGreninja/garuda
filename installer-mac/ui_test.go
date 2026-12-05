// tier: unit
package main

import (
	"errors"
	"slices"
	"strings"
	"testing"

	tea "github.com/charmbracelet/bubbletea"
	"github.com/charmbracelet/lipgloss"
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

// regression: PR #124
func TestOlderManifestCanInstallInRegularMode(t *testing.T) {
	m := started(t, mac(24, false, false))
	m.manifest.Components = slices.DeleteFunc(m.manifest.Components, func(c Component) bool {
		return c.Dest == torDir
	})
	privacy := press(m, "enter")
	regular := press(privacy, "left", "enter")
	if regular.err != nil || regular.screen != scInstall {
		t.Fatalf("Regular did not reach install: %v", regular.err)
	}
	for _, step := range regular.steps {
		if step.label == "Set up Tor's account and launch daemon" {
			t.Fatal("Regular still tries to set up Tor")
		}
	}
	enhanced := press(privacy, "enter")
	if enhanced.err == nil || enhanced.screen == scInstall || len(enhanced.steps) != 0 {
		t.Fatal("Enhanced should refuse a missing Tor bundle before any install step")
	}
}

func TestFlowToDone(t *testing.T) {
	m := started(t, mac(24, false, false))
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
	m = press(m, "down", "down", "right") // LibreOffice: install -> skip
	if m.plan.Office != "skip" {
		t.Fatalf("office = %s", m.plan.Office)
	}

	m = press(m, "enter")
	if m.screen != scPrivacy {
		t.Fatal("enter on the map opens the privacy selector")
	}
	t.Log("\n" + m.View())
	if levels[m.cursor] != "enhanced" {
		t.Fatalf("the privacy screen opens on %s, want the plan's Enhanced", levels[m.cursor])
	}
	if m = press(m, "right"); levels[m.cursor] != "maximum" {
		t.Fatal("the Apple Silicon demo bundle should make Maximum selectable")
	}
	m = press(m, "left", "left", "enter")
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

func TestMaximumIncludesZKAPIOnlyOnEligibleMacs(t *testing.T) {
	arm := mac(16, false, false)
	m := press(started(t, arm), "enter", "right", "enter")
	if m.plan.Privacy != "maximum" || !ids(m.selected())[zkapiComponentID] {
		t.Fatal("Maximum on Apple Silicon should install the zkAPI bundle")
	}
	m = press(started(t, arm), "enter", "enter")
	if m.plan.Privacy != "enhanced" || ids(m.selected())[zkapiComponentID] {
		t.Fatal("Enhanced should not install the zkAPI bundle")
	}
	m = press(started(t, mac(16, true, true)), "enter", "right")
	if levels[m.cursor] != "enhanced" {
		t.Fatal("Intel should not offer Maximum")
	}
	manifest, err := LoadManifest(demoManifest)
	if err != nil {
		t.Fatal(err)
	}
	arm.Seatbelt = false
	if manifest.offersZKAPI(arm) {
		t.Fatal("Maximum requires Seatbelt")
	}
	if (Manifest{}).offersZKAPI(mac(16, false, false)) {
		t.Fatal("Maximum requires a bundle in the manifest")
	}
}

// regression: policy-engine D247
func TestDoneShowsUnpackedStepsAndOnlyWarnsForUnregisteredBrowsers(t *testing.T) {
	m := model{
		manifest: Manifest{ExtensionUnpacked: true},
		inst: &Installer{
			hosts: []string{chromeHostPath},
			skippedHosts: []string{
				"/profile/Google/Chrome/NativeMessagingHosts",
				"/profile/BraveSoftware/Brave-Browser/NativeMessagingHosts",
				"/profile/Chromium/NativeMessagingHosts",
			},
		},
	}
	view := m.viewDone()
	for _, want := range []string{"chrome://extensions", "brave://extensions", "Developer mode", "Load unpacked", "profile registration for Chromium"} {
		if !strings.Contains(view, want) {
			t.Errorf("missing %q from completion screen", want)
		}
	}
	for _, stale := range []string{"Chrome Web Store", "Full Disk Access", "registration for Chrome", "registration for Brave"} {
		if strings.Contains(view, stale) {
			t.Errorf("completion screen still shows %q", stale)
		}
	}
}

func TestSandboxMissingAsksFirst(t *testing.T) {
	s := mac(16, false, false)
	s.Seatbelt = false
	m := started(t, s)
	if m.screen != scSandbox {
		t.Fatalf("screen %d, want the sandbox warning", m.screen)
	}
	if m = press(m, "enter"); !m.quitting {
		t.Fatal("the first choice on the sandbox warning must quit")
	}
	m = press(started(t, s), "down", "enter")
	if m.screen != scMap {
		t.Fatal("choosing to continue opens the map")
	}
}

// A real install runs each step once, in order, and stops at the first error with it on screen.
func TestRealInstallStopsAtTheFirstError(t *testing.T) {
	m := started(t, mac(16, false, false))
	m.inst = &Installer{Manifest: m.manifest, Owner: "alice"}
	m = press(m, "enter", "enter") // the map, then privacy (the default, Enhanced)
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
}
