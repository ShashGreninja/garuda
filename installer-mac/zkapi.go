package main

import (
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
)

const (
	zkapiDir    = InstallRoot + "/zkapi"
	zkapiClient = zkapiDir + "/bin/zkapi-clientd"
	zkapiWallet = zkapiDir + "/bin/zkapi-walletd"
	zkapiProofs = zkapiDir + "/share/zkapi-clientd/proof-setup"
)

func checkZKAPIBundle(root string) error {
	bundle, err := os.OpenRoot(root)
	if err != nil {
		return err
	}
	defer bundle.Close()
	for _, name := range []string{
		"bin/zkapi-clientd", "bin/zkapi-walletd",
		"share/zkapi-clientd/proof-setup/manifest.json",
		"share/zkapi-clientd/proof-setup/request.pk", "share/zkapi-clientd/proof-setup/request.vk",
		"share/zkapi-clientd/proof-setup/withdrawal.pk", "share/zkapi-clientd/proof-setup/withdrawal.vk",
	} {
		info, err := bundle.Lstat(name)
		if err != nil {
			return err
		}
		if !info.Mode().IsRegular() || info.Size() == 0 ||
			strings.HasPrefix(name, "bin/") && info.Mode().Perm()&0o111 == 0 {
			return fmt.Errorf("invalid zkAPI bundle entry %s", name)
		}
	}
	return nil
}

// Match the wallet's macOS profile order so setup preserves an existing funded profile.
func zkapiProfile(home string) (string, error) {
	native := filepath.Join(home, "Library", "Application Support")
	for _, base := range []string{native, filepath.Join(home, ".config")} {
		for _, name := range []string{"zkapi-clientd", "oa-chat"} {
			dir := filepath.Join(base, name)
			if _, err := os.Lstat(dir); err == nil {
				return dir, nil
			} else if !errors.Is(err, os.ErrNotExist) {
				return "", err
			}
		}
	}
	return filepath.Join(native, "zkapi-clientd"), nil
}

func approvedZKAPIProfile(status string) bool {
	lines := strings.Split(strings.ReplaceAll(status, "\r\n", "\n"), "\n")
	var saved, sepolia, socks bool
	for _, line := range lines {
		switch strings.TrimSpace(line) {
		case "Configuration: saved.":
			saved = true
		case "zkAPI network: sepolia":
			sepolia = true
		case "Transport: SOCKS5 proxy enabled":
			socks = true
		}
	}
	return saved && sepolia && socks
}

// The pinned client saves this file after Sepolia accepts the password.
// Inspect its metadata without reading the credential.
func hasSepoliaPassword(dir string, uid int) bool {
	info, err := os.Lstat(filepath.Join(dir, "sepolia-password"))
	if err != nil || !info.Mode().IsRegular() || info.Mode().Perm()&0o077 != 0 || info.Size() == 0 {
		return false
	}
	stat, ok := info.Sys().(*syscall.Stat_t)
	return ok && stat.Uid == uint32(uid)
}

func configureZKAPI(owner string, stdin io.Reader, out io.Writer) error {
	home, uid, gid, err := ownerHome(owner)
	if err != nil {
		return err
	}
	dir, err := zkapiProfile(home)
	if err != nil {
		return err
	}
	command := func(args ...string) *exec.Cmd {
		cmd := exec.Command(zkapiClient, append([]string{"--config-dir", dir, "config"}, args...)...)
		cmd.Dir = home
		cmd.Env = []string{"HOME=" + home, "PATH=" + binDir + ":/usr/bin:/bin", "TERM=" + os.Getenv("TERM")}
		cmd.SysProcAttr = &syscall.SysProcAttr{Credential: &syscall.Credential{
			Uid: uint32(uid), Gid: uint32(gid), Groups: []uint32{},
		}}
		return cmd
	}
	status, err := command("--status").Output()
	if err != nil {
		return fmt.Errorf("checking the zkAPI profile: %w", err)
	}
	fresh := strings.TrimSpace(string(status)) == "Configuration: not configured."
	if fresh || approvedZKAPIProfile(string(status)) && !hasSepoliaPassword(dir, uid) {
		fmt.Fprintln(out, "zkAPI may ask for the Sepolia access password and guide you through funding. You can defer funding and use F7 in the wallet later.")
		cmd := command()
		if fresh {
			cmd = command("--network", network, "--relay-url", "socks5://"+torAddr,
				"--zkapi-binary", zkapiWallet, "--proof-setup-dir", zkapiProofs)
		}
		cmd.Stdin, cmd.Stdout, cmd.Stderr = stdin, out, out
		// Let the client handle Ctrl+C at its funding prompt, then check what it saved.
		interrupt := make(chan os.Signal, 1)
		signal.Notify(interrupt, os.Interrupt)
		setupErr := cmd.Run()
		signal.Stop(interrupt)
		status, err = command("--status").Output()
		if err != nil {
			return fmt.Errorf("checking the new zkAPI profile: %w", err)
		}
		if setupErr != nil {
			fmt.Fprintln(out, "The zkAPI wizard ended early. Complete any remaining setup or funding from the wallet.")
		}
	}
	if !approvedZKAPIProfile(string(status)) {
		return fmt.Errorf("Maximum requires a saved Sepolia profile using SOCKS5. The existing profile was left as-is")
	}
	if !hasSepoliaPassword(dir, uid) {
		return errors.New("Sepolia access setup is incomplete. Rerun Garuda with Maximum when you have the shared password")
	}
	return setZKAPIMode(owner, true)
}
