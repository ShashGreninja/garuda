package main

import (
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
	"sort"
	"strconv"
	"strings"
	"syscall"
	"time"
)

// The system setup on macOS (policy-engine D195): the setgid mode of
// policy-engine/scripts/setup-engine-user.sh (D72, D93) with macOS's own tools. A hidden service
// account and group made with dscl instead of useradd, a LaunchDaemon instead of the systemd unit,
// a macOS ACL instead of a POSIX one, and the native-host folders under ~/Library. The core
// component unpacks policy-engine, wallet and wallet-host into coreDir; cast lands in castDir.
const (
	engineUser     = "_policyengine" // macOS service accounts start with "_" and are hidden
	clientsGroup   = "pe-clients"
	engineHome     = "/var/db/policy-engine"
	sockDir        = "/usr/local/var/policy-engine" // engine_proto::DEFAULT_SOCKET on macOS
	pipelineRoot   = "/opt/ef-pipeline"
	binDir         = "/usr/local/bin"
	daemonLabel    = "org.ethereumfoundation.policy-engine"
	plistPath      = "/Library/LaunchDaemons/" + daemonLabel + ".plist"
	coreDir        = InstallRoot + "/core"
	castDir        = InstallRoot + "/foundry"
	hostName       = "com.ef.wallet"
	chromeHostDir  = "Google/Chrome/NativeMessagingHosts"
	chromeHostPath = "/Library/" + chromeHostDir + "/" + hostName + ".json"
	network        = "sepolia"

	// Tor (D221): the Tor Project's expert bundle, unpacked into torDir by the tor component, run
	// by Garuda's own LaunchDaemon as a hidden account, as the distribution's tor.service is on
	// Linux (D203).
	torUser  = "_garudator"
	torHome  = "/var/db/garuda-tor" // Tor's DataDirectory: its keys and cached consensus
	torDir   = InstallRoot + "/tor"
	torBin   = torDir + "/tor/tor"
	torrc    = torDir + "/torrc"
	torLabel = "org.ethereumfoundation.tor"
	torPlist = "/Library/LaunchDaemons/" + torLabel + ".plist"
	// torAddr is the SOCKS port the engine (POLICY_TOR_SOCKS) and the wallet (WALLET_TOR_SOCKS)
	// use by default.
	torAddr = "127.0.0.1:9050"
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
func setupSteps(privacy string) []setupStep {
	steps := []setupStep{
		{"Create the _policyengine account and the pe-clients group (dscl)", (*Installer).users},
		{"Install the policy engine, cast and its launch daemon", (*Installer).engine},
	}
	if privacy != "regular" {
		steps = append(steps, setupStep{"Set up Tor's account and launch daemon", (*Installer).tor})
	}
	return append(steps,
		setupStep{"Install wallet and wallet-host setgid pe-clients", (*Installer).wallet},
		setupStep{"Make the pipeline and the models root-owned", (*Installer).rootOwned},
		setupStep{"Register the extension's native host", (*Installer).nativeHost},
		setupStep{"Save the privacy mode", (*Installer).privacy},
		setupStep{"Save the model settings", (*Installer).models},
	)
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
	if err := serviceAccount(engineUser, "Policy engine", engineHome); err != nil {
		return err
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

// serviceAccount makes a hidden account that can't log in, unless it exists: its own group, with
// the same number, as macOS's own service accounts have.
func serviceAccount(name, realName, home string) error {
	if _, err := user.Lookup(name); err == nil {
		return nil
	}
	id, err := freeID()
	if err != nil {
		return err
	}
	if err := dscl("/Groups/"+name, [][2]string{{"PrimaryGroupID", id},
		{"RealName", realName}, {"Password", "*"}}); err != nil {
		return err
	}
	return dscl("/Users/"+name, [][2]string{{"UniqueID", id}, {"PrimaryGroupID", id},
		{"UserShell", "/usr/bin/false"}, {"NFSHomeDirectory", home}, {"RealName", realName},
		{"Password", "*"}, {"IsHidden", "1"}})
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

// tor sets up Tor at every level, as on Linux (D203), so changing the level later only needs a
// re-run: its account, its data folder, the torrc and the LaunchDaemon. finish starts it for
// Enhanced and Maximum.
func (in *Installer) tor() error {
	if err := serviceAccount(torUser, "Tor for Garuda", torHome); err != nil {
		return err
	}
	uid, gid, err := userIDs(torUser)
	if err != nil {
		return err
	}
	// Tor refuses a DataDirectory that anyone but its own user can read.
	if err := ensureDir(torHome, 0o700, uid, gid); err != nil {
		return err
	}
	if err := readableByAll(torDir); err != nil {
		return err
	}
	if err := writeRootFile(torrc, []byte(torConfig()), 0o644); err != nil {
		return err
	}
	return writeRootFile(torPlist, []byte(torLaunchdPlist()), 0o644)
}

// readableByAll opens a root-owned tree to reading by everyone, without write. The Tor expert
// bundle's archive holds every entry as 0700 or 0600, so _garudator could neither run tor nor read
// geoip as unpacked. Programs keep their execute bit; symlinks are left alone.
func readableByAll(dir string) error {
	return filepath.WalkDir(dir, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		info, err := d.Info()
		if err != nil {
			return err
		}
		switch {
		case info.IsDir(), info.Mode().IsRegular() && info.Mode()&0o100 != 0:
			return os.Chmod(p, 0o755)
		case info.Mode().IsRegular():
			return os.Chmod(p, 0o644)
		}
		return nil
	})
}

// torConfig: a SOCKS port on loopback only, and nothing else (no relay, no exit, no control port).
func torConfig() string {
	return "SocksPort " + torAddr + "\n" +
		"DataDirectory " + torHome + "\n" +
		"GeoIPFile " + torDir + "/data/geoip\n" +
		"GeoIPv6File " + torDir + "/data/geoip6\n" +
		"Log notice stderr\n"
}

func torLaunchdPlist() string {
	return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key><string>` + torLabel + `</string>
	<key>ProgramArguments</key>
	<array>
		<string>` + torBin + `</string>
		<string>-f</string><string>` + torrc + `</string>
	</array>
	<key>UserName</key><string>` + torUser + `</string>
	<key>GroupName</key><string>` + torUser + `</string>
	<key>WorkingDirectory</key><string>` + torHome + `</string>
	<key>Umask</key><integer>63</integer>
	<key>RunAtLoad</key><true/>
	<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
	<key>ProcessType</key><string>Background</string>
	<key>StandardErrorPath</key><string>` + torHome + `/tor.log</string>
	<key>SoftResourceLimits</key><dict><key>Core</key><integer>0</integer></dict>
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
	if launcher := coreDir + "/wallet-mcp"; exists(launcher) {
		if err := copyFile(launcher, binDir+"/wallet-mcp", 0o755, 0, 0); err != nil {
			return err
		}
	}
	if err := engineCmd("access-mode", "setgid"); err != nil {
		return err
	}
	return installLauncher(binDir + "/garuda")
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
			info, err := d.Info()
			if err != nil {
				return err
			}
			stat := info.Sys().(*syscall.Stat_t)
			return secureInstallEntry(p, info.Mode(), stat.Uid, stat.Gid, os.Lchown, os.Chmod)
		})
		if err != nil && !os.IsNotExist(err) {
			return err
		}
	}
	return nil
}

