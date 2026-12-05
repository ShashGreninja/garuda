package main

import (
	"bufio"
	"bytes"
	"errors"
	"fmt"
	"io"
	"os"
	"os/signal"
	"path/filepath"
	"regexp"
	"strings"
)

// zkAPI's setup (policy-engine D230): the last step of an install with enhanced privacy. Garuda
// asks whether to fund the Sepolia balance now or later; zkapi-clientd then runs on the same
// terminal and asks the rest itself, as cast does for keys: the Sepolia password, and the deposit
// (address and QR code, the wait, the approval). It reads those from /dev/tty and clears typed-
// ahead input before an approval, so nothing but the person at the terminal authorizes a deposit.

// torRelay sends zkAPI's own traffic (inference and deposits) through the Tor that Garuda
// installs: maximum privacy is zkAPI over Tor.
const torRelay = "socks5://" + torAddr

var usdAmount = regexp.MustCompile(`^[0-9]{1,6}(\.[0-9]{1,6})?$`)

// zkapiPreview is what the setup involves, shown on the privacy screen before anything is chosen.
var zkapiPreview = []string{
	"Network: Sepolia (test ETH).",
	"On Sepolia, zkAPI asks for the testnet password from the zkAPI team and checks it.",
	"zkAPI creates a private wallet in ~/.config/zkapi-clientd. Back that folder up.",
	"Fund it now or later. Now: a deposit in USD (network fees are extra).",
	"Send ETH from another wallet to the address or QR code zkAPI shows; it checks every 5 seconds.",
	"Approve the deposit and its maximum network fee.",
	"Done: remote planner and extractor calls are paid from the private balance. Funding later is in the wallet's zkAPI panel (F7).",
}

// zkapiSetup can leave the installed wallet available while zkAPI is pending.
func zkapiSetup(owner string, stdin io.Reader, out io.Writer) error {
	home, uid, gid, err := ownerHome(owner)
	if err != nil {
		return err
	}
	dir := filepath.Join(home, ".config", "zkapi-clientd") // where the wallet looks
	in := bufio.NewReader(promptInput{stdin})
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
	stopped := func() error {
		fmt.Fprintln(out, "\nzkAPI isn't set up: the input ended. Set it up later with: zkapi-clientd config --network sepolia --relay-url "+torRelay)
		return errors.New("no setup choice was entered")
	}

	const network = "sepolia"
	fmt.Fprintln(out, "\n"+sTitle.Render("zkAPI setup")+"\nMaximum privacy uses zkAPI on Sepolia (test ETH).")

	fmt.Fprint(out, "The zkAPI team supplies the shared Sepolia access password. Have it ready before continuing.\n"+
		"  1. Verify access and fund now\n"+
		"  2. Verify access and fund later in the wallet (F7)\n"+
		"  3. Configure later\n")
	f, ok := ask("Choose 1, 2 or 3 [3]: ", "3", func(a string) bool { return a == "1" || a == "2" || a == "3" })
	if !ok {
		return stopped()
	}
	if f == "3" {
		return errors.New("configuration deferred. Rerun Garuda after obtaining the zkAPI team credential")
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
	fmt.Fprintln(out, "  - It asks for the Sepolia password (from the zkAPI team) and checks it.")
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
	var transcript bytes.Buffer
	cmd := asOwner(home, uid, gid, out)(binDir+"/zkapi-clientd", args...)
	cmd.Stdout = io.MultiWriter(out, &transcript)
	err = cmd.Run()
	signal.Stop(sig)
	if err := zkapiReadiness(transcript.String(), err, f == "2"); err != nil {
		return err
	}
	fmt.Fprintln(out, "\nzkAPI access and private balance verified.")
	return nil
}

func zkapiReadiness(output string, runErr error, fundLater bool) error {
	// The pinned client prints this only after access and wallet readiness have completed.
	// A saved settings file and a successful exit after Ctrl+C are both insufficient.
	if runErr == nil && strings.Contains(output, "\nConfiguration ready.\n") {
		return nil
	}
	// In the pinned client the deposit-amount prompt follows successful Sepolia
	// authentication, companion readiness, and a check that there is no private balance.
	if runErr == nil && fundLater && strings.Contains(output, "Deposit amount in USD (network fees are extra)") {
		return errors.New("Sepolia access verified. Funding is pending in the wallet's zkAPI panel (F7)")
	}
	return errors.New("zkAPI readiness was not confirmed. Resume Sepolia setup in Garuda or open the wallet's zkAPI panel (F7)")
}
