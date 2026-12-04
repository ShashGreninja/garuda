// Garuda installs the wallet: it reads the machine, proposes an installation map the user can
// change, asks for the privacy mode and installs what the manifest lists for that map.
package main

import (
	"bufio"
	"flag"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"syscall"
	"time"
)

func main() {
	args := os.Args[1:]
	uninstall := len(args) > 0 && args[0] == "uninstall"
	if uninstall {
		args = args[1:]
	}
	fs := flag.NewFlagSet("garuda", flag.ExitOnError)
	demo := fs.Bool("demo", false, "walk through the whole install without changing anything")
	manifestPath := fs.String("manifest", "", "component list (default: manifest.json beside garuda)")
	fs.Usage = func() {
		fmt.Fprintln(os.Stderr, "usage: garuda [--demo] [--manifest FILE]\n       garuda uninstall [--demo]")
		fs.PrintDefaults()
	}
	_ = fs.Parse(args)

	if *manifestPath == "" && !uninstall {
		if exe, err := os.Executable(); err == nil {
			bundled := filepath.Join(filepath.Dir(exe), "manifest.json")
			if _, err := os.Stat(bundled); err == nil {
				*manifestPath = bundled
			} else if !os.IsNotExist(err) {
				fail(err)
			}
		}
	}
	raw := demoManifest
	if *manifestPath != "" {
		b, err := os.ReadFile(*manifestPath)
		if err != nil {
			fail(err)
		}
		raw = b
	}
	man, err := LoadManifest(raw)
	if err != nil {
		fail(err)
	}
	if *manifestPath != "" {
		man.Dir, err = filepath.Abs(filepath.Dir(*manifestPath))
		if err != nil {
			fail(err)
		}
	}
	if man.Arch != "" && man.Arch != runtime.GOARCH {
		fail(fmt.Errorf("this bundle targets %s, but Garuda is running as %s", man.Arch, runtime.GOARCH))
	}
	// The built-in manifest is a demo: its components aren't fixed yet (the harness is still
	// changing). A real install needs a real manifest.
	if man.Demo && !*demo && !uninstall {
		fail(fmt.Errorf("the built-in manifest (%s) is a demo: run with --demo, or give a real one with --manifest", man.Release))
	}
	if !*demo && os.Geteuid() != 0 {
		elevate()
	}
	if uninstall {
		fmt.Print(uninstallPlan(*demo))
		if *demo || !confirm("Remove Garuda? [y/N] ") {
			return
		}
		if err := Uninstall(); err != nil {
			fail(err)
		}
		fmt.Println("Removed. Your wallet data is still in " + engineHome + ".")
		return
	}
	owner := or(os.Getenv("SUDO_USER"), os.Getenv("USER"))
	privacy, err := runUI(man, *demo, owner)
	if err != nil {
		fail(err)
	}
	if privacy != "" {
		if *demo {
			agents, err := runHarnessUI()
			if err != nil {
				fail(err)
			}
			if len(agents) != 0 {
				fmt.Println("Demo: Garuda would connect the selected coding agents.")
				printAgentInstructions(os.Stdout, agents)
			}
			return
		}
		if err := finish(os.Stdin, os.Stdout, privacy); err != nil {
			fail(err)
		}
		input := bufio.NewReader(os.Stdin)
		wallet, err := ownerWallet(owner, input, os.Stdout)
		if err != nil {
			fmt.Fprintln(os.Stderr, "Wallet setup did not finish.", err)
			wallet = ""
		}
		// A network that blocks Tor leaves the wallet unable to reach the chain: say so (D203).
		torReady := privacy != "regular" && waitTor(torAddr, 2*time.Minute, os.Stdout)
		if privacy != "regular" && !torReady {
			fmt.Println("\nTor can't connect from this network: it may block Tor. Until it can, the wallet can't\n" +
				"reach the chain or remote models. Try another network, or run garuda again and pick Regular\n" +
				"(or turn Tor off in the wallet's Preferences, F6).")
		}
		if privacy == "maximum" {
			configured := false
			if torReady && confirmFrom(input, "\nSet up zkAPI on Sepolia now? [y/N] ") {
				if err := configureZKAPI(owner, os.Stdin, os.Stdout); err != nil {
					fmt.Fprintln(os.Stdout, "zkAPI setup is incomplete.", err)
				} else {
					configured = true
				}
			}
			if !torReady {
				fmt.Fprintln(os.Stdout, "zkAPI setup requires a working Tor connection.")
			}
			if !configured {
				fmt.Fprintln(os.Stdout, "To finish setup later, rerun Garuda with Maximum selected.")
			}
			fmt.Fprintln(os.Stdout, "Manage zkAPI funding in the wallet's zkAPI panel (F7).")
		}
		if wallet != "" {
			agents, err := runHarnessUI()
			if err == nil {
				_, err = connectAgents(owner, wallet, agents, os.Stdout)
			}
			if err != nil {
				fmt.Fprintln(os.Stderr, "Agent setup did not finish.", err)
			}
		}
		fmt.Println("Done. Open a new terminal and run: wallet")
	}
}

