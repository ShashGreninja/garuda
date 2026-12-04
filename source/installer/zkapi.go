package main

import (
	"bufio"
	"fmt"
	"io"
	"os"
	"os/signal"
	"path/filepath"
	"regexp"
	"strings"
)

// zkAPI's setup (policy-engine D230): the last step of an install with enhanced privacy. Garuda
// asks the network, fund now or later and the deposit; zkapi-clientd then runs on the same
// terminal and asks the rest itself, as cast does for keys: the Sepolia password, and the deposit
// (address and QR code, the wait, the approval). It reads those from /dev/tty and clears typed-
// ahead input before an approval, so nothing but the person at the terminal authorizes a deposit.

// torRelay sends zkAPI's own traffic (inference and deposits) through the Tor that Garuda
// installs: maximum privacy is zkAPI over Tor.
const torRelay = "socks5://" + torAddr

var usdAmount = regexp.MustCompile(`^[0-9]{1,6}(\.[0-9]{1,6})?$`)

// zkapiPreview is what the setup involves, shown on the privacy screen before anything is chosen.
var zkapiPreview = []string{
	"Network: Sepolia (test ETH, the default) or mainnet (real ETH).",
	"On Sepolia, zkAPI asks for the testnet password from the zkAPI team and checks it.",
	"zkAPI creates a private wallet in ~/.config/zkapi-clientd. Back that folder up.",
	"Fund it now or later. Now: a deposit in USD (network fees are extra).",
	"Send ETH from another wallet to the address or QR code zkAPI shows; it checks every 5 seconds.",
	"Approve the deposit and its maximum network fee.",
	"Done: remote planner and extractor calls are paid from the private balance. Funding later is in the wallet's zkAPI panel (F7).",
}

// zkapiSetup never fails the install: what isn't done here can be done later.
func zkapiSetup(owner string, stdin io.Reader, out io.Writer) error {
	home, uid, gid, err := ownerHome(owner)
	if err != nil {
		return err
	}
	dir := filepath.Join(home, ".config", "zkapi-clientd") // where the wallet looks
	if _, err := os.Lstat(filepath.Join(dir, "config.json")); err == nil {
		fmt.Fprintf(out, "\nzkAPI is already set up in %s. Fund it or check it in the wallet's zkAPI panel (F7).\n", dir)
		return nil
	}
	in := bufio.NewReader(stdin)
	ask := func(q, def string, ok func(string) bool) (string, bool) {
		for {
			fmt.Fprint(out, q)
			line, err := in.ReadString('\n')
			if err != nil && line == "" { // ended: never take the default for an answer
				return "", false
			}
			a := strings.TrimSpace(line)
			if a == "" {
				a = def
			}
			if ok(a) {
				return a, true
			}
		}
	}
	oneOf := func(xs ...string) func(string) bool {
		return func(a string) bool { return strings.Contains(" "+strings.Join(xs, " ")+" ", " "+a+" ") }
	}
	stopped := func() error {
		fmt.Fprintln(out, "\nzkAPI isn't set up: the input ended. Set it up later with: zkapi-clientd config --network sepolia --relay-url "+torRelay)
		return nil
	}

	fmt.Fprint(out, "\n"+sTitle.Render("zkAPI setup")+"\n"+
		"Maximum privacy pays for remote models through zkAPI. Which network?\n"+
		"  1. Sepolia: test ETH, free from a faucet\n"+
		"  2. Mainnet: real ETH\n")
	n, ok := ask("Choose 1 or 2 [1]: ", "1", oneOf("1", "2"))
	if !ok {
		return stopped()
	}
	network := map[string]string{"1": "sepolia", "2": "mainnet"}[n]

	fmt.Fprint(out, "\nFund the private balance now, or later from the wallet?\n"+
		"  1. Now\n"+
		"  2. Later, in the wallet's zkAPI panel (F7)\n")
	f, ok := ask("Choose 1 or 2 [1]: ", "1", oneOf("1", "2"))
	if !ok {
		return stopped()
	}
	args := []string{"--config-dir", dir, "config", "--network", network, "--relay-url", torRelay}
	if f == "1" {
		usd, ok := ask("Deposit in USD, network fees extra [20]: ", "20", func(a string) bool {
			return usdAmount.MatchString(a) && strings.Trim(a, "0.") != ""
		})
		if !ok {
			return stopped()
		}
		args = append(args, "--usd", usd)
	}

	fmt.Fprintln(out, "\nzkAPI takes it from here, in this terminal. Its traffic goes through Tor.")
	if network == "sepolia" {
		fmt.Fprintln(out, "  - It asks for the Sepolia password (from the zkAPI team) and checks it.")
	}
	fmt.Fprintf(out, "  - It creates your private wallet in %s. Back up that folder:\n    it holds the wallet and what's needed to recover a deposit.\n", dir)
	if f == "1" {
		fmt.Fprintln(out, "  - It shows an address and QR code: send ETH there from another wallet. It checks\n"+
			"    every 5 seconds; press Enter once the ETH has arrived, then approve the deposit.")
	} else {
		fmt.Fprintln(out, "  - When it asks for a deposit amount, press Ctrl+C: everything set up so far is kept.")
	}
	// Ctrl+C is for zkapi-clientd (it saves its progress and exits); Garuda carries on. A
	// handler, unlike ignoring the signal, isn't inherited by the child.
	sig := make(chan os.Signal, 1)
	signal.Notify(sig, os.Interrupt)
	err = asOwner(home, uid, gid, out)(binDir+"/zkapi-clientd", args...).Run()
	signal.Stop(sig)

	if _, statErr := os.Lstat(filepath.Join(dir, "config.json")); statErr != nil {
		fmt.Fprintf(out, "\nzkAPI isn't set up (%v). Set it up later with: zkapi-clientd config --network %s --relay-url %s\n", err, network, torRelay)
		return nil
	}
	// Ctrl+C during the deposit also exits 0, so success doesn't prove a deposit.
	fmt.Fprintln(out, "\nzkAPI is set up. If it isn't funded yet, fund it in the wallet's zkAPI panel (F7);\n"+
		"remote models wait until then.")
	return nil
}