// macOS can block ownership and mode writes to app bundles even when the values already match.
func secureInstallEntry(path string, mode fs.FileMode, uid, gid uint32,
	lchown func(string, int, int) error, chmod func(string, fs.FileMode) error,
) error {
	if uid != 0 || gid != 0 {
		if err := lchown(path, 0, 0); err != nil {
			return err
		}
	}
	if mode&fs.ModeSymlink != 0 {
		return nil
	}
	want := mode.Perm()&^0o022 | 0o444
	if mode.IsDir() || want&0o100 != 0 {
		want |= 0o111
	}
	const permissions = fs.ModePerm | fs.ModeSetuid | fs.ModeSetgid | fs.ModeSticky
	if mode&permissions != want {
		return chmod(path, want)
	}
	return nil
}

// Chrome has a system manifest even when its profile is inaccessible to the installer.
// Refresh the owner's existing browser registrations too, since they can take precedence.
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
	b = append(b, '\n')
	if err := writeChromeHost("/Library", b); err != nil {
		return fmt.Errorf("registering Chrome's native host: %w", err)
	}
	dirs := hostDirs(home, func(p string) bool { _, err := os.Stat(p); return err == nil })
	in.hosts, in.skippedHosts, err = registerHosts(home, dirs, b, uid, gid)
	in.hosts = append(in.hosts, chromeHostPath)
	return err
}