// elevate runs Garuda again through sudo, which asks for the password itself; SUDO_USER then
// names the owner.
func elevate() {
	self, err := os.Executable()
	if err != nil {
		fail(err)
	}
	sudo, err := exec.LookPath("sudo")
	if err != nil {
		fail(fmt.Errorf("Garuda installs system pieces and needs root, and sudo isn't installed"))
	}
	fmt.Fprintln(os.Stderr, "Garuda needs root to install the engine and its service. Asking sudo.")
	fail(syscall.Exec(sudo, append([]string{"sudo", "--", self}, os.Args[1:]...), os.Environ()))
}

func confirm(q string) bool {
	return confirmFrom(bufio.NewReader(os.Stdin), q)
}

func confirmFrom(input *bufio.Reader, q string) bool {
	fmt.Print(q)
	a, _ := input.ReadString('\n')
	return strings.EqualFold(strings.TrimSpace(a), "y")
}

// uninstallPlan says what `garuda uninstall` removes and what it keeps. Wallet data stays, and so
// does the policy-engine user that owns it, so a later install can read it again.
func uninstallPlan(demo bool) string {
	var b strings.Builder
	b.WriteString(wordmark() + "\n")
	if demo {
		b.WriteString(sChip.Render("DEMO") + sMuted.Render("  nothing on this machine is changed") + "\n")
	}
	b.WriteString("\n")
	b.WriteString(sTitle.Render("garuda uninstall") + "\n")
	b.WriteString(sText.Render("Removes:") + "\n")
	for _, s := range []string{
		InstallRoot + " (Ollama, its models, Tesseract, Tor, zkAPI programs and proof files)",
		pipelineRoot + " (the pipeline, Python, the classifiers, the browser)",
		"/usr/local/bin/policy-engine, wallet, wallet-host, cast",
		"the policy engine's launch daemon (" + plistPath + ")",
		"Tor's launch daemon (" + torPlist + ") and its data in " + torHome,
		"the extension's native-host registrations",
	} {
		b.WriteString(sMuted.Render("  − ") + sText.Render(s) + "\n")
	}
	b.WriteString("\n" + sText.Render("Keeps:") + "\n")
	for _, s := range []string{
		engineHome + ": your store, history and keystores",
		"the _policyengine account and pe-clients group, which own that data",
		"the " + torUser + " account",
		"~/.config/wallet: model settings and API keys",
		"LibreOffice in /Applications (other apps may use it)",
	} {
		b.WriteString(sAccent.Render("  ✓ ") + sText.Render(s) + "\n")
	}
	return b.String()
}

func fail(err error) {
	fmt.Fprintln(os.Stderr, "garuda:", err)
	os.Exit(2)
}
