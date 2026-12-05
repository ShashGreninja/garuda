// tier: unit
package main

import (
	"archive/tar"
	"archive/zip"
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/klauspost/compress/zstd"
)

type entry struct {
	name, body, link string
	mode             int64
	dir              bool
}

func tarGz(t *testing.T, es ...entry) []byte {
	var buf bytes.Buffer
	gz := gzip.NewWriter(&buf)
	tw := tar.NewWriter(gz)
	for _, e := range es {
		h := &tar.Header{Name: e.name, Mode: e.mode, Size: int64(len(e.body)), Typeflag: tar.TypeReg}
		switch {
		case e.dir:
			h.Typeflag, h.Size = tar.TypeDir, 0
		case e.link != "":
			h.Typeflag, h.Linkname, h.Size = tar.TypeSymlink, e.link, 0
		}
		if err := tw.WriteHeader(h); err != nil {
			t.Fatal(err)
		}
		if h.Size > 0 {
			tw.Write([]byte(e.body))
		}
	}
	tw.Close()
	gz.Close()
	return buf.Bytes()
}

func writeTemp(t *testing.T, name string, b []byte) string {
	p := filepath.Join(t.TempDir(), name)
	if err := os.WriteFile(p, b, 0o600); err != nil {
		t.Fatal(err)
	}
	return p
}

func TestUnpackTarGz(t *testing.T) {
	archive := writeTemp(t, "c.tar.gz", tarGz(t,
		entry{name: "bin/", dir: true, mode: 0o755},
		entry{name: "bin/tool", body: "#!/bin/sh\n", mode: 0o4777}, // setuid and world-writable: both dropped
		entry{name: "lib/data.txt", body: "data", mode: 0o644},     // its folder has no entry of its own
		entry{name: "bin/alias", link: "tool", mode: 0o777},
	))
	dest := filepath.Join(t.TempDir(), "out")
	if err := unpack(archive, dest); err != nil {
		t.Fatal(err)
	}
	info, err := os.Stat(filepath.Join(dest, "bin/tool"))
	if err != nil || info.Mode() != 0o775 {
		t.Fatalf("bin/tool: %v %v, want -rwxrwxr-x", info.Mode(), err)
	}
	if b, _ := os.ReadFile(filepath.Join(dest, "lib/data.txt")); string(b) != "data" {
		t.Fatalf("lib/data.txt = %q", b)
	}
	if l, _ := os.Readlink(filepath.Join(dest, "bin/alias")); l != "tool" {
		t.Fatalf("bin/alias -> %q", l)
	}
	// Unpacking again over the same files works: an update replaces them.
	if err := unpack(archive, dest); err != nil {
		t.Fatalf("second unpack: %v", err)
	}
}

// regression: policy-engine D265
func TestUnpackReplacesRunningExecutable(t *testing.T) {
	sleep, err := exec.LookPath("sleep")
	if err != nil {
		t.Fatal(err)
	}
	executable, err := os.ReadFile(sleep)
	if err != nil {
		t.Fatal(err)
	}
	dest := t.TempDir()
	binary := filepath.Join(dest, "tool")
	if err := os.WriteFile(binary, executable, 0o755); err != nil {
		t.Fatal(err)
	}
	running := exec.Command(binary, "60")
	if err := running.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		_ = running.Process.Kill()
		_ = running.Wait()
	})
	const replacement = "#!/bin/sh\nprintf updated"
	archive := writeTemp(t, "update.tar.gz", tarGz(t, entry{name: "tool", body: replacement, mode: 0o755}))
	if err := unpack(archive, dest); err != nil {
		t.Fatal(err)
	}
	out, err := exec.Command(binary).Output()
	if err != nil || string(out) != "updated" {
		t.Fatalf("updated tool returned %q: %v", out, err)
	}
}

// regression: policy-engine D192
func TestUnpackRefusesToLeaveDest(t *testing.T) {
	for name, e := range map[string]entry{
		"dot-dot path":       {name: "../evil", body: "x", mode: 0o644},
		"absolute symlink":   {name: "a", link: "/etc/shadow", mode: 0o777},
		"escaping symlink":   {name: "d/a", link: "../../etc", mode: 0o777},
		"write through link": {name: "up/evil", body: "x", mode: 0o644},
	} {
		es := []entry{e}
		if name == "write through link" { // a symlink to the parent, then a file through it
			es = []entry{{name: "up", link: "..", mode: 0o777}, e}
		}
		parent := t.TempDir()
		dest := filepath.Join(parent, "out")
		err := unpack(writeTemp(t, "c.tar.gz", tarGz(t, es...)), dest)
		if err == nil {
			t.Errorf("%s: accepted", name)
		}
		if _, err := os.Stat(filepath.Join(parent, "evil")); err == nil {
			t.Errorf("%s: wrote outside dest", name)
		}
	}
}

