// tier: unit
package main

import (
	"bufio"
	"fmt"
	"os"
	"strings"
	"testing"

	"golang.org/x/sys/unix"
)

// regression: policy-engine D248
func TestMatchKeystore(t *testing.T) {
	for _, tc := range []struct {
		names        []string
		answer, want string
		ambiguous    bool
	}{
		{[]string{"tests"}, "TESTS", "tests", false},
		{[]string{"TESTS"}, "tests", "TESTS", false},
		{[]string{"TESTS", "tests"}, "TESTS", "TESTS", false},
		{[]string{"TESTS", "tests"}, "Tests", "", true},
		{[]string{"tests"}, "other", "", false},
	} {
		if match, ambiguous := matchKeystore(tc.names, tc.answer); match != tc.want || ambiguous != tc.ambiguous {
			t.Errorf("%v / %q matched %q, ambiguous=%v", tc.names, tc.answer, match, ambiguous)
		}
	}
}

// regression: policy-engine D248
func TestPromptInputLeavesNextLineForNextReader(t *testing.T) {
	input := strings.NewReader("TESTS\nnext prompt\n")
	first := bufio.NewReader(promptInput{input})
	second := bufio.NewReader(input)
	if line, err := first.ReadString('\n'); err != nil || line != "TESTS\n" {
		t.Fatalf("first prompt read %q (%v)", line, err)
	}
	if line, err := second.ReadString('\n'); err != nil || line != "next prompt\n" {
		t.Fatalf("second prompt read %q (%v)", line, err)
	}
}

// regression: policy-engine D248
func TestDiscardInputClearsQueuedTerminalLine(t *testing.T) {
	master, err := os.OpenFile("/dev/ptmx", os.O_RDWR|unix.O_NOCTTY, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer master.Close()
	if err := unix.IoctlSetPointerInt(int(master.Fd()), unix.TIOCSPTLCK, 0); err != nil {
		t.Fatal(err)
	}
	n, err := unix.IoctlGetInt(int(master.Fd()), unix.TIOCGPTN)
	if err != nil {
		t.Fatal(err)
	}
	tty, err := os.OpenFile(fmt.Sprintf("/dev/pts/%d", n), os.O_RDWR|unix.O_NOCTTY, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer tty.Close()
	if _, err := master.WriteString("queued text\n"); err != nil {
		t.Fatal(err)
	}
	fds := []unix.PollFd{{Fd: int32(tty.Fd()), Events: unix.POLLIN}}
	if ready, err := unix.Poll(fds, 1000); err != nil || ready != 1 {
		t.Fatalf("terminal never received the input: %d, %v", ready, err)
	}
	if err := discardInput(tty); err != nil {
		t.Fatal(err)
	}
	if ready, err := unix.Poll(fds, 0); err != nil || ready != 0 {
		t.Fatalf("queued input survived the prompt handoff: %d, %v", ready, err)
	}
}
