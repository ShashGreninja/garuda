package main

import (
	"context"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"net"
	"os"
	"os/exec"
	"os/user"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"syscall"
	"time"
)

// The system setup, ported from policy-engine/scripts/setup-engine-user.sh in setgid mode
// (policy-engine D72, D93). The core component unpacks policy-engine, wallet, wallet-host and
// policy-engine.service into coreDir; the cast component unpacks cast into castDir.
const (
	engineUser   = "policy-engine"
	clientsGroup = "pe-clients"
	engineHome   = "/var/lib/policy-engine"
	pipelineRoot = "/opt/ef-pipeline"
	binDir       = "/usr/local/bin"
	unitPath     = "/etc/systemd/system/policy-engine.service"
	envPath      = "/etc/policy-engine/env"
	coreDir      = InstallRoot + "/core"
	castDir      = InstallRoot + "/foundry"
	zkapiDir     = InstallRoot + "/zkapi" // bin/ and share/zkapi-clientd/proof-setup/
	hostName     = "com.ef.wallet"
)

var extensionID = regexp.MustCompile(`^[a-p]{32}$`)

// Chromium-family browsers whose native-host folder Garuda knows, under ~/.config.
var browsers = []string{"google-chrome", "chromium", "BraveSoftware/Brave-Browser"}

type setupStep struct {
	label string
	run   func(*Installer) error
}

// setupSteps run after the components, in this order. The policy password and starting the
// service come after the UI, in finish, because the password is typed in the terminal.
var setupSteps = []setupStep{
	{"Create the policy-engine user and the pe-clients group", (*Installer).users},
	{"Install the policy engine, cast and the service", (*Installer).engine},
	{"Install wallet and wallet-host setgid pe-clients", (*Installer).wallet},
	{"Put zkAPI on the path", (*Installer).zkapi},
	{"Make the pipeline and the models root-owned", (*Installer).rootOwned},
	{"Check headless Chromium when selected", (*Installer).checkBrowser},
	{"Register the extension's native host", (*Installer).nativeHost},
	{"Save the privacy level", (*Installer).privacy},
	{"Save the model settings", (*Installer).models},
}

func (in *Installer) users() error {
	if _, err := user.LookupGroup(clientsGroup); err != nil {
		if err := run("groupadd", "--system", clientsGroup); err != nil {
			return err
		}
	}
	if _, err := user.Lookup(engineUser); err != nil {
		shell := "/usr/sbin/nologin"
		if p, err := exec.LookPath("nologin"); err == nil {
			shell = p
		}
		if err := run("useradd", "--system", "--user-group", "--home-dir", engineHome, "--no-create-home",
			"--shell", shell, engineUser); err != nil {
			return err
		}
	}
	uid, gid, err := userIDs(engineUser)
	if err != nil {
		return err
	}
	// The engine's home: store, history and keystores, readable by nobody else.
	for _, d := range []string{"", "/.config", "/.config/policy-engine", "/.foundry", "/.foundry/keystores"} {
		if err := os.MkdirAll(engineHome+d, 0o700); err != nil {
			return err
		}
		if err := os.Chown(engineHome+d, uid, gid); err != nil {
			return err
		}
		if err := os.Chmod(engineHome+d, 0o700); err != nil {
			return err
		}
	}
	return nil
}

func (in *Installer) engine() error {
	for _, c := range [][3]string{
		{castDir + "/cast", binDir + "/cast", "755"},
		{coreDir + "/policy-engine", binDir + "/policy-engine", "755"},
		{coreDir + "/wallet-mcp", binDir + "/wallet-mcp", "755"},
		{coreDir + "/policy-engine.service", unitPath, "644"},
	} {
		mode, _ := strconv.ParseUint(c[2], 8, 32)
		if err := copyFile(c[0], c[1], fs.FileMode(mode), 0, 0); err != nil {
			return err
		}
	}
	if in.installLauncher {
		self, err := os.Executable()
		if err != nil {
			return err
		}
		if err := copyFile(self, binDir+"/garuda", 0o755, 0, 0); err != nil {
			return err
		}
	}
	if err := os.MkdirAll(filepath.Dir(envPath), 0o755); err != nil {
		return err
	}
	if _, err := os.Stat(envPath); os.IsNotExist(err) {
		if err := os.WriteFile(envPath, nil, 0o600); err != nil {
			return err
		}
	}
	// What the sudo-and-spool setup (D59, D69) left behind.
	os.Remove("/etc/sudoers.d/policy-engine")
	os.Remove(binDir + "/pe")
	return nil
}