// Ollama ships only .tar.zst (policy-engine D240).
func TestUnpackTarZst(t *testing.T) {
	gz, _ := gzip.NewReader(bytes.NewReader(tarGz(t, entry{name: "bin/ollama", body: "elf", mode: 0o755})))
	var buf bytes.Buffer
	zw, _ := zstd.NewWriter(&buf)
	io.Copy(zw, gz)
	zw.Close()
	dest := t.TempDir()
	if err := unpack(writeTemp(t, "ollama-linux-amd64.tar.zst", buf.Bytes()), dest); err != nil {
		t.Fatal(err)
	}
	if b, _ := os.ReadFile(filepath.Join(dest, "bin/ollama")); string(b) != "elf" {
		t.Fatalf("bin/ollama = %q", b)
	}
}

func TestUnpackZipAndPlainFile(t *testing.T) {
	var buf bytes.Buffer
	zw := zip.NewWriter(&buf)
	h := &zip.FileHeader{Name: "chrome/headless_shell", Method: zip.Deflate}
	h.SetMode(0o755)
	w, _ := zw.CreateHeader(h)
	w.Write([]byte("elf"))
	zw.Close()
	dest := t.TempDir()
	if err := unpack(writeTemp(t, "b.zip", buf.Bytes()), dest); err != nil {
		t.Fatal(err)
	}
	if info, err := os.Stat(filepath.Join(dest, "chrome/headless_shell")); err != nil || info.Mode()&0o111 == 0 {
		t.Fatalf("zip entry: %v %v", info, err)
	}
	if err := unpack(writeTemp(t, "requirements.lock", []byte("x==1\n")), dest); err != nil {
		t.Fatal(err)
	}
	if b, _ := os.ReadFile(filepath.Join(dest, "requirements.lock")); string(b) != "x==1\n" {
		t.Fatalf("plain file copied as %q", b)
	}
}

// regression: policy-engine D192
func TestComponentChecksTheHash(t *testing.T) {
	body := tarGz(t, entry{name: "cast", body: "#!/bin/sh\n", mode: 0o755})
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { w.Write(body) }))
	defer srv.Close()
	downloads = t.TempDir()
	sum := sha256.Sum256(body)
	dest := filepath.Join(t.TempDir(), "foundry")
	marker := filepath.Join(t.TempDir(), "ran")
	in := &Installer{}
	c := Component{ID: "cast", URL: srv.URL + "/foundry.tar.gz", SHA256: hex.EncodeToString(sum[:]), Dest: dest,
		Run: []string{"/bin/sh", "-c", "echo {dest} > " + marker}}
	if err := in.Component(c); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(dest, "cast")); err != nil {
		t.Fatal("not unpacked:", err)
	}
	if b, _ := os.ReadFile(marker); strings.TrimSpace(string(b)) != dest {
		t.Fatalf("run got %q, want {dest} replaced", b)
	}
	if in.Done.Load() != int64(len(body)) {
		t.Errorf("progress counted %d bytes of %d", in.Done.Load(), len(body))
	}
	if left, _ := os.ReadDir(downloads); len(left) != 0 {
		t.Errorf("the download stayed behind: %v", left)
	}

	c.SHA256, c.Dest = strings.Repeat("0", 64), filepath.Join(t.TempDir(), "bad")
	if err := in.Component(c); err == nil || !strings.Contains(err.Error(), "SHA-256") {
		t.Fatalf("a wrong hash: %v", err)
	}
	if _, err := os.Stat(c.Dest); err == nil {
		t.Error("a file with a wrong hash was unpacked")
	}
	if left, _ := os.ReadDir(downloads); len(left) != 0 {
		t.Errorf("a file with a wrong hash stayed: %v", left)
	}
}

