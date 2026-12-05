// Garuda installs the wallet: it reads the machine, proposes an installation map the user can
// change, asks for the privacy level and installs what the manifest lists for that map.
package main

import (
	"bufio"
	"flag"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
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
	manifestPath := fs.String("manifest", "", "read the component list from this file (default: manifest.json next to garuda, else the built-in demo)")
	check := fs.Bool("check-bundle", false, "verify the release files beside Garuda and exit")
	browser := fs.Bool("add-browser", false, "install the optional browser from the release used for this wallet")
	fs.Usage = func() {
		fmt.Fprintln(os.Stderr, "usage: garuda [--demo] [--manifest FILE]\n       garuda uninstall [--demo]")
		fs.PrintDefaults()
	}
	_ = fs.Parse(args)
	if *browser && (*demo || *check || uninstall) {
		fail(fmt.Errorf("--add-browser must be used on its own"))
	}

	// A release carries a signed manifest. Development builds can still use a sidecar.
	signed := releaseManifest != "" && !*demo && !uninstall
	if !signed && !uninstall && *manifestPath == "" {
		if exe, err := os.Executable(); err == nil {
			if p := filepath.Join(filepath.Dir(exe), "manifest.json"); exists(p) {
				*manifestPath = p
			}
		}
	}
	raw := demoManifest
	if signed {
		if *manifestPath != "" {
			fail(fmt.Errorf("this release uses its signed embedded manifest"))
		}
		var err error
		raw, err = embeddedManifest()
		if err != nil {
			fail(err)
		}
	} else if !uninstall && *manifestPath != "" {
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
	if signed {
		exe, err := os.Executable()
		if err != nil {
			fail(err)
		}
		man.Dir = filepath.Dir(exe)
	} else if !uninstall && *manifestPath != "" {
		if man.Dir, err = filepath.Abs(filepath.Dir(*manifestPath)); err != nil {
			fail(err)
		}
	}
	// The built-in manifest is a demo: its components aren't fixed yet (the harness is still
	// changing). A real install needs a real manifest.
	if man.Demo && !*demo && !uninstall {
		fail(fmt.Errorf("the built-in manifest (%s) is a demo: run with --demo, or give a real one with --manifest", man.Release))
	}
	if *check {
		if man.Demo || uninstall {
			fail(fmt.Errorf("--check-bundle requires a production bundle"))
		}
		if err := checkBundle(man); err != nil {
			fail(err)
		}
		fmt.Println("Verified Garuda bundle", man.Release)
		return
	}
	if !*demo && !uninstall {
		if err := checkHost(man); err != nil {
			fail(err)
		}
		if os.Geteuid() != 0 {
			if err := checkBundle(man); err != nil {
				fail(err)
			}
		} else if err := checkTargetACL(); err != nil {
			fail(err)
		}
	}
	if !*demo && os.Geteuid() != 0 {
		elevate()
	}
	if !*demo {
		lock, err := acquireInstallLock()
		if err != nil {
			fail(err)
		}
		defer lock.Close()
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
	if *browser {
		if err := installBrowser(man); err != nil {
			fail(err)
		}
		fmt.Println("Garuda's headless Chromium is installed.")
		return
	}
	privacy, err := runUI(man, *demo)
	if err != nil {
		fail(err)
	}
	if privacy != "" {
		if *demo {
			agents, err := runHarnessUI()
			if err != nil {
				fail(err)
			}
			if len(agents) > 0 {
				fmt.Println("Demo: Garuda would connect the selected coding agents.")
				printAgentInstructions(os.Stdout, agents)
			}
			return
		}
		owner := or(os.Getenv("SUDO_USER"), os.Getenv("USER"))
		if err := finish(os.Stdin, os.Stdout, privacy); err != nil {
			fail(err)
		}
		if err := waitEngine(15 * time.Second); err != nil {
			fail(err)
		}
		if err := checkInstalledWallet(owner); err != nil {
			fail(err)
		}
		input := bufio.NewReader(os.Stdin)
		wallet, err := ownerWallet(owner, input, os.Stdout)
		if err != nil {
			fail(err)
		}
		// Tor started in finish and bootstraps while the wallet step runs. A network that blocks
		// Tor leaves the wallet unable to reach the chain, and zkAPI goes over Tor too: say so.
		torOK := privacy == "regular" || waitTor(torAddr, 2*time.Minute, os.Stdout)
		if !torOK {
			fail(fmt.Errorf("setup is incomplete: Tor could not connect. Your %s privacy setting is saved. Rerun Garuda to retry on a network that allows Tor or explicitly choose Regular", privacy))
		}
		if privacy == "maximum" {
			if err := zkapiSetup(owner, input, os.Stdout); err != nil {
				fail(err)
			}
			home, _, _, err := ownerHome(owner)
			if err != nil {
				fail(err)
			}
			if !exists(filepath.Join(home, ".config", "zkapi-clientd", "config.json")) {
				fail(fmt.Errorf("Maximum privacy is saved. Finish the pending Sepolia zkAPI setup and rerun Garuda"))
			}
		}
		if err := markInstallComplete(); err != nil {
			fail(err)
		}
		agents, err := runHarnessUI()
		if err != nil {
			fmt.Fprintln(os.Stderr, "Agent setup did not finish.", err)
		}
		connected, err := connectAgents(owner, wallet, agents, os.Stdout)
		if err != nil {
			fmt.Fprintln(os.Stderr, "Agent setup did not finish.", err)
		}
		if connected {
			fmt.Println("Done.")
		} else {
			fmt.Println("Done. Open a new terminal and run: wallet")
		}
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
	fmt.Print(q)
	var a string
	fmt.Scanln(&a)
	return strings.EqualFold(a, "y")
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
		InstallRoot + " (Ollama, its models, zkAPI)",
		pipelineRoot + " (the pipeline, Python, the classifiers, the browser)",
		"/usr/local/bin/policy-engine, wallet, wallet-host, wallet-mcp, cast, zkapi-clientd, zkapi-walletd",
		"the policy-engine service",
		"the extension's native-host registrations",
	} {
		b.WriteString(sMuted.Render("  − ") + sText.Render(s) + "\n")
	}
	b.WriteString("\n" + sText.Render("Keeps:") + "\n")
	for _, s := range []string{
		"/var/lib/policy-engine: your store, history and keystores",
		"the policy-engine user and pe-clients group, which own that data",
		"~/.config/wallet: model settings and API keys",
		"LibreOffice, Tesseract, Tor and the Vulkan runtime (they belong to your distribution)",
	} {
		b.WriteString(sAccent.Render("  ✓ ") + sText.Render(s) + "\n")
	}
	return b.String()
}

func fail(err error) {
	fmt.Fprintln(os.Stderr, "garuda:", err)
	os.Exit(2)
}
