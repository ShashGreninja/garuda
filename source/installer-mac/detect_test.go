// tier: unit
package main

import (
	"slices"
	"strings"
	"testing"
)

func TestParseSwVers(t *testing.T) {
	name, major := parseSwVers("ProductName:\t\tmacOS\nProductVersion:\t\t26.6.2\nBuildVersion:\t\t25G83\n")
	if name != "macOS 26.6.2" || major != 26 {
		t.Fatalf("got %q %d", name, major)
	}
	if _, major := parseSwVers(""); major != 0 {
		t.Fatalf("no output must read as version 0, got %d", major)
	}
}

func TestParseSysctl(t *testing.T) {
	kv := parseSysctl("kern.osrelease: 25.6.0\nmachdep.cpu.brand_string: Apple M3 Pro\nhw.memsize: 38654705664\nhw.optional.arm64: 1\n")
	if kv["machdep.cpu.brand_string"] != "Apple M3 Pro" || kv["hw.memsize"] != "38654705664" || kv["hw.optional.arm64"] != "1" {
		t.Fatalf("got %v", kv)
	}
}

func TestDsclIDsAndFreeID(t *testing.T) {
	ids := parseDsclIDs("_www 70\n_policyengine 400\nroot 0\nbroken\n")
	if !slices.Equal(ids, []int{0, 70, 400}) {
		t.Fatalf("got %v", ids)
	}
	id, err := pickID(map[int]bool{400: true, 399: true})
	if err != nil || id != "398" {
		t.Fatalf("got %s %v", id, err)
	}
	full := map[int]bool{}
	for i := 200; i <= 400; i++ {
		full[i] = true
	}
	if _, err := pickID(full); err == nil {
		t.Fatal("no free number must be an error")
	}
}

func TestHostDirsUseApplicationSupport(t *testing.T) {
	home := "/Users/alice"
	support := home + "/Library/Application Support/"
	got := hostDirs(home, func(p string) bool { return p == support+"BraveSoftware/Brave-Browser" })
	if !slices.Equal(got, []string{support + "BraveSoftware/Brave-Browser/NativeMessagingHosts"}) {
		t.Fatalf("got %v", got)
	}
	if got := hostDirs(home, func(string) bool { return false }); !slices.Equal(got, []string{support + "Google/Chrome/NativeMessagingHosts"}) {
		t.Fatalf("with no browser, Chrome's folder: got %v", got)
	}
}

func TestLaunchdPlist(t *testing.T) {
	p := launchdPlist("sepolia")
	for _, want := range []string{"<string>" + daemonLabel + "</string>", "<string>_policyengine</string>",
		"<string>pe-clients</string>", sockDir + "/engine.sock", "<key>Umask</key><integer>63</integer>",
		"<key>Core</key><integer>0</integer>"} {
		if !strings.Contains(p, want) {
			t.Errorf("plist lacks %q", want)
		}
	}
}