// regression: policy-engine D235
// An offline bundle: the url is a file beside the manifest, checked like a download, and the
// bundle's own file stays.
func TestComponentFromTheBundle(t *testing.T) {
	body := tarGz(t, entry{name: "model_int8.onnx", body: "onnx", mode: 0o644})
	bundle := t.TempDir()
	os.WriteFile(filepath.Join(bundle, "web-model.tar.gz"), body, 0o644)
	downloads = t.TempDir()
	sum := sha256.Sum256(body)
	dest := filepath.Join(t.TempDir(), "web_models")
	in := &Installer{Manifest: Manifest{Dir: bundle}}
	c := Component{ID: "web-model", URL: "web-model.tar.gz", SHA256: hex.EncodeToString(sum[:]), Dest: dest}
	if err := in.Component(c); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(dest, "model_int8.onnx")); err != nil {
		t.Fatal("not unpacked:", err)
	}
	if _, err := os.Stat(filepath.Join(bundle, "web-model.tar.gz")); err != nil {
		t.Error("the bundle's own file was removed")
	}
	c.SHA256, c.Dest = strings.Repeat("0", 64), filepath.Join(t.TempDir(), "bad")
	if err := in.Component(c); err == nil || !strings.Contains(err.Error(), "SHA-256") {
		t.Fatalf("a wrong hash: %v", err)
	}
	c.URL = "missing.tar.gz"
	if err := in.Component(c); err == nil || !strings.Contains(err.Error(), "no missing.tar.gz") {
		t.Fatalf("a missing file: %v", err)
	}
}

// regression: policy-engine D226
// GitHub sends a release file through a redirect to storage named by a random ID.
func TestComponentKeepsTheManifestsFileName(t *testing.T) {
	body := tarGz(t, entry{name: "python/bin/python3.14", body: "elf", mode: 0o755})
	mux := http.NewServeMux()
	mux.HandleFunc("/releases/python.tar.gz", func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, "/storage/4b62478d-0614-4639-9188-9497f7d3e75a?sig=x", http.StatusFound)
	})
	mux.HandleFunc("/storage/", func(w http.ResponseWriter, r *http.Request) { w.Write(body) })
	srv := httptest.NewServer(mux)
	defer srv.Close()
	downloads = t.TempDir()
	sum := sha256.Sum256(body)
	dest := t.TempDir()
	c := Component{ID: "python", URL: srv.URL + "/releases/python.tar.gz", SHA256: hex.EncodeToString(sum[:]), Dest: dest}
	if err := (&Installer{}).Component(c); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(dest, "python/bin/python3.14")); err != nil {
		t.Fatalf("not unpacked: %v", err)
	}
}

func TestPullModelStartsAndStopsOllama(t *testing.T) {
	py, err := exec.LookPath("python3")
	if err != nil {
		t.Skip("python3 serves the fake Ollama")
	}
	dir := t.TempDir()
	os.MkdirAll(filepath.Join(dir, "www/api"), 0o755)
	os.WriteFile(filepath.Join(dir, "www/api/version"), []byte(`{"version":"0"}`), 0o644)
	fake := filepath.Join(dir, "ollama")
	os.WriteFile(fake, []byte(`#!/bin/sh
case $1 in
  serve) exec `+py+` -m http.server --bind 127.0.0.1 --directory `+dir+`/www "${OLLAMA_HOST##*:}" >/dev/null 2>&1 ;;
  pull) echo "$2" > "$OLLAMA_MODELS/pulled" ;;
esac
`), 0o755)
	home := filepath.Join(dir, "models")
	if err := pullModel(fake, home, "qwen3.5:4b"); err != nil {
		t.Fatal(err)
	}
	if b, _ := os.ReadFile(filepath.Join(home, "pulled")); strings.TrimSpace(string(b)) != "qwen3.5:4b" {
		t.Fatalf("pulled %q", b)
	}
}

// regression: policy-engine D228
// Ubuntu 24.04 has only libasound2t64; Debian 12 only libasound2.
func TestPackagesPickTheFirstAvailableAlternative(t *testing.T) {
	has := map[string]bool{"libasound2t64": true, "acl": true}
	defer func(f func(string, string) bool) { available = f }(available)
	available = func(_, name string) bool { return has[name] }
	if p, err := pick("deb", []string{"libasound2t64", "libasound2"}); p != "libasound2t64" || err != nil {
		t.Errorf("got %q, %v", p, err)
	}
	if p, err := pick("deb", []string{"libfoo-new", "acl"}); p != "acl" || err != nil {
		t.Errorf("fell back to %q, %v", p, err)
	}
	if _, err := pick("deb", []string{"a", "b"}); err == nil || !strings.Contains(err.Error(), "none of a, b") {
		t.Errorf("no alternative available: %v", err)
	}
	if p, _ := pick("deb", []string{"unchecked"}); p != "unchecked" {
		t.Error("a single name goes to the package manager as it is")
	}
}