// wallet installs wallet and wallet-host setgid pe-clients, runnable only by the owner (an ACL).
// The owner leaves pe-clients first, so only these two binaries reach the socket.
func (in *Installer) wallet() error {
	u, err := user.Lookup(in.Owner)
	if err != nil {
		return fmt.Errorf("owner %q: %w", in.Owner, err)
	}
	g, err := user.LookupGroup(clientsGroup)
	if err != nil {
		return err
	}
	if gids, err := u.GroupIds(); err == nil && slices.Contains(gids, g.Gid) {
		if err := run("gpasswd", "-d", in.Owner, clientsGroup); err != nil {
			return err
		}
	}
	// The daemon holds the store lock while it is running.
	if exists("/run/systemd/system") && probeOutput("systemctl", "is-active", "policy-engine.service") == "active" {
		if err := run("systemctl", "stop", "policy-engine.service"); err != nil {
			return err
		}
	}
	uid, _ := strconv.Atoi(u.Uid)
	gid, _ := strconv.Atoi(g.Gid)
	for _, b := range []string{"wallet", "wallet-host"} {
		dst := binDir + "/" + b
		if err := copyFile(coreDir+"/"+b, dst, 0o750|fs.ModeSetgid, 0, gid); err != nil {
			return err
		}
		if err := syscall.Setxattr(dst, "system.posix_acl_access", accessACL(0o7, uint32(uid), 0o5, 0o5, 0), 0); err != nil {
			return fmt.Errorf("ACL on %s: %w", dst, err)
		}
	}
	if err := engineCmd("access-mode", "setgid"); err != nil {
		return err
	}
	return installLauncher(binDir + "/garuda")
}

// zkapiLinks are the zkAPI programs Garuda links into binDir.
var zkapiLinks = []string{"zkapi-clientd", "zkapi-walletd"}

// zkapi links zkapi-clientd and zkapi-walletd into binDir: the wallet finds zkapi-clientd on
// PATH, which finds zkapi-walletd on PATH and, through the link, its proof files at
// ../share/zkapi-clientd/proof-setup beside the real binary.
func (in *Installer) zkapi() error {
	for _, b := range zkapiLinks {
		target := zkapiDir + "/bin/" + b
		if _, err := os.Stat(target); err != nil {
			return fmt.Errorf("zkAPI: %w", err)
		}
		os.Remove(binDir + "/" + b)
		if err := os.Symlink(target, binDir+"/"+b); err != nil {
			return err
		}
	}
	return nil
}

// accessACL encodes a POSIX access ACL as the kernel's system.posix_acl_access xattr: the owner,
// one named user, the group, the mask and others (version 2, then tag, perm, id per entry).
func accessACL(owner uint16, uid uint32, named, group, other uint16) []byte {
	const undefined = 0xffffffff
	entries := []struct {
		tag, perm uint16
		id        uint32
	}{{0x01, owner, undefined}, {0x02, named, uid}, {0x04, group, undefined}, {0x10, named | group, undefined}, {0x20, other, undefined}}
	b := binary.LittleEndian.AppendUint32(nil, 2)
	for _, e := range entries {
		b = binary.LittleEndian.AppendUint16(b, e.tag)
		b = binary.LittleEndian.AppendUint16(b, e.perm)
		b = binary.LittleEndian.AppendUint32(b, e.id)
	}
	return b
}

