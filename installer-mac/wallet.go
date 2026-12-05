package main

import (
	"bufio"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"syscall"
	"time"
)

// The owner's cast wallet (policy-engine D229): at the end of the install Garuda makes sure the
// owner has a Foundry keystore and registers it with the engine. Garuda never sees a key or a
// password: cast asks for them itself (`cast wallet new -p`, `cast wallet import -i`, both hidden),
// and so does `wallet add-wallet`. A seed phrase is never asked for: cast takes one only on its
// command line or from a file, so the owner exports the account's private key instead.

// The engine's wallet name and account rules both apply to the registration name.
var walletName = regexp.MustCompile(`^[A-Za-z0-9_-]{1,32}$`)

const engineSocket = sockDir + "/engine.sock"

// keystores lists the keystore files in dir, by name.
func keystores(dir string) []string {
	entries, _ := os.ReadDir(dir)
	var names []string
	for _, e := range entries {
		if e.Type().IsRegular() {
			names = append(names, e.Name())
		}
	}
	return names
}

// ownerWallet registers the wallet after the engine starts.
func ownerWallet(owner string, in *bufio.Reader, out io.Writer) (string, error) {
	home, uid, gid, err := ownerHome(owner)
	if err != nil {
		return "", err
	}
	if uid == 0 {
		return "", errors.New("run Garuda with sudo from the account that will use the wallet")
	}
	as := asOwner(home, uid, gid, out)
	dir := filepath.Join(home, ".foundry", "keystores")
	if err := as("/bin/sh", "-c", `umask 077 && mkdir -p "$0"`, dir).Run(); err != nil {
		return "", fmt.Errorf("creating %s: %w", dir, err)
	}
	name, path, err := chooseWalletKeystore(dir, home, in, out, as)
	if err != nil {
		return "", err
	}
	if err := restrictKeystore(as, path); err != nil {
		return "", fmt.Errorf("setting permissions on %s: %w", path, err)
	}
	return name, register(as, name, path, out)
}

func chooseWalletKeystore(dir, home string, in *bufio.Reader, out io.Writer,
	as func(string, ...string) *exec.Cmd,
) (string, string, error) {
	closed := false // the input ended: stop instead of asking forever
	ask := func(q string) string {
		fmt.Fprint(out, q)
		line, err := in.ReadString('\n')
		closed = err != nil && line == ""
		return strings.TrimSpace(line)
	}
	stopped := errors.New("no wallet chosen: the input ended. Add one later in the wallet: add wallet <name> <keystore file>")
	if have := keystores(dir); len(have) > 0 {
		fmt.Fprintf(out, "\nYour cast wallets: %s\n", strings.Join(have, ", "))
		for {
			file := ask("Type the one the wallet should use, or press Enter to make or import another: ")
			if closed {
				return "", "", stopped
			}
			if file == "" {
				break
			}
			if !slices.Contains(have, file) {
				fmt.Fprintf(out, "There's no cast wallet called %q.\n", file)
				continue
			}
			name := file
			if !walletName.MatchString(name) {
				fmt.Fprintf(out, "The engine needs a separate wallet name for %q. The keystore filename stays the same.\n", file)
				for {
					name = ask("Wallet name (1–32 letters, digits, - or _), or Enter to go back: ")
					if closed {
						return "", "", stopped
					}
					if name == "" {
						break
					}
					if walletName.MatchString(name) {
						return name, filepath.Join(dir, file), nil
					}
					fmt.Fprintln(out, "Use 1–32 letters, digits, '-' or '_'.")
				}
				continue
			}
			return name, filepath.Join(dir, file), nil
		}
	}
	for {
		fmt.Fprint(out, "\nThe wallet pays from a cast (Foundry) wallet. Which do you want?\n"+
			"  1. Make a new wallet\n"+
			"  2. Import a wallet from its private key (MetaMask and others)\n"+
			"  3. Import a keystore file (geth, MyEtherWallet, another machine)\n")
		choice := ask("Choose 1, 2 or 3: ")
		if closed {
			return "", "", stopped
		}
		if choice != "1" && choice != "2" && choice != "3" {
			continue
		}
		n := ask("A name for it (1–32 letters, digits, - or _), e.g. savings: ")
		if closed {
			return "", "", stopped
		}
		if !walletName.MatchString(n) || slices.Contains(keystores(dir), n) {
			fmt.Fprintln(out, "Use an unused name with 1–32 letters, digits, '-' or '_'.")
			continue
		}
		var err error
		switch choice {
		case "1":
			file := filepath.Join(dir, n)
			fmt.Fprintln(out, "cast makes the key and asks for a password to lock it (it says \"Enter secret\").")
			if err = as(binDir+"/cast", "wallet", "new", dir, n, "-p").Run(); err != nil {
				break
			}
			// cast asks only once: one typo would lock the owner out of a wallet they can't
			// recover. The new keystore is empty, so on a mismatch it goes and we start over.
			fmt.Fprintln(out, "Type the same password again, to check it.")
			if as(binDir+"/cast", "wallet", "address", "--keystore", file).Run() != nil {
				_ = as("/bin/rm", "-f", "--", file).Run()
				err = errors.New("the two passwords didn't match; the new wallet was deleted")
				break
			}
			fmt.Fprintf(out, "Back up %s and its password: there is no seed phrase, and without both the wallet can't be recovered.\n", file)
		case "2":
			fmt.Fprintln(out, "If you only have a seed phrase, export this account's private key from your wallet app\n"+
				"(MetaMask: Account details > Show private key). cast asks for the key and a password itself;\n"+
				"neither is shown or kept anywhere but the encrypted keystore.")
			err = as(binDir+"/cast", "wallet", "import", n, "-i", "-k", dir).Run()
		case "3":
			src := ask("Path to the keystore file: ")
			if closed {
				return "", "", stopped
			}
			err = importKeystore(as, src, filepath.Join(dir, n), home)
		}
		if err != nil {
			fmt.Fprintf(out, "That didn't work (%v). Try again.\n", err)
			continue
		}
		return n, filepath.Join(dir, n), nil
	}
}