func TestUnknownFamilyIsAnError(t *testing.T) {
	err := (&Installer{}).packages("acl")
	if err == nil || !strings.Contains(err.Error(), "family") {
		t.Fatalf("no family must not mean dnf: %v", err)
	}
}

func TestAccessACL(t *testing.T) {
	b := accessACL(7, 1000, 5, 5, 0)
	if len(b) != 4+5*8 || binary.LittleEndian.Uint32(b) != 2 {
		t.Fatalf("header or size: % x", b)
	}
	type e struct {
		tag, perm uint16
		id        uint32
	}
	want := []e{{1, 7, 0xffffffff}, {2, 5, 1000}, {4, 5, 0xffffffff}, {0x10, 5, 0xffffffff}, {0x20, 0, 0xffffffff}}
	for i, w := range want {
		o := 4 + i*8
		got := e{binary.LittleEndian.Uint16(b[o:]), binary.LittleEndian.Uint16(b[o+2:]), binary.LittleEndian.Uint32(b[o+4:])}
		if got != w {
			t.Errorf("entry %d = %+v, want %+v", i, got, w)
		}
	}
}

func TestOwnerWriteStaysInHome(t *testing.T) {
	home := t.TempDir()
	uid, gid := os.Getuid(), os.Getgid()
	f := filepath.Join(home, ".config/wallet/zkapi-mode.json")
	if err := ownerWrite(home, f, []byte(`{"enabled":true}`), 0o600, uid, gid); err != nil {
		t.Fatal(err)
	}
	if info, _ := os.Stat(filepath.Dir(f)); info.Mode().Perm() != 0o700 {
		t.Errorf("a folder it creates is %v, want 0700", info.Mode().Perm())
	}
	if info, _ := os.Stat(f); info.Mode().Perm() != 0o600 {
		t.Errorf("the file is %v", info.Mode().Perm())
	}
	// A symlink the owner planted can't send the write out of their home.
	outside := t.TempDir()
	os.Symlink(outside, filepath.Join(home, ".config/escape"))
	if err := ownerWrite(home, filepath.Join(home, ".config/escape/x"), nil, 0o600, uid, gid); err == nil {
		t.Error("wrote through a symlink out of home")
	}
	if err := ownerWrite(home, "/etc/x", nil, 0o600, uid, gid); err == nil {
		t.Error("wrote outside home")
	}
	if ents, _ := os.ReadDir(outside); len(ents) != 0 {
		t.Errorf("found %v outside home", ents)
	}
}

// Tor works only once a SOCKS5 CONNECT through it succeeds: a Tor that hasn't bootstrapped
// (it answers with a failure), or none at all, doesn't count.
// regression: policy-engine D232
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
	if !torWorks(fake(0), time.Now().Add(time.Second)) {
		t.Error("a circuit opened, but Tor didn't count as working")
	}
	if torWorks(fake(1), time.Now().Add(time.Second)) {
		t.Error("Tor refused the connection, but counted as working")
	}
	l, _ := net.Listen("tcp", "127.0.0.1:0")
	addr := l.Addr().String()
	l.Close()
	if torWorks(addr, time.Now().Add(time.Second)) || waitTor(addr, 0, io.Discard) {
		t.Error("nothing listens, but Tor counted as working")
	}
}

// regression: policy-engine D266
func TestTorWaitBoundsUnresponsiveHandshake(t *testing.T) {
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	start := time.Now()
	if waitTor(listener.Addr().String(), 75*time.Millisecond, io.Discard) {
		t.Fatal("an unresponsive listener cannot be considered ready")
	}
	if time.Since(start) > time.Second {
		t.Fatal("the SOCKS handshake exceeded the Tor wait deadline")
	}
}

// regression: policy-engine D271
func TestCompletedInstallDropsStagedArchives(t *testing.T) {
	old := downloads
	downloads = filepath.Join(t.TempDir(), ".downloads")
	t.Cleanup(func() { downloads = old })
	stage := filepath.Join(downloads, "stage", "sha", "core.tar.gz")
	if err := os.MkdirAll(filepath.Dir(stage), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(stage, []byte("archive"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := removeStagedArchives(); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(downloads); !os.IsNotExist(err) {
		t.Fatalf("the staged archives were kept after completion: %v", err)
	}
}