// rootOwned: the wallet starts the pipeline only if every path up to / is root-owned and not
// group- or other-writable (pipeline I41). Root owning every file is what stops anything the
// owner runs, the pipeline included, from rewriting it.
func (in *Installer) rootOwned() error {
	for _, top := range []string{pipelineRoot, InstallRoot} {
		err := filepath.WalkDir(top, func(p string, d fs.DirEntry, err error) error {
			if err != nil {
				return err
			}
			if p == downloads {
				return filepath.SkipDir
			}
			if err := os.Lchown(p, 0, 0); err != nil {
				return err
			}
			if d.Type()&fs.ModeSymlink != 0 {
				return nil
			}
			info, err := d.Info()
			if err != nil {
				return err
			}
			m := info.Mode().Perm()&^0o022 | 0o444
			if d.IsDir() || m&0o100 != 0 {
				m |= 0o111
			}
			return os.Chmod(p, m)
		})
		if err != nil && !os.IsNotExist(err) {
			return err
		}
	}
	return nil
}

// nativeHost registers com.ef.wallet for every Chromium-family browser the owner has used, or
// for Chrome if none, allowing only the Web Store's ID for the extension.
func (in *Installer) nativeHost() error {
	home, uid, gid, err := ownerHome(in.Owner)
	if err != nil {
		return err
	}
	if !extensionID.MatchString(in.Manifest.ExtensionID) {
		return fmt.Errorf("the manifest's extension_id %q is not a Chrome extension ID", in.Manifest.ExtensionID)
	}
	b, _ := json.MarshalIndent(map[string]any{
		"name": hostName, "description": "AI Wallet native host", "path": binDir + "/wallet-host",
		"type": "stdio", "allowed_origins": []string{"chrome-extension://" + in.Manifest.ExtensionID + "/"},
	}, "", "  ")
	var dirs []string
	for _, br := range browsers {
		if _, err := os.Stat(filepath.Join(home, ".config", br)); err == nil {
			dirs = append(dirs, filepath.Join(home, ".config", br, "NativeMessagingHosts"))
		}
	}
	if len(dirs) == 0 {
		dirs = []string{filepath.Join(home, ".config", browsers[0], "NativeMessagingHosts")}
	}
	in.hosts = nil
	for _, d := range dirs {
		f := filepath.Join(d, hostName+".json")
		if err := ownerWrite(home, f, append(b, '\n'), 0o644, uid, gid); err != nil {
			return err
		}
		in.hosts = append(in.hosts, f)
	}
	return nil
}

// privacy saves whether zkAPI is on (maximum privacy) where the wallet reads it:
// ~/.config/wallet/zkapi-mode.json. Chain Tor is the engine's setting, saved by finish;
// model Tor is in models.json (D232).
func (in *Installer) privacy() error {
	home, uid, gid, err := ownerHome(in.Owner)
	if err != nil {
		return err
	}
	b, _ := json.Marshal(map[string]bool{"enabled": in.Plan.Privacy == "maximum"})
	return ownerWrite(home, filepath.Join(home, ".config", "wallet", "zkapi-mode.json"), b, 0o600, uid, gid)
}

// The remote provider and model: the wallet's own defaults (wallet/src/models.rs, PROVIDERS and
// Models::default), written out so the settings file is complete.
const remoteProvider, remoteModel = "openrouter", "meta-llama/llama-3.3-70b-instruct"

// models writes the model settings the wallet and the extension read (models.json in
// ~/.config/wallet and ~/.config/wallet-extension), unless the owner already has them. A local
// role runs on Garuda's Ollama with the model Garuda pulled; a remote extractor is the planner
// (null: "the same as the planner"), so one API key covers both. The key itself is asked on the
// wallet's first run.
func (in *Installer) models() error {
	home, uid, gid, err := ownerHome(in.Owner)
	if err != nil {
		return err
	}
	b := modelSettings(in.Plan)
	for _, d := range []string{"wallet", "wallet-extension"} {
		f := filepath.Join(home, ".config", d, "models.json")
		if _, err := os.Lstat(f); err == nil {
			continue // the owner's own settings win
		}
		if err := ownerWrite(home, f, b, 0o600, uid, gid); err != nil {
			return err
		}
	}
	return nil
}

