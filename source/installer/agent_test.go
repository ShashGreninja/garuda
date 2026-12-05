// tier: unit
package main

import (
	"slices"
	"strings"
	"testing"
)

func TestHarnessWizardNoSkipsSetup(t *testing.T) {
	m := harnessModel{}
	if !strings.Contains(m.View(), "Do you plan to use a coding agent") {
		t.Fatal("setup must ask before showing the harness choices")
	}
	next, cmd := m.key("enter")
	if cmd == nil || len(next.(harnessModel).selected()) != 0 {
		t.Fatal("Enter on No should leave without choosing any harnesses")
	}
}

func TestHarnessWizardSelectsMultiple(t *testing.T) {
	m := harnessModel{}
	for _, key := range []string{"j", "enter", "enter", " ", "j", " ", "j", " ", "j", " ", " ", "enter"} {
		next, cmd := m.key(key)
		m = next.(harnessModel)
		if key == "enter" && cmd != nil {
			break
		}
	}
	var got []string
	for _, agent := range m.selected() {
		got = append(got, agent.id)
	}
	if want := []string{"claude", "codex", "antigravity"}; !slices.Equal(got, want) {
		t.Fatalf("selected %v, want %v", got, want)
	}
	next, _ := m.key("esc")
	next, cmd := next.(harnessModel).key("enter")
	if cmd == nil || len(next.(harnessModel).selected()) != 0 {
		t.Fatal("going back and choosing No must clear the selections")
	}
}

func TestHarnessWizardQuitDiscardsSelection(t *testing.T) {
	m := harnessModel{selecting: true}
	next, _ := m.key(" ")
	next, cmd := next.(harnessModel).key("ctrl+c")
	if cmd == nil || len(next.(harnessModel).selected()) != 0 {
		t.Fatal("cancelling must discard the selections")
	}
}