func writeChromeHost(library string, manifest []byte) error {
	root, err := os.OpenRoot(library)
	if err != nil {
		return err
	}
	defer root.Close()
	rel := ""
	for _, part := range strings.Split(chromeHostDir, "/") {
		rel = filepath.Join(rel, part)
		if err := root.Mkdir(rel, 0o755); err != nil && !os.IsExist(err) {
			return err
		}
		info, err := root.Lstat(rel)
		if err != nil {
			return err
		}
		if !info.IsDir() || info.Mode().Perm()&0o022 != 0 || int(info.Sys().(*syscall.Stat_t).Uid) != os.Geteuid() {
			return fmt.Errorf("unsafe Chrome registration directory %s", filepath.Join(library, rel))
		}
	}
	dir := filepath.Join(library, chromeHostDir)
	tmp, err := os.CreateTemp(dir, ".garuda-host-*")
	if err != nil {
		return err
	}
	defer os.Remove(tmp.Name())
	_, err = tmp.Write(manifest)
	if err := errors.Join(err, tmp.Chmod(0o644), tmp.Close()); err != nil {
		return err
	}
	return os.Rename(tmp.Name(), filepath.Join(dir, hostName+".json"))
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

// hostDirs returns the user-level registration folders for profiles that already exist.
func hostDirs(home string, exists func(string) bool) []string {
	support := filepath.Join(home, "Library", "Application Support")
	var dirs []string
	for _, br := range browsers {
		if exists(filepath.Join(support, br)) {
			dirs = append(dirs, filepath.Join(support, br, "NativeMessagingHosts"))
		}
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

// Keep zkAPI off until the post-install setup confirms a Sepolia profile over Tor.
func (in *Installer) privacy() error {
	return setZKAPIMode(in.Owner, false)
}

func setZKAPIMode(owner string, enabled bool) error {
	home, uid, gid, err := ownerHome(owner)
	if err != nil {
		return err
	}
	b, _ := json.Marshal(map[string]bool{"enabled": enabled})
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
	b, _ := json.MarshalIndent(map[string]any{"planner": role(p.PLLM == "local", plannerLocal), "extractor": extractor, "tor": p.Privacy != "regular"}, "", "  ")
	return b
}

// finish runs after the UI, in the terminal: the policy password (only the engine sets it, never
// over its socket: BUG-12), the level's Tor setting, then Tor and the engine's launch daemon
// (D221).
func finish(stdin io.Reader, stdout io.Writer, privacy string) error {
	tor := privacy != "regular"
	managedTor := tor && exec.Command("launchctl", "print", "system/"+torLabel).Run() == nil
	if tor && (managedTor || !torListening(torAddr)) {
		if err := run("/usr/bin/codesign", "--verify", "--strict", torBin); err != nil {
			return fmt.Errorf("the bundled Tor executable failed macOS signature verification: %w", err)
		}
	}
	store, _ := os.ReadFile(storePath)
	if !strings.Contains(string(store), `"passwordHash"`) {
		fmt.Fprintln(stdout, "Choose the policy password. It guards your caps and settings; at least 4 characters.")
		cmd := asEngine("password", "set")
		cmd.Stdin, cmd.Stdout, cmd.Stderr = stdin, stdout, stdout
		if err := cmd.Run(); err != nil {
			return fmt.Errorf("setting the policy password: %w", err)
		}
	}
	// A daemon from an earlier install is replaced, not doubled. Stopped first: a running engine
	// holds the store's lock, and its Tor setting.
	_ = run("launchctl", "bootout", "system/"+daemonLabel)
	if err := setTor(tor); err != nil {
		return err
	}
	stoppedTor := run("launchctl", "bootout", "system/"+torLabel) == nil
	if tor {
		if stoppedTor {
			// bootout can return before the old process releases its listener.
			for until := time.Now().Add(3 * time.Second); time.Now().Before(until) && torListening(torAddr); {
				time.Sleep(100 * time.Millisecond)
			}
		}
		if torListening(torAddr) {
			// The owner's own Tor (Homebrew, Tor Browser on 9050) already serves the port; a
			// second one couldn't bind it and launchd would restart it forever.
			fmt.Fprintln(stdout, "A Tor is already listening on "+torAddr+": the wallet uses it, and Garuda's Tor stays off.")
		} else {
			if err := startLaunchDaemon(torLabel, torPlist, run); err != nil {
				return err
			}
		}
	} else {
		_ = run("launchctl", "disable", "system/"+torLabel) // Regular: nothing uses it
	}
	return startLaunchDaemon(daemonLabel, plistPath, run)
}

func startLaunchDaemon(label, plist string, launch func(string, ...string) error) error {
	// launchd remembers disable across installs and rejects bootstrap until the job is enabled.
	if err := launch("launchctl", "enable", "system/"+label); err != nil {
		return err
	}
	return launch("launchctl", "bootstrap", "system", plist)
}

// torListening: something accepts connections on addr.
func torListening(addr string) bool {
	c, err := net.DialTimeout("tcp", addr, time.Second)
	if err == nil {
		c.Close()
	}
	return err == nil
}

// waitTor waits until Tor can open a circuit, up to max. Tor answers a SOCKS5 CONNECT with a
// failure until it has bootstrapped, so a successful one means Tor works from this network.
func waitTor(addr string, max time.Duration, out io.Writer) bool {
	end := time.Now().Add(max)
	for said := false; ; said = true {
		if torWorks(addr) {
			return true
		}
		if time.Now().After(end) {
			return false
		}
		if !said {
			fmt.Fprintf(out, "\nWaiting for Tor to connect, for up to %d minutes...\n", int(max.Minutes()))
		}
		time.Sleep(3 * time.Second)
	}
}

// torWorks makes one SOCKS5 CONNECT through Tor, to a public host's port 443.
func torWorks(addr string) bool {
	c, err := net.DialTimeout("tcp", addr, 5*time.Second)
	if err != nil {
		return false
	}
	defer c.Close()
	c.SetDeadline(time.Now().Add(30 * time.Second))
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
// D185: absent is on).
var storePath = engineHome + "/.config/policy-engine/store.json"

// setTor saves the level's Tor setting in the engine's store, under the store's own lock (the
// engine flocks store.lock). The owner chose it here, as root, so turning Tor off takes no policy
// password, unlike in Preferences. Owner and mode stay the file's. The same as Linux (D203).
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
// account and group, and the owner's ~/.config/wallet.
func Uninstall() error {
	if err := removeLauncher(binDir + "/garuda"); err != nil {
		return err
	}
	rec, _ := loadRecord()
	_ = run("launchctl", "bootout", "system/"+daemonLabel)
	_ = run("launchctl", "bootout", "system/"+torLabel)
	paths := []string{plistPath, torPlist, binDir + "/policy-engine", binDir + "/wallet", binDir + "/wallet-host", binDir + "/wallet-mcp", binDir + "/cast"}
	paths = append(paths, rec.NativeHosts...)
	for _, p := range paths {
		if err := os.Remove(p); err != nil && !os.IsNotExist(err) {
			return err
		}
	}
	for _, d := range []string{pipelineRoot, InstallRoot, sockDir, torHome} {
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