// modelSettings is models.json for a plan, in the wallet's format (wallet/src/models.rs).
// `tor` is the level's model Tor: the wallet and the native host read it for remote model
// calls, and the engine's own `torOff` covers chain traffic (policy-engine D232).
func modelSettings(p Plan) []byte {
	role := func(local bool, model string) map[string]string {
		if local {
			return map[string]string{"provider": "ollama", "model": model, "url": ""}
		}
		return map[string]string{"provider": remoteProvider, "model": remoteModel, "url": ""}
	}
	var extractor any // null: the planner's
	if p.QLLM == "local" {
		extractor = role(true, p.QModel)
	} else if p.PLLM == "local" {
		extractor = role(false, "") // a remote extractor beside a local planner
	}
	b, _ := json.MarshalIndent(map[string]any{
		"planner":   role(p.PLLM == "local", plannerLocal),
		"extractor": extractor,
	}, "", "  ")
	return b
}

// finish runs after the UI, in the terminal: the policy password (only the engine sets it, never
// over its socket: BUG-12), the level's Tor setting, then Tor and the service. Without systemd (a
// container) it says so.
func finish(stdin io.Reader, stdout io.Writer, privacy string) error {
	_, err := os.Stat("/run/systemd/system")
	systemd := err == nil
	// Let Tor bootstrap while the user sets the policy password and opens a wallet.
	if systemd && privacy != "regular" {
		if err := startTor(); err != nil {
			return err
		}
	}
	store, _ := os.ReadFile(engineHome + "/.config/policy-engine/store.json")
	if !strings.Contains(string(store), `"passwordHash"`) {
		fmt.Fprintln(stdout, "Choose the policy password. It guards your caps and settings; at least 4 characters.")
		cmd := asEngine("password", "set")
		cmd.Stdin, cmd.Stdout, cmd.Stderr = stdin, stdout, stdout
		if err := cmd.Run(); err != nil {
			return fmt.Errorf("setting the policy password: %w", err)
		}
	}
	if systemd { // a running engine holds the store's lock (and its Tor setting): run garuda again
		_ = run("systemctl", "stop", "policy-engine.service")
	}
	if err := setTor(privacy != "regular"); err != nil {
		return err
	}
	if !systemd {
		fmt.Fprintln(stdout, "No systemd here: start the engine yourself with "+binDir+"/policy-engine daemon.")
		return nil
	}
	if err := run("systemctl", "daemon-reload"); err != nil {
		return err
	}
	return run("systemctl", "enable", "--now", "policy-engine.service")
}

func startTor() error {
	for _, unit := range []string{"tor@default.service", "tor.service"} {
		if probeOutput("systemctl", "show", "--property=LoadState", "--value", unit) == "loaded" {
			return run("systemctl", "enable", "--now", unit)
		}
	}
	return fmt.Errorf("Tor is installed but systemd could not find tor@default.service or tor.service")
}

func waitEngine(timeout time.Duration) error {
	deadline := time.Now().Add(timeout)
	for {
		conn, err := net.DialTimeout("unix", engineSocket, time.Second)
		if err == nil {
			return conn.Close()
		}
		if time.Now().After(deadline) {
			return fmt.Errorf("the policy engine socket %s is not ready: %w; inspect systemctl status policy-engine", engineSocket, err)
		}
		time.Sleep(200 * time.Millisecond)
	}
}

func checkInstalledWallet(owner string) error {
	return checkOwnerCommand(owner, "checking installed wallet", nil, binDir+"/wallet", "--check-install")
}

