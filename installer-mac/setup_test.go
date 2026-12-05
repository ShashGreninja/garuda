// tier: unit
package main

import (
	"encoding/json"
	"errors"
	"io"
	"io/fs"
	"net"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"syscall"
	"testing"
)

// regression: policy-engine D252
func TestSecureInstallEntryOnlyWritesChanges(t *testing.T) {
	for _, tc := range []struct {
		name      string
		mode      fs.FileMode
		uid, gid  uint32
		wantOwner bool
		wantMode  fs.FileMode
		ownerErr  error
		modeErr   error
	}{
		{name: "protected app already matches", mode: fs.ModeDir | 0o755},
		{name: "executable already matches", mode: 0o755},
		{name: "wrong user", mode: 0o644, uid: 501, wantOwner: true},
		{name: "wrong group", mode: 0o644, gid: 20, wantOwner: true},
		{name: "unsafe mode", mode: 0o666, wantMode: 0o644},
		{name: "special bits", mode: fs.ModeSetuid | fs.ModeSetgid | fs.ModeSticky | 0o755, wantMode: 0o755},
		{name: "directory needs search permission", mode: fs.ModeDir | 0o644, wantMode: 0o755},
		{name: "owner and mode", mode: 0o755 | fs.ModeSetuid, uid: 501, wantOwner: true, wantMode: 0o755},
		{name: "symlink already matches", mode: fs.ModeSymlink | 0o777},
		{name: "symlink owner only", mode: fs.ModeSymlink | 0o777, uid: 501, wantOwner: true},
		{name: "ownership denied", mode: 0o666, uid: 501, wantOwner: true, ownerErr: fs.ErrPermission},
		{name: "mode denied", mode: 0o666, wantMode: 0o644, modeErr: fs.ErrPermission},
	} {
		t.Run(tc.name, func(t *testing.T) {
			path := "/opt/garuda/ollama/Ollama.app"
			var changedOwner bool
			var changedMode fs.FileMode
			err := secureInstallEntry(path, tc.mode, tc.uid, tc.gid,
				func(gotPath string, uid, gid int) error {
					if gotPath != path || uid != 0 || gid != 0 {
						t.Fatalf("lchown(%q, %d, %d)", gotPath, uid, gid)
					}
					changedOwner = true
					if !tc.wantOwner {
						return fs.ErrPermission
					}
					return tc.ownerErr
				},
				func(gotPath string, mode fs.FileMode) error {
					if gotPath != path || (tc.wantOwner && !changedOwner) {
						t.Fatalf("unexpected chmod(%q, %o)", gotPath, mode)
					}
					changedMode = mode
					if tc.wantMode == 0 {
						return fs.ErrPermission
					}
					return tc.modeErr
				},
			)
			wantErr := tc.ownerErr
			if wantErr == nil {
				wantErr = tc.modeErr
			}
			if !errors.Is(err, wantErr) {
				t.Fatalf("error = %v, want %v", err, wantErr)
			}
			if changedOwner != tc.wantOwner || changedMode != tc.wantMode {
				t.Errorf("changes = (owner %t, mode %o), want (owner %t, mode %o)",
					changedOwner, changedMode, tc.wantOwner, tc.wantMode)
			}
		})
	}
}

// regression: PR #124
func TestLaunchDaemonIsEnabledBeforeBootstrap(t *testing.T) {
	var calls [][]string
	disabled := true
	launch := func(name string, args ...string) error {
		calls = append(calls, append([]string{name}, args...))
		if args[0] == "enable" {
			disabled = false
			return nil
		}
		if disabled {
			return errors.New("launchd refuses to bootstrap a disabled job")
		}
		return nil
	}
	if err := startLaunchDaemon(torLabel, torPlist, launch); err != nil {
		t.Fatal(err)
	}
	want := [][]string{
		{"launchctl", "enable", "system/" + torLabel},
		{"launchctl", "bootstrap", "system", torPlist},
	}
	if !reflect.DeepEqual(calls, want) {
		t.Fatalf("launchctl calls = %v, want %v", calls, want)
	}
}

