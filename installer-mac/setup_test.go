// tier: unit
package main

import (
	"os"
	"path/filepath"
	"reflect"
	"testing"
)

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

