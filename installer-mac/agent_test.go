// tier: unit
package main

import (
	"slices"
	"testing"
)

func TestCodingAgentSetupCanBeSkipped(t *testing.T) {
	model, cmd := (harnessModel{}).key("enter")
	if cmd == nil || len(model.(harnessModel).selected()) != 0 {
		t.Fatal("the default choice must finish without selecting clients")
	}
}

func TestCodingAgentSetupAcceptsMultipleClients(t *testing.T) {
	var model harnessModel
	for _, key := range []string{"down", "enter", " ", "down", " ", "enter"} {
		next, _ := model.key(key)
		model = next.(harnessModel)
	}
	var selected []string
	for _, client := range model.selected() {
		selected = append(selected, client.id)
	}
	if !slices.Equal(selected, []string{"claude", "codex"}) {
		t.Fatalf("selected %v", selected)
	}
}