// regression: I60
func TestEnsureDirMakesMissingParentsReachable(t *testing.T) {
	base := t.TempDir()
	sock := filepath.Join(base, "usr/local/var/policy-engine")
	if err := ensureDir(sock, 0o750, os.Getuid(), os.Getgid()); err != nil {
		t.Fatal(err)
	}
	for _, d := range []string{"usr", "usr/local", "usr/local/var"} {
		if info, _ := os.Stat(filepath.Join(base, d)); info.Mode().Perm() != 0o755 {
			t.Errorf("%s is %v, want 0755", d, info.Mode().Perm())
		}
	}
	if info, _ := os.Stat(sock); info.Mode().Perm() != 0o750 {
		t.Errorf("the socket folder is %v, want 0750", info.Mode().Perm())
	}
	// A parent that already exists keeps its mode.
	if err := os.Chmod(filepath.Join(base, "usr/local"), 0o711); err != nil {
		t.Fatal(err)
	}
	if err := ensureDir(sock, 0o750, os.Getuid(), os.Getgid()); err != nil {
		t.Fatal(err)
	}
	if info, _ := os.Stat(filepath.Join(base, "usr/local")); info.Mode().Perm() != 0o711 {
		t.Errorf("an existing parent became %v", info.Mode().Perm())
	}
}

// regression: I61
func TestChromeSystemRegistrationNeedsNoUserProfile(t *testing.T) {
	library := t.TempDir()
	path := filepath.Join(library, chromeHostDir, hostName+".json")
	for _, want := range []string{"initial manifest", "updated manifest"} {
		if err := writeChromeHost(library, []byte(want)); err != nil {
			t.Fatal(err)
		}
		got, err := os.ReadFile(path)
		if err != nil || string(got) != want {
			t.Fatalf("Chrome manifest = %q, %v", got, err)
		}
	}
	outside := t.TempDir()
	otherLibrary := t.TempDir()
	if err := os.Symlink(outside, filepath.Join(otherLibrary, "Google")); err != nil {
		t.Fatal(err)
	}
	if err := writeChromeHost(otherLibrary, []byte("unsafe")); err == nil {
		t.Fatal("followed a symlink in the system registration path")
	}
}

// regression: I61
func TestRegisterHostsSkipsAFolderMacOSRefuses(t *testing.T) {
	if os.Geteuid() == 0 {
		t.Skip("root ignores the folder's mode")
	}
	home := t.TempDir()
	support := filepath.Join(home, "Library/Application Support")
	chrome := filepath.Join(support, "Google/Chrome")
	brave := filepath.Join(support, "BraveSoftware/Brave-Browser")
	for _, d := range []string{chrome, brave} {
		if err := os.MkdirAll(d, 0o700); err != nil {
			t.Fatal(err)
		}
	}
	// Stands in for TCC: Chrome's folder exists but refuses a new folder inside it.
	if err := os.Chmod(chrome, 0o500); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { os.Chmod(chrome, 0o700) })
	dirs := []string{filepath.Join(chrome, "NativeMessagingHosts"), filepath.Join(brave, "NativeMessagingHosts")}
	written, skipped, err := registerHosts(home, dirs, []byte("{}\n"), os.Getuid(), os.Getgid())
	if err != nil {
		t.Fatalf("the install stopped: %v", err)
	}
	if want := []string{filepath.Join(dirs[1], hostName+".json")}; !reflect.DeepEqual(written, want) {
		t.Errorf("written %v, want %v", written, want)
	}
	if !reflect.DeepEqual(skipped, dirs[:1]) {
		t.Errorf("skipped %v", skipped)
	}
	if got := hostBrowsers(skipped); !reflect.DeepEqual(got, []string{"Chrome"}) {
		t.Errorf("names %v", got)
	}
	if got := hostBrowsers(dirs[1:]); !reflect.DeepEqual(got, []string{"Brave"}) {
		t.Errorf("names %v", got)
	}
}

func TestTorWorksOnlyWhenACircuitOpens(t *testing.T) {
	fake := func(status byte) string {
		l, err := net.Listen("tcp", "127.0.0.1:0")
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { l.Close() })
		go func() {
			c, err := l.Accept()
			if err != nil {
				return
			}
			defer c.Close()
			b := make([]byte, 64)
			io.ReadFull(c, b[:3]) // version, one method, no authentication
			c.Write([]byte{5, 0})
			io.ReadFull(c, b[:5]) // version, connect, reserved, domain, its length
			n := int(b[4])
			io.ReadFull(c, b[:n+2]) // the host and its port
			if string(b[:n]) != "check.torproject.org" {
				return
			}
			c.Write([]byte{5, status, 0, 1, 0, 0, 0, 0, 0, 0})
		}()
		return l.Addr().String()
	}
	if !torWorks(fake(0)) {
		t.Error("a circuit opened, but Tor didn't count as working")
	}
	if torWorks(fake(1)) {
		t.Error("Tor refused the connection, but counted as working")
	}
	l, _ := net.Listen("tcp", "127.0.0.1:0")
	addr := l.Addr().String()
	if !torListening(addr) {
		t.Error("a listening port didn't count as listening")
	}
	l.Close()
	if torListening(addr) || torWorks(addr) || waitTor(addr, 0, io.Discard) {
		t.Error("nothing listens, but Tor counted as working")
	}
}

