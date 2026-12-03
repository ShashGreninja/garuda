package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"os/exec"
	"os/user"
	"path/filepath"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"syscall"
)

// The system setup on macOS (policy-engine D195): the setgid mode of
// policy-engine/scripts/setup-engine-user.sh (D72, D93) with macOS's own tools. A hidden service
// account and group made with dscl instead of useradd, a LaunchDaemon instead of the systemd unit,
// a macOS ACL instead of a POSIX one, and the native-host folders under ~/Library. The core
// component unpacks policy-engine, wallet and wallet-host into coreDir; cast lands in castDir.
const (
	engineUser   = "_policyengine" // macOS service accounts start with "_" and are hidden
	clientsGroup = "pe-clients"
	engineHome   = "/var/db/policy-engine"
	sockDir      = "/usr/local/var/policy-engine" // engine_proto::DEFAULT_SOCKET on macOS
	pipelineRoot = "/opt/ef-pipeline"
	binDir       = "/usr/local/bin"
	daemonLabel  = "org.ethereumfoundation.policy-engine"
	plistPath    = "/Library/LaunchDaemons/" + daemonLabel + ".plist"
	coreDir      = InstallRoot + "/core"
	castDir      = InstallRoot + "/foundry"
	hostName     = "com.ef.wallet"
	network      = "sepolia"
)

var extensionID = regexp.MustCompile(`^[a-p]{32}$`)

// Chromium-family browsers whose native-host folder Garuda knows, under ~/Library/Application Support.
var browsers = []string{"Google/Chrome", "Chromium", "BraveSoftware/Brave-Browser"}

type setupStep struct {
	label string
	run   func(*Installer) error
}

// setupSteps run after the components, in this order. The policy password and starting the
// daemon come after the UI, in finish, because the password is typed in the terminal.
var setupSteps = []setupStep{
	{"Create the _policyengine account and the pe-clients group (dscl)", (*Installer).users},
	{"Install the policy engine, cast and its launch daemon", (*Installer).engine},
	{"Install wallet and wallet-host setgid pe-clients", (*Installer).wallet},
	{"Make the pipeline and the models root-owned", (*Installer).rootOwned},
	{"Register the extension's native host", (*Installer).nativeHost},
	{"Save the privacy mode", (*Installer).privacy},
	{"Save the model settings", (*Installer).models},
}

func (in *Installer) users() error {
	if _, err := user.LookupGroup(clientsGroup); err != nil {
		gid, err := freeID()
		if err != nil {
			return err
		}
		if err := dscl("/Groups/"+clientsGroup, [][2]string{{"PrimaryGroupID", gid},
			{"RealName", "Policy engine clients"}, {"Password", "*"}}); err != nil {
			return err
		}
	}
	if _, err := user.Lookup(engineUser); err != nil {
		id, err := freeID()
		if err != nil {
			return err
		}
		// Its own group, with the same number, as macOS's own service accounts have.
		if err := dscl("/Groups/"+engineUser, [][2]string{{"PrimaryGroupID", id},
			{"RealName", "Policy engine"}, {"Password", "*"}}); err != nil {
			return err
		}
		if err := dscl("/Users/"+engineUser, [][2]string{{"UniqueID", id}, {"PrimaryGroupID", id},
			{"UserShell", "/usr/bin/false"}, {"NFSHomeDirectory", engineHome}, {"RealName", "Policy engine"},
			{"Password", "*"}, {"IsHidden", "1"}}); err != nil {
			return err
		}
	}
	uid, gid, err := userIDs(engineUser)
	if err != nil {
		return err
	}
	// The engine's home: store, history and keystores, readable by nobody else.
	for _, d := range []string{"", "/.config", "/.config/policy-engine", "/.foundry", "/.foundry/keystores"} {
		if err := ensureDir(engineHome+d, 0o700, uid, gid); err != nil {
			return err
		}
	}
	// The socket's folder: the engine writes the socket, pe-clients may reach it. macOS has no
	// systemd RuntimeDirectory and clears /var/run at boot, so it lives somewhere that persists;
	// a new file takes its folder's group (BSD), so the socket is pe-clients's.
	g, err := user.LookupGroup(clientsGroup)
	if err != nil {
		return err
	}
	pg, _ := strconv.Atoi(g.Gid)
	return ensureDir(sockDir, 0o750, uid, pg)
}