func restrictKeystore(as func(string, ...string) *exec.Cmd, path string) error {
	return as("/bin/chmod", "600", path).Run()
}

// asOwner makes commands that run as the owner, in their home, on the terminal (cast and
// zkapi-clientd read passwords from it themselves).
func asOwner(home string, uid, gid int, out io.Writer) func(string, ...string) *exec.Cmd {
	return func(name string, args ...string) *exec.Cmd {
		cmd := exec.Command(name, args...)
		cmd.SysProcAttr = &syscall.SysProcAttr{Credential: &syscall.Credential{Uid: uint32(uid), Gid: uint32(gid), Groups: []uint32{}}}
		cmd.Env = []string{"HOME=" + home, "PATH=/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin", "TERM=" + os.Getenv("TERM")}
		cmd.Dir = home
		cmd.Stdin, cmd.Stdout, cmd.Stderr = os.Stdin, out, out
		return cmd
	}
}

// importKeystore copies a keystore file in, as the owner (so only a file the owner can read).
// It stays encrypted; the engine checks its password when it is registered.
func importKeystore(as func(string, ...string) *exec.Cmd, src, dst, home string) error {
	if strings.HasPrefix(src, "~/") {
		src = filepath.Join(home, src[2:])
	}
	cmd := as("/bin/cat", "--", src)
	cmd.Stdout = nil
	b, err := cmd.Output()
	if err != nil {
		return fmt.Errorf("reading %s", src)
	}
	var ks struct {
		Crypto json.RawMessage `json:"crypto"`
		Old    json.RawMessage `json:"Crypto"`
	}
	if len(b) > 8192 || json.Unmarshal(b, &ks) != nil || (ks.Crypto == nil && ks.Old == nil) {
		return fmt.Errorf("%s is not a keystore file", src)
	}
	return as("/usr/bin/install", "-m", "600", "--", src, dst).Run()
}

// register adds the keystore as a wallet in the engine, through `wallet add-wallet` as the
// owner, through the same prompts as `add wallet` in the wallet.
func register(as func(string, ...string) *exec.Cmd, name, path string, out io.Writer) error {
	for i := 0; i < 50; i++ { // the service may still be starting
		if _, err := os.Stat(engineSocket); err == nil {
			break
		}
		time.Sleep(200 * time.Millisecond)
	}
	later := "Add it later in the wallet: add wallet " + name + " " + path
	if _, err := os.Stat(engineSocket); err != nil {
		return errors.New("the policy engine isn't running yet. " + later)
	}
	fmt.Fprintf(out, "\nChecking %s in the policy engine. A new registration asks for your policy and keystore passwords.\n", name)
	if err := as(binDir+"/wallet", "add-wallet", name, path, "--reuse-existing").Run(); err != nil {
		return fmt.Errorf("the engine didn't add it: %w. %s", err, later)
	}
	return nil
}
