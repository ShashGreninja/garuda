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
	"strings"
	"syscall"
)

// The owner's cast wallet (policy-engine D229): at the end of the install Garuda makes sure the
// owner has a Foundry keystore and registers it with the engine. Garuda never sees a key or a
// password: cast asks for them itself (`cast wallet new -p`, `cast wallet import -i`, both hidden),
// and so does `wallet add-wallet`. A seed phrase is never asked for: cast takes one only on its
// command line or from a file, so the owner exports the account's private key instead.

var walletName = regexp.MustCompile(`^[A-Za-z0-9_-]{1,32}$`)
var errWalletConflict = errors.New("the engine already has this name for a different address")

const engineSocket = "/run/policy-engine/engine.sock"

// Match the displayed filename first. Two files that differ only by case require an exact choice.
func matchKeystore(names []string, answer string) (string, bool) {
	for _, name := range names {
		if name == answer {
			return name, false
		}
	}
	match := ""
	for _, name := range names {
		if strings.EqualFold(name, answer) {
			if match != "" {
				return "", true
			}
			match = name
		}
	}
	return match, false
}

// A prompt and its child share the terminal. Avoid buffering lines meant for the child.
type promptInput struct{ io.Reader }

func (in promptInput) Read(p []byte) (int, error) {
	return in.Reader.Read(p[:min(len(p), 1)])
}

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
func ownerWallet(owner string, stdin io.Reader, out io.Writer) (string, error) {
	for {
		name, err := chooseOwnerWallet(owner, stdin, out)
		if !errors.Is(err, errWalletConflict) {
			return name, err
		}
		fmt.Fprintln(out, "That wallet name belongs to a different address. Choose the registered keystore or use a different name.")
	}
}

func chooseOwnerWallet(owner string, stdin io.Reader, out io.Writer) (string, error) {
	home, uid, gid, err := ownerHome(owner)
	if err != nil {
		return "", err
	}
	as := asOwner(home, uid, gid, out)
	dir := filepath.Join(home, ".foundry", "keystores")
	if err := as("/bin/sh", "-c", `umask 077 && mkdir -p "$0"`, dir).Run(); err != nil {
		return "", fmt.Errorf("creating %s: %w", dir, err)
	}
	in := bufio.NewReader(promptInput{stdin})
	closed := false // the input ended: stop instead of asking forever
	ask := func(q string) string {
		fmt.Fprint(out, q)
		line, err := in.ReadString('\n')
		closed = err != nil && line == ""
		return strings.TrimSpace(line)
	}
	stopped := errors.New("no wallet chosen: the input ended. Add one later in the wallet: add wallet <name> <keystore file>")
	name := ""
	if have := keystores(dir); len(have) > 0 {
		fmt.Fprintf(out, "\nYour cast wallets: %s\n", strings.Join(have, ", "))
		for {
			answer := ask("Wallet name, or Enter to make or import one: ")
			if closed {
				return "", stopped
			}
			if answer == "" {
				break
			}
			var ambiguous bool
			name, ambiguous = matchKeystore(have, answer)
			if name != "" {
				break
			}
			if ambiguous {
				fmt.Fprintln(out, "More than one keystore matches. Type the exact spelling shown.")
			} else {
				fmt.Fprintln(out, "No matching keystore. Choose one of the wallet names listed above.")
			}
		}
	}
	for name == "" {
		fmt.Fprint(out, "\nThe wallet pays from a cast (Foundry) wallet. Which do you want?\n"+
			"  1. Make a new wallet\n"+
			"  2. Import a wallet from its private key (MetaMask and others)\n"+
			"  3. Import a keystore file (geth, MyEtherWallet, another machine)\n")
		choice := ask("Choose 1, 2 or 3: ")
		if closed {
			return "", stopped
		}
		if choice != "1" && choice != "2" && choice != "3" {
			continue
		}
		n := ask("A name for it (letters, digits, - or _), e.g. savings: ")
		match, ambiguous := matchKeystore(keystores(dir), n)
		if !walletName.MatchString(n) || match != "" || ambiguous {
			fmt.Fprintln(out, "Use a new name of letters, digits, '-' or '_'.")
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
			err = importKeystore(as, ask("Path to the keystore file: "), filepath.Join(dir, n), home)
		}
		if err == nil { // cast leaves 644 under the usual umask; the folder is 700, the file 600 too
			err = as("/bin/chmod", "600", "--", filepath.Join(dir, n)).Run()
		}
		if err != nil {
			fmt.Fprintf(out, "That didn't work (%v). Try again.\n", err)
			continue
		}
		name = n
	}
	return register(as, name, filepath.Join(dir, name), out)
}

// asOwner makes commands that run as the owner, in their home, on the terminal (cast and
// zkapi-clientd read passwords from it themselves).
func asOwner(home string, uid, gid int, out io.Writer) func(string, ...string) *exec.Cmd {
	return func(name string, args ...string) *exec.Cmd {
		cmd := exec.Command(name, args...)
		cmd.SysProcAttr = &syscall.SysProcAttr{Credential: &syscall.Credential{Uid: uint32(uid), Gid: uint32(gid), Groups: []uint32{}}}
		cmd.Env = []string{"HOME=" + home, "PATH=/usr/local/bin:/usr/bin:/bin", "TERM=" + os.Getenv("TERM")}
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

func register(as func(string, ...string) *exec.Cmd, name, path string, out io.Writer) (string, error) {
	flushTerminalInput()
	name = strings.ToLower(name)
	fmt.Fprintf(out, "\nSetting up wallet %s. The policy password authorizes registration. The Foundry keystore password unlocks the selected wallet file.\n", name)
	cmd := as(binDir+"/wallet", "ensure-wallet", name, path)
	cmd.Stdout = nil
	output, err := cmd.Output()
	if err != nil {
		return "", fmt.Errorf("wallet registration is pending; rerun Garuda to select a matching keystore: %w", err)
	}
	confirmed := strings.TrimSpace(string(output))
	if confirmed == "conflict:"+name {
		return "", errWalletConflict
	}
	if confirmed != name {
		return "", fmt.Errorf("the installed wallet did not confirm registration for %s", name)
	}
	return name, nil
}