// dscl creates a record in the local directory and sets its attributes.
func dscl(record string, attrs [][2]string) error {
	if err := run("dscl", ".", "-create", record); err != nil {
		return err
	}
	for _, a := range attrs {
		if err := run("dscl", ".", "-create", record, a[0], a[1]); err != nil {
			return err
		}
	}
	return nil
}

// freeID is the highest number in 200-400 that no local user or group uses: below 500, so the
// account stays out of the login window, and clear of the low numbers macOS keeps for itself.
func freeID() (string, error) {
	used := map[int]bool{}
	for _, q := range [][2]string{{"/Users", "UniqueID"}, {"/Groups", "PrimaryGroupID"}} {
		out, err := exec.Command("dscl", ".", "-list", q[0], q[1]).Output()
		if err != nil {
			return "", fmt.Errorf("dscl -list %s: %w", q[0], err)
		}
		for _, id := range parseDsclIDs(string(out)) {
			used[id] = true
		}
	}
	return pickID(used)
}

// parseDsclIDs reads `dscl . -list /Users UniqueID`: a name and a number per line.
func parseDsclIDs(text string) []int {
	var ids []int
	for _, line := range strings.Split(text, "\n") {
		f := strings.Fields(line)
		if len(f) == 2 {
			if n, err := strconv.Atoi(f[1]); err == nil {
				ids = append(ids, n)
			}
		}
	}
	sort.Ints(ids)
	return ids
}

func pickID(used map[int]bool) (string, error) {
	for id := 400; id >= 200; id-- {
		if !used[id] {
			return strconv.Itoa(id), nil
		}
	}
	return "", fmt.Errorf("no free user or group number between 200 and 400")
}

// ensureDir makes d with mode, owned by uid:gid. Folders above d that are missing are made 0755
// and left root's: MkdirAll would give them d's mode, and a 0750 /usr/local/var (missing on a Mac
// without Homebrew) would shut the owner's wallet out of engine.sock below it.
func ensureDir(d string, mode fs.FileMode, uid, gid int) error {
	if err := mkParents(filepath.Dir(d)); err != nil {
		return err
	}
	if err := os.Mkdir(d, mode); err != nil && !errors.Is(err, fs.ErrExist) {
		return err
	}
	if err := os.Chown(d, uid, gid); err != nil {
		return err
	}
	return os.Chmod(d, mode)
}

// mkParents makes every missing folder down to d, each 0755 whatever the umask. Folders that
// already exist keep their mode.
func mkParents(d string) error {
	var missing []string
	for p := d; ; p = filepath.Dir(p) {
		if _, err := os.Stat(p); err == nil {
			break
		} else if !errors.Is(err, fs.ErrNotExist) {
			return err
		}
		missing = append(missing, p)
		if filepath.Dir(p) == p {
			break
		}
	}
	for i := len(missing) - 1; i >= 0; i-- {
		if err := os.Mkdir(missing[i], 0o755); err != nil && !errors.Is(err, fs.ErrExist) {
			return err
		}
		if err := os.Chmod(missing[i], 0o755); err != nil {
			return err
		}
	}
	return nil
}

func (in *Installer) engine() error {
	for _, c := range [][2]string{
		{castDir + "/cast", binDir + "/cast"},
		{coreDir + "/policy-engine", binDir + "/policy-engine"},
	} {
		if err := copyFile(c[0], c[1], 0o755, 0, 0); err != nil {
			return err
		}
	}
	return writeRootFile(plistPath, []byte(launchdPlist(network)), 0o644)
}