func (in *Installer) checkBrowser() error {
	if in.Plan.Browser != "install" && in.Plan.Browser != "present" {
		return nil
	}
	const smoke = `from playwright.sync_api import sync_playwright, Error
from pipeline.readers.web.browser import launch
with sync_playwright() as playwright:
    browser = launch(playwright.chromium, Error)
    browser.new_page().goto("about:blank")
    browser.close()`
	return checkOwnerCommand(in.Owner, "starting headless Chromium", []string{"PLAYWRIGHT_BROWSERS_PATH=" + pipelineRoot + "/browsers"},
		pipelineRoot+"/venv/bin/python", "-I", "-c", smoke)
}

func checkOwnerCommand(owner, label string, env []string, name string, args ...string) error {
	home, uid, gid, err := ownerHome(owner)
	if err != nil {
		return err
	}
	ownerCommand := asOwner(home, uid, gid, io.Discard)(name, args...)
	ctx, cancel := context.WithTimeout(context.Background(), 25*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, ownerCommand.Path, ownerCommand.Args[1:]...)
	cmd.Env, cmd.Dir, cmd.SysProcAttr = append(ownerCommand.Env, env...), ownerCommand.Dir, ownerCommand.SysProcAttr
	cmd.SysProcAttr.Setpgid = true
	cmd.Cancel = func() error { return syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL) }
	if out, err := cmd.CombinedOutput(); err != nil {
		if ctx.Err() != nil {
			return fmt.Errorf("%s: %w", label, ctx.Err())
		}
		return fmt.Errorf("%s: %w: %s", label, err, tail(out))
	}
	return nil
}

// installBrowser adds the optional component without rerunning wallet registration or
// changing the selected privacy level. Use the same release as the installed pipeline.
func installBrowser(man Manifest) error {
	r, err := loadRecord()
	if err != nil {
		return fmt.Errorf("load the Garuda install record: %w", err)
	}
	owner := or(os.Getenv("SUDO_USER"), os.Getenv("USER"))
	if r.Release != man.Release || r.Owner != owner || (r.State != "complete" && r.Installed == "") {
		return fmt.Errorf("run --add-browser as the wallet owner with the same release that completed installation")
	}
	var selected []Component
	for _, c := range man.Components {
		if c.ID == "browser-libs" || c.ID == "browser" {
			selected = append(selected, c)
		}
	}
	if len(selected) != 2 {
		return fmt.Errorf("this release does not bundle the optional browser")
	}
	in := Installer{Manifest: man, Owner: owner, Family: Detect().Family, Plan: Plan{Browser: "install"}}
	defer func() {
		if in.stageDir != "" {
			_ = os.RemoveAll(in.stageDir)
		}
	}()
	if err := in.prepare(selected); err != nil {
		return err
	}
	for _, c := range selected {
		if err := in.Component(c); err != nil {
			return err
		}
	}
	if err := in.checkBrowser(); err != nil {
		return err
	}
	if r.Components == nil {
		r.Components = map[string]string{}
	}
	for _, c := range selected {
		r.Components[c.ID] = c.Version
	}
	return writeRecord(r)
}

// torAddr is the distribution's Tor SOCKS port, which the engine and the wallet use by default.
const torAddr = "127.0.0.1:9050"

// waitTor waits until Tor can open a circuit, up to max. Tor answers a SOCKS5 CONNECT with a
// failure until it has bootstrapped, so a successful one means Tor works from this network.
func waitTor(addr string, limit time.Duration, out io.Writer) bool {
	end := time.Now().Add(limit)
	for said := false; ; said = true {
		if torWorks(addr, end) {
			return true
		}
		if time.Now().After(end) {
			return false
		}
		if !said {
			fmt.Fprintf(out, "\nWaiting for Tor to connect, for up to %d minutes...\n", int(limit.Minutes()))
		}
		time.Sleep(min(3*time.Second, max(0, time.Until(end))))
	}
}

