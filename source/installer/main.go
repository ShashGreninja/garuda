// Garuda installs the wallet: it reads the machine, proposes an installation map the user can
// change, asks for the privacy level and installs what the manifest lists for that map.
package main

import (
	"context"
	"flag"
	"fmt"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"time"

	"golang.org/x/sys/unix"
)

func main() {
	args := os.Args[1:]
	if len(args) == 1 && args[0] == "anvil" {
		if err := localAnvil(); err != nil {
			fail(err)
		}
		return
	}
	uninstall := len(args) > 0 && args[0] == "uninstall"
	if uninstall {
		args = args[1:]
	}
	fs := flag.NewFlagSet("garuda", flag.ExitOnError)
	demo := fs.Bool("demo", false, "walk through the whole install without changing anything")
	manifestPath := fs.String("manifest", "", "read the component list from this file (default: manifest.json next to garuda, else the built-in demo)")
	check := fs.Bool("check-bundle", false, "verify the release files beside Garuda and exit")
	browser := fs.Bool("add-browser", false, "install the optional browser from the release used for this wallet")
	cleanupSwap := fs.String("cleanup-swap", "", "detach and remove a Garuda-owned temporary swap file when memory allows")
	resume := fs.Bool("resume", false, "resume onboarding for this installed release")
	fs.Usage = func() {
		fmt.Fprintln(os.Stderr, "usage: garuda [--demo] [--manifest FILE]\n       garuda uninstall [--demo]\n       garuda anvil")
		fs.PrintDefaults()
	}
	_ = fs.Parse(args)
	if *cleanupSwap != "" {
		if uninstall || *demo || *check || *browser || *resume || *manifestPath != "" {
			fail(fmt.Errorf("--cleanup-swap must be used on its own"))
		}
		if os.Geteuid() != 0 {
			elevate()
		}
		if err := cleanupTemporarySwap(*cleanupSwap, "cleanup"); err != nil {
			fail(fmt.Errorf("could not clean up Garuda temporary swap: %w", err))
		}
		fmt.Println("Removed Garuda's temporary swap.")
		return
	}
	if *browser && (*demo || *check || uninstall) {
		fail(fmt.Errorf("--add-browser must be used on its own"))
	}
	if *resume && (*browser || *demo || *check || uninstall) {
		fail(fmt.Errorf("--resume must be used on its own"))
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
		if err := verifyBundle(man); err != nil {
			fail(err)
		}
		fmt.Println("Verified Garuda bundle", man.Release)
		return
	}
	if !*demo && !uninstall {
		hostManifest := man
		if *resume {
			hostManifest.Components = nil
		}
		if err := checkHost(hostManifest); err != nil {
			fail(err)
		}
		if os.Geteuid() != 0 && !*resume {
			if err := verifyBundle(man); err != nil {
				fail(err)
			}
		} else if os.Geteuid() == 0 {
			if err := checkTargetACL(); err != nil {
				fail(err)
			}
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
		tuneInstallResources()
		if err := installBrowser(man); err != nil {
			fail(err)
		}
		fmt.Println("Garuda's headless Chromium is installed.")
		return
	}
	if !*demo {
		tuneInstallResources()
		flushTerminalInput()
	}
	var privacy string
	if *resume {
		privacy, err = resumeOnboarding(man.Release)
	} else {
		privacy, err = runUI(man, *demo)
	}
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
		flushTerminalInput()
		started := time.Now()
		if err := finish(os.Stdin, os.Stdout, privacy); err != nil {
			fail(err)
		}
		if err := waitEngine(15 * time.Second); err != nil {
			fail(err)
		}
		if err := checkInstalledWallet(owner); err != nil {
			fail(err)
		}
		flushTerminalInput()
		wallet, err := ownerWallet(owner, os.Stdin, os.Stdout)
		if err != nil {
			fail(err)
		}
		// Tor started in finish and bootstraps while the wallet step runs. A network that blocks
		// Tor leaves the wallet unable to reach the chain, and zkAPI goes over Tor too: say so.
		fmt.Printf("Wallet and pipeline onboarding: %s\n", time.Since(started).Round(time.Second))
		printModelSetup(privacy)
		if privacy != "regular" {
			torStarted := time.Now()
			for !waitTor(torAddr, 2*time.Minute, os.Stdout) {
				if !confirm("Tor is still connecting. Keep waiting another two minutes? [y/N] ") {
					fmt.Printf("Wallet installed. Tor is pending and %s privacy is saved. Run garuda --resume or run this bundle again with --resume.\n", privacy)
					return
				}
			}
			fmt.Printf("Tor readiness check: %s\n", time.Since(torStarted).Round(time.Second))
		}
		if privacy == "maximum" {
			zkapiStarted := time.Now()
			if err := zkapiSetup(owner, os.Stdin, os.Stdout); err != nil {
				fmt.Printf("zkAPI onboarding: %s\n", time.Since(zkapiStarted).Round(time.Second))
				fmt.Printf("Wallet installed. Maximum privacy is saved. zkAPI setup is pending: %v\nRun garuda --resume or run this bundle again with --resume.\n", err)
				return
			}
			fmt.Printf("zkAPI onboarding: %s\n", time.Since(zkapiStarted).Round(time.Second))
		}
		if err := markInstallComplete(); err != nil {
			fail(err)
		}
		if exists(castDir + "/anvil") {
			fmt.Println("Local test chain: run `garuda anvil` in another terminal, then choose /network anvil in the wallet.")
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
			fmt.Println("Done. Open a new terminal and run: garuda")
		}
	}
}