// launchdPlist is the policy engine's LaunchDaemon: the counterpart of policy-engine.service.
// launchd has no ProtectSystem, PrivateTmp or capability bounding (INADEQUACIES 96); the account
// itself, the 0700 home and the umask are what keep the store, history and keystores private.
func launchdPlist(net string) string {
	return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key><string>` + daemonLabel + `</string>
	<key>ProgramArguments</key>
	<array>
		<string>` + binDir + `/policy-engine</string>
		<string>daemon</string>
		<string>--socket</string><string>` + sockDir + `/engine.sock</string>
		<string>--network</string><string>` + net + `</string>
	</array>
	<key>UserName</key><string>` + engineUser + `</string>
	<key>GroupName</key><string>` + clientsGroup + `</string>
	<key>EnvironmentVariables</key>
	<dict>
		<key>HOME</key><string>` + engineHome + `</string>
		<key>PATH</key><string>/usr/local/bin:/usr/bin:/bin</string>
		<key>POLICY_NETWORK</key><string>` + net + `</string>
	</dict>
	<key>WorkingDirectory</key><string>` + engineHome + `</string>
	<key>Umask</key><integer>63</integer>
	<key>RunAtLoad</key><true/>
	<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
	<key>ProcessType</key><string>Background</string>
	<key>StandardErrorPath</key><string>` + engineHome + `/daemon.log</string>
	<key>SoftResourceLimits</key><dict><key>Core</key><integer>0</integer><key>NumberOfFiles</key><integer>256</integer></dict>
	<key>HardResourceLimits</key><dict><key>Core</key><integer>0</integer></dict>
</dict>
</plist>
`
}

func writeRootFile(dst string, b []byte, mode fs.FileMode) error {
	tmp := dst + ".garuda"
	if err := os.WriteFile(tmp, b, 0o600); err != nil {
		return err
	}
	if err := os.Chown(tmp, 0, 0); err != nil {
		os.Remove(tmp)
		return err
	}
	if err := os.Chmod(tmp, mode); err != nil {
		os.Remove(tmp)
		return err
	}
	return os.Rename(tmp, dst)
}

// wallet installs wallet and wallet-host setgid pe-clients, runnable only by the owner (a macOS
// ACL: mode 2750 keeps everyone else out). The owner leaves pe-clients first, so only these two
// binaries reach the socket.
func (in *Installer) wallet() error {
	if _, err := user.Lookup(in.Owner); err != nil {
		return fmt.Errorf("owner %q: %w", in.Owner, err)
	}
	g, err := user.LookupGroup(clientsGroup)
	if err != nil {
		return err
	}
	if exec.Command("dseditgroup", "-o", "checkmember", "-m", in.Owner, clientsGroup).Run() == nil {
		if err := run("dseditgroup", "-o", "edit", "-d", in.Owner, "-t", "user", clientsGroup); err != nil {
			return err
		}
	}
	gid, _ := strconv.Atoi(g.Gid)
	for _, b := range []string{"wallet", "wallet-host"} {
		dst := binDir + "/" + b
		if err := copyFile(coreDir+"/"+b, dst, 0o750|fs.ModeSetgid, 0, gid); err != nil {
			return err
		}
		if err := run("chmod", "+a", aclEntry(in.Owner), dst); err != nil {
			return fmt.Errorf("ACL on %s: %w", dst, err)
		}
	}
	return engineCmd("access-mode", "setgid")
}

// aclEntry lets one user read and run a file (chmod +a).
func aclEntry(owner string) string {
	return "user:" + owner + " allow read,execute"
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

// nativeHost registers com.ef.wallet for every Chromium-family browser the owner has used, or for
// Chrome if none, allowing only the Web Store's ID for the extension. On macOS the folders are
// under ~/Library/Application Support.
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
	dirs := hostDirs(home, func(p string) bool { _, err := os.Stat(p); return err == nil })
	in.hosts, in.skippedHosts, err = registerHosts(home, dirs, append(b, '\n'), uid, gid)
	return err
}

// registerHosts writes the host file into each folder. macOS privacy protection (TCC) answers
// EPERM inside another app's data folder unless the terminal has Full Disk Access; the wallet
// doesn't need the extension, so such a browser is skipped and reported on the final screen
// instead of stopping the install.
func registerHosts(home string, dirs []string, b []byte, uid, gid int) (written, skipped []string, err error) {
	for _, d := range dirs {
		f := filepath.Join(d, hostName+".json")
		if err := ownerWrite(home, f, b, 0o644, uid, gid); err != nil {
			if errors.Is(err, fs.ErrPermission) {
				skipped = append(skipped, d)
				continue
			}
			return written, skipped, err
		}
		written = append(written, f)
	}
	return written, skipped, nil
}

// hostDirs: the NativeMessagingHosts folder of every browser the owner has a profile for, or
// Chrome's when none.
func hostDirs(home string, exists func(string) bool) []string {
	support := filepath.Join(home, "Library", "Application Support")
	var dirs []string
	for _, br := range browsers {
		if exists(filepath.Join(support, br)) {
			dirs = append(dirs, filepath.Join(support, br, "NativeMessagingHosts"))
		}
	}
	if len(dirs) == 0 {
		dirs = []string{filepath.Join(support, browsers[0], "NativeMessagingHosts")}
	}
	return dirs
}

// hostBrowsers names the browsers of native-host folders: ".../Google/Chrome/NativeMessagingHosts"
// is "Chrome".
func hostBrowsers(dirs []string) []string {
	names := make([]string, len(dirs))
	for i, d := range dirs {
		names[i] = strings.TrimSuffix(filepath.Base(filepath.Dir(d)), "-Browser")
	}
	return names
}

// privacy saves the privacy mode where the wallet reads it: ~/.config/wallet/zkapi-mode.json.
func (in *Installer) privacy() error {
	home, uid, gid, err := ownerHome(in.Owner)
	if err != nil {
		return err
	}
	b, _ := json.Marshal(map[string]bool{"enabled": in.Plan.Privacy == "enhanced"})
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
	b, _ := json.MarshalIndent(map[string]any{"planner": role(p.PLLM == "local", plannerLocal), "extractor": extractor, "tor": false}, "", "  ")
	return b
}

// finish runs after the UI, in the terminal: the policy password (only the engine sets it, never
// over its socket: BUG-12), then the launch daemon.
func finish(stdin io.Reader, stdout io.Writer) error {
	store, _ := os.ReadFile(engineHome + "/.config/policy-engine/store.json")
	if !strings.Contains(string(store), `"passwordHash"`) {
		fmt.Fprintln(stdout, "Choose the policy password. It guards your caps and settings; at least 4 characters.")
		cmd := asEngine("password", "set")
		cmd.Stdin, cmd.Stdout, cmd.Stderr = stdin, stdout, stdout
		if err := cmd.Run(); err != nil {
			return fmt.Errorf("setting the policy password: %w", err)
		}
	}
	// A daemon from an earlier install is replaced, not doubled.
	_ = run("launchctl", "bootout", "system/"+daemonLabel)
	if err := run("launchctl", "bootstrap", "system", plistPath); err != nil {
		return err
	}
	return run("launchctl", "enable", "system/"+daemonLabel)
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
// account and group, the owner's ~/.config/wallet, and LibreOffice in /Applications.
func Uninstall() error {
	rec, _ := loadRecord()
	_ = run("launchctl", "bootout", "system/"+daemonLabel)
	paths := []string{plistPath, binDir + "/policy-engine", binDir + "/wallet", binDir + "/wallet-host", binDir + "/cast"}
	paths = append(paths, rec.NativeHosts...)
	for _, p := range paths {
		if err := os.Remove(p); err != nil && !os.IsNotExist(err) {
			return err
		}
	}
	for _, d := range []string{pipelineRoot, InstallRoot, sockDir} {
		if err := os.RemoveAll(d); err != nil {
			return err
		}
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
		// Look before making: inside a TCC-protected folder macOS answers mkdir with EPERM, not
		// EEXIST, even when the folder is already there.
		if fi, err := root.Stat(d); err == nil && fi.IsDir() {
			continue
		}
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