// torWorks makes one SOCKS5 CONNECT through Tor, to a public host's port 443.
func torWorks(addr string, end time.Time) bool {
	probeEnd := time.Now().Add(10 * time.Second)
	if end.Before(probeEnd) {
		probeEnd = end
	}
	if time.Until(probeEnd) <= 0 {
		return false
	}
	dialer := net.Dialer{Deadline: probeEnd}
	c, err := dialer.Dial("tcp", addr)
	if err != nil {
		return false
	}
	defer c.Close()
	_ = c.SetDeadline(probeEnd)
	host := "check.torproject.org"
	reply := make([]byte, 2)
	connect := append(append([]byte{5, 1, 0, 3, byte(len(host))}, host...), 443>>8, 443&0xff)
	_, err = c.Write([]byte{5, 1, 0}) // version 5, one method: no authentication
	if err == nil {
		_, err = io.ReadFull(c, reply)
	}
	if err != nil || reply[0] != 5 || reply[1] != 0 {
		return false
	}
	if _, err := c.Write(connect); err != nil {
		return false
	}
	_, err = io.ReadFull(c, reply)
	return err == nil && reply[0] == 5 && reply[1] == 0 // 0: succeeded
}

// storePath is the engine's store; `torOff` in it is the engine's one Tor switch (policy-engine
// D185, D231: absent is on).
var storePath = engineHome + "/.config/policy-engine/store.json"