// Regular writes torOff, Enhanced and Maximum remove it; the rest of the store, its mode and its
// owner stay, and a store the engine holds is left alone.
func TestSetTorKeepsTheRestOfTheStore(t *testing.T) {
	old := storePath
	t.Cleanup(func() { storePath = old })
	storePath = filepath.Join(t.TempDir(), "store.json")
	if err := os.WriteFile(storePath, []byte(`{"passwordHash":"x","payers":[]}`), 0o600); err != nil {
		t.Fatal(err)
	}
	read := func() map[string]any {
		var v map[string]any
		b, _ := os.ReadFile(storePath)
		if err := json.Unmarshal(b, &v); err != nil {
			t.Fatal(err)
		}
		return v
	}
	if err := setTor(false); err != nil {
		t.Fatal(err)
	}
	if v := read(); v["torOff"] != true || v["passwordHash"] != "x" {
		t.Fatalf("Regular: %v", v)
	}
	if info, _ := os.Stat(storePath); info.Mode().Perm() != 0o600 {
		t.Errorf("the store became %v", info.Mode().Perm())
	}
	if err := setTor(true); err != nil {
		t.Fatal(err)
	}
	if v := read(); v["torOff"] != nil || v["passwordHash"] != "x" {
		t.Fatalf("Enhanced: %v", v)
	}
	// The engine holds store.lock while it runs.
	lock, err := os.OpenFile(strings.TrimSuffix(storePath, ".json")+".lock", os.O_RDWR, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer lock.Close()
	if err := syscall.Flock(int(lock.Fd()), syscall.LOCK_EX); err != nil {
		t.Fatal(err)
	}
	if err := setTor(false); err == nil || !strings.Contains(err.Error(), "in use") {
		t.Errorf("wrote a store the engine holds: %v", err)
	}
	if read()["torOff"] != nil {
		t.Error("the held store changed")
	}
}

func TestTorDaemonIsLoopbackOnlyAndUnprivileged(t *testing.T) {
	c := torConfig()
	for _, want := range []string{"SocksPort 127.0.0.1:9050\n", "DataDirectory " + torHome + "\n"} {
		if !strings.Contains(c, want) {
			t.Errorf("torrc lacks %q", want)
		}
	}
	for _, not := range []string{"ORPort", "ExitRelay", "ControlPort", "0.0.0.0"} {
		if strings.Contains(c, not) {
			t.Errorf("torrc has %q", not)
		}
	}
	p := torLaunchdPlist()
	for _, want := range []string{"<string>" + torLabel + "</string>", "<string>" + torUser + "</string>",
		"<string>" + torBin + "</string>", "<string>" + torrc + "</string>", "<key>Core</key><integer>0</integer>"} {
		if !strings.Contains(p, want) {
			t.Errorf("Tor's plist lacks %q", want)
		}
	}
}

// The Tor expert bundle unpacks every entry as 0700 or 0600, root-owned.
func TestReadableByAllOpensTheTorBundleToItsAccount(t *testing.T) {
	dir := t.TempDir()
	if err := os.MkdirAll(filepath.Join(dir, "tor"), 0o700); err != nil {
		t.Fatal(err)
	}
	files := map[string]os.FileMode{"tor/tor": 0o700, "data/geoip": 0o600}
	for name, mode := range files {
		p := filepath.Join(dir, name)
		if err := os.MkdirAll(filepath.Dir(p), 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, nil, mode); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.Symlink("tor", filepath.Join(dir, "link")); err != nil {
		t.Fatal(err)
	}
	if err := readableByAll(dir); err != nil {
		t.Fatal(err)
	}
	want := map[string]os.FileMode{"tor": 0o755, "data": 0o755, "tor/tor": 0o755, "data/geoip": 0o644}
	for name, mode := range want {
		info, err := os.Stat(filepath.Join(dir, name))
		if err != nil {
			t.Fatal(err)
		}
		if got := info.Mode().Perm(); got != mode {
			t.Errorf("%s: mode %o, want %o", name, got, mode)
		}
	}
}