func verifyBundle(man Manifest) error {
	started := time.Now()
	defer func() { fmt.Printf("Bundle verification: %s\n", time.Since(started).Round(time.Millisecond)) }()
	return checkBundle(man)
}

func printModelSetup(privacy string) {
	r, err := loadRecord()
	if err != nil {
		return
	}
	if r.Facts["ollama"] == "yes" {
		fmt.Printf("Local models selected. Bundled Ollama runs on demand from %s.\n", ollamaBin)
	}
	if r.Facts["qllm"] != "remote" && r.Facts["pllm"] != "remote" {
		return
	}
	if privacy == "maximum" {
		fmt.Println("Remote models need verified zkAPI access and a private balance. Local wallet commands are available now.")
	} else {
		fmt.Println("Remote models need provider credentials in the wallet. Local wallet commands are available now.")
	}
}

func resumeOnboarding(release string) (string, error) {
	r, err := loadRecord()
	if err != nil || r.Release != release || r.Owner != or(os.Getenv("SUDO_USER"), os.Getenv("USER")) || r.State != "onboarding" {
		return "", fmt.Errorf("no pending onboarding for this release and Linux account; run the installer normally")
	}
	for _, file := range []string{binDir + "/wallet", binDir + "/policy-engine", binDir + "/cast", unitPath, pipelineRoot + "/venv/bin/python"} {
		info, err := os.Stat(file)
		if err != nil || !info.Mode().IsRegular() || info.Mode().Perm()&0o022 != 0 || info.Sys().(*syscall.Stat_t).Uid != 0 {
			return "", fmt.Errorf("%s is missing or has unexpected permissions; run the installer normally to repair it", file)
		}
	}
	return r.Privacy, nil
}

func localAnvil() error {
	if os.Geteuid() == 0 {
		return fmt.Errorf("run garuda anvil from your regular Linux account")
	}
	const endpoint = "127.0.0.1:8545"
	if !exists(castDir + "/anvil") {
		return fmt.Errorf("install a Garuda bundle that includes Anvil first")
	}
	if conn, err := net.DialTimeout("tcp", endpoint, time.Second); err == nil {
		conn.Close()
		ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
		defer cancel()
		out, err := exec.CommandContext(ctx, castDir+"/cast", "chain-id", "--rpc-url", "http://"+endpoint).Output()
		if err != nil || strings.TrimSpace(string(out)) != "31337" {
			return fmt.Errorf("port %s is in use by a listener that did not return Anvil chain ID 31337", endpoint)
		}
		fmt.Println("Local chain 31337 is already running. Select /network anvil in the wallet.")
		return nil
	}
	fmt.Println("Starting local chain 31337. Open the wallet in another terminal and select /network anvil.")
	return syscall.Exec(castDir+"/anvil", []string{"anvil", "--host", "127.0.0.1", "--port", "8545", "--chain-id", "31337", "--accounts", "0", "--silent"}, os.Environ())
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
	fmt.Fprintln(os.Stderr, "Garuda needs administrator access. Enter your Linux password only if sudo prompts for it.")
	fail(syscall.Exec(sudo, append([]string{"sudo", "-p", "Linux sudo password for %p: ", "--", self}, os.Args[1:]...), os.Environ()))
}

// Discard terminal typeahead when handing off between unrelated interactive programs.
// A cached sudo authorization can start Garuda without ever reading a password.
func flushTerminalInput() {
	_ = discardInput(os.Stdin)
}

func discardInput(terminal *os.File) error {
	return unix.IoctlSetInt(int(terminal.Fd()), unix.TCFLSH, unix.TCIFLUSH)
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
		"/usr/local/bin/garuda, policy-engine, wallet, wallet-host, wallet-mcp, cast, zkapi-clientd, zkapi-walletd",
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
		"Tesseract, Tor and the Vulkan runtime (they belong to your distribution)",
	} {
		b.WriteString(sAccent.Render("  ✓ ") + sText.Render(s) + "\n")
	}
	return b.String()
}

func fail(err error) {
	fmt.Fprintln(os.Stderr, "garuda:", err)
	os.Exit(2)
}