// setTor saves the level's Tor setting in the engine's store, under the store's own lock (the
// engine flocks store.lock). The owner chose it here, as root, so turning Tor off takes no policy
// password, unlike in Preferences. Owner and mode stay the file's.
func setTor(on bool) error {
	info, err := os.Stat(storePath)
	if err != nil {
		return fmt.Errorf("the policy engine's store: %w", err)
	}
	st := info.Sys().(*syscall.Stat_t)
	lock, err := os.OpenFile(strings.TrimSuffix(storePath, ".json")+".lock", os.O_RDWR|os.O_CREATE, 0o600)
	if err != nil {
		return err
	}
	defer lock.Close()
	if err := lock.Chown(int(st.Uid), int(st.Gid)); err != nil { // the engine's, if made here
		return err
	}
	if err := syscall.Flock(int(lock.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		return errors.New("the policy engine's store is in use: stop the policy engine, then run garuda again")
	}
	b, err := os.ReadFile(storePath)
	if err != nil {
		return err
	}
	var data map[string]json.RawMessage
	if err := json.Unmarshal(b, &data); err != nil {
		return fmt.Errorf("reading %s: %w", storePath, err)
	}
	if on {
		delete(data, "torOff")
	} else {
		data["torOff"] = json.RawMessage("true")
	}
	tmp, err := os.CreateTemp(filepath.Dir(storePath), ".store-*.json")
	if err != nil {
		return err
	}
	defer os.Remove(tmp.Name())
	b, _ = json.MarshalIndent(data, "", "  ")
	if _, err := tmp.Write(b); err != nil {
		tmp.Close()
		return err
	}
	if err := errors.Join(tmp.Chmod(info.Mode().Perm()), tmp.Chown(int(st.Uid), int(st.Gid)), tmp.Sync(), tmp.Close()); err != nil {
		return err
	}
	return os.Rename(tmp.Name(), storePath)
}

// asEngine runs the policy engine as its own user, with its home.
func asEngine(args ...string) *exec.Cmd {
	cmd := exec.Command(binDir+"/policy-engine", args...)
	uid, gid, _ := userIDs(engineUser)
	cmd.SysProcAttr = &syscall.SysProcAttr{Credential: &syscall.Credential{Uid: uint32(uid), Gid: uint32(gid), Groups: []uint32{}}}
	cmd.Env = []string{"HOME=" + engineHome, "PATH=/usr/local/bin:/usr/bin:/bin"}
	cmd.Dir = engineHome
	return cmd
}

func engineCmd(args ...string) error {
	out, err := asEngine(args...).CombinedOutput()
	if err != nil {
		return fmt.Errorf("policy-engine %s: %w: %s", strings.Join(args, " "), err, tail(out))
	}
	return nil
}

// Uninstall removes what Garuda installed and keeps the wallet's data: the engine's home, its
// user and group, the owner's ~/.config/wallet, and the distribution's packages.
func Uninstall() error {
	if err := removeLauncher(binDir + "/garuda"); err != nil {
		return err
	}
	rec, _ := loadRecord()
	if _, err := os.Stat("/run/systemd/system"); err == nil {
		_ = run("systemctl", "disable", "--now", "policy-engine.service")
	}
	paths := []string{unitPath, binDir + "/policy-engine", binDir + "/wallet", binDir + "/wallet-host", binDir + "/wallet-mcp", binDir + "/cast"}
	if rec.ManagedLauncher {
		paths = append(paths, binDir+"/garuda")
	}
	for _, b := range zkapiLinks {
		paths = append(paths, binDir+"/"+b)
	}
	paths = append(paths, rec.NativeHosts...)
	for _, p := range paths {
		if err := os.Remove(p); err != nil && !os.IsNotExist(err) {
			return err
		}
	}
	for _, d := range []string{pipelineRoot, InstallRoot} {
		if err := os.RemoveAll(d); err != nil {
			return err
		}
	}
	if _, err := os.Stat("/run/systemd/system"); err == nil {
		_ = run("systemctl", "daemon-reload")
	}
	return nil
}

func userIDs(name string) (int, int, error) {
	u, err := user.Lookup(name)
	if err != nil {
		return 0, 0, err
	}
	uid, _ := strconv.Atoi(u.Uid)
	gid, _ := strconv.Atoi(u.Gid)
	return uid, gid, nil
}

func ownerHome(owner string) (string, int, int, error) {
	u, err := user.Lookup(owner)
	if err != nil {
		return "", 0, 0, fmt.Errorf("owner %q: %w", owner, err)
	}
	uid, _ := strconv.Atoi(u.Uid)
	gid, _ := strconv.Atoi(u.Gid)
	return u.HomeDir, uid, gid, nil
}

// ownerWrite writes a file in the owner's home as the owner would: folders it creates are 0700
// and theirs. Through os.Root, so a symlink the owner planted can't send root's write elsewhere.
func ownerWrite(home, file string, b []byte, mode fs.FileMode, uid, gid int) error {
	rel, err := filepath.Rel(home, file)
	if err != nil || !filepath.IsLocal(rel) {
		return fmt.Errorf("%s is outside %s", file, home)
	}
	root, err := os.OpenRoot(home)
	if err != nil {
		return err
	}
	defer root.Close()
	parts := strings.Split(filepath.Dir(rel), string(filepath.Separator))
	for i := range parts {
		d := filepath.Join(parts[:i+1]...)
		if err := root.Mkdir(d, 0o700); err == nil {
			if err := root.Lchown(d, uid, gid); err != nil {
				return err
			}
		} else if !os.IsExist(err) {
			return err
		}
	}
	_ = root.Remove(rel)
	if err := root.WriteFile(rel, b, mode); err != nil {
		return err
	}
	return root.Lchown(rel, uid, gid)
}

// copyFile replaces dst with a copy of src: written beside it, then renamed over, so a running
// binary is never half-written.
func copyFile(src, dst string, mode fs.FileMode, uid, gid int) error {
	in, err := os.Open(src)
	if err != nil {
		return err
	}
	defer in.Close()
	if err := os.MkdirAll(filepath.Dir(dst), 0o755); err != nil {
		return err
	}
	tmp := dst + ".garuda"
	out, err := os.OpenFile(tmp, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o600)
	if err != nil {
		return err
	}
	_, err = io.Copy(out, in)
	if cerr := out.Close(); err == nil {
		err = cerr
	}
	// chown before chmod: chown clears setgid.
	if err == nil {
		err = os.Chown(tmp, uid, gid)
	}
	if err == nil {
		err = os.Chmod(tmp, mode)
	}
	if err == nil {
		err = os.Rename(tmp, dst)
	}
	if err != nil {
		os.Remove(tmp)
	}
	return err
}
