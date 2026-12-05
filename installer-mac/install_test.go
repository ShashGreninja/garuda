// tier: unit
package main

import (
	"archive/tar"
	"archive/zip"
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io/fs"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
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

// regression: policy-engine D246
func TestInstallBundleComponentChecksChecksumAndKeepsSource(t *testing.T) {
	bundle := t.TempDir()
	oldDownloads := downloads
	downloads = filepath.Join(t.TempDir(), "downloads")
	t.Cleanup(func() { downloads = oldDownloads })
	data := tarGz(t, entry{name: "installed", mode: 0o644, body: "payload"})
	archive := filepath.Join(bundle, "component.tar.gz")
	if err := os.WriteFile(archive, data, 0o600); err != nil {
		t.Fatal(err)
	}
	dest := filepath.Join(t.TempDir(), "install")
	in := Installer{Manifest: Manifest{Dir: bundle}}
	component := Component{ID: "component", URL: filepath.Base(archive), Dest: dest, SHA256: strings.Repeat("0", 64)}
	if err := in.Component(component); err == nil || !strings.Contains(err.Error(), "SHA-256") {
		t.Fatalf("bad checksum: %v", err)
	}
	if _, err := os.Stat(dest); !os.IsNotExist(err) {
		t.Fatalf("checksum failure wrote to the install destination: %v", err)
	}
	component.SHA256 = fmt.Sprintf("%x", sha256.Sum256(data))
	for range 2 {
		if err := in.Component(component); err != nil {
			t.Fatal(err)
		}
	}
	if got, err := os.ReadFile(filepath.Join(dest, "installed")); string(got) != "payload" || err != nil {
		t.Fatalf("installed payload = %q, %v", got, err)
	}
	if got, err := os.ReadFile(archive); !bytes.Equal(got, data) || err != nil {
		t.Fatalf("bundle archive changed: %v", err)
	}
}

// regression: policy-engine D253
func TestOllamaComponentReusesMatchingAppAndRepairsDifferences(t *testing.T) {
	bundle := t.TempDir()
	dest := t.TempDir()
	oldDownloads := downloads
	downloads = t.TempDir()
	t.Cleanup(func() { downloads = oldDownloads })

	archive := filepath.Join(bundle, "Ollama-darwin.zip")
	app := filepath.Join(dest, ollamaApp)
	binary := filepath.Join(app, ollamaExecutable)
	in := Installer{Manifest: Manifest{Dir: bundle}}
	component := Component{ID: "ollama", URL: filepath.Base(archive), Dest: dest}
	writeBundle := func(body string) {
		t.Helper()
		var buf bytes.Buffer
		zw := zip.NewWriter(&buf)
		for _, file := range []struct {
			name, body string
			mode       fs.FileMode
		}{
			{ollamaApp + "/" + ollamaExecutable, body, 0o755},
			{ollamaApp + "/Contents/Resources/library", "lib", 0o644},
			{ollamaApp + "/Contents/Resources/link", "library", fs.ModeSymlink | 0o777},
		} {
			h := &zip.FileHeader{Name: file.name}
			h.SetMode(file.mode)
			w, err := zw.CreateHeader(h)
			if err != nil {
				t.Fatal(err)
			}
			if _, err := w.Write([]byte(file.body)); err != nil {
				t.Fatal(err)
			}
		}
		if err := zw.Close(); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(archive, buf.Bytes(), 0o600); err != nil {
			t.Fatal(err)
		}
		component.SHA256 = fmt.Sprintf("%x", sha256.Sum256(buf.Bytes()))
	}
	install := func() os.FileInfo {
		t.Helper()
		if err := in.Component(component); err != nil {
			t.Fatal(err)
		}
		info, err := os.Stat(binary)
		if err != nil {
			t.Fatal(err)
		}
		return info
	}
	models := filepath.Join(dest, "models")
	if err := os.Mkdir(models, 0o755); err != nil {
		t.Fatal(err)
	}
	model := filepath.Join(models, "downloaded")
	if err := os.WriteFile(model, []byte("model"), 0o600); err != nil {
		t.Fatal(err)
	}

	writeBundle("v1")
	first := install()
	component.Version = "another Garuda release"
	if next := install(); !os.SameFile(first, next) {
		t.Fatal("a matching Ollama app was replaced")
	}
	checksum := component.SHA256
	component.SHA256 = strings.Repeat("0", 64)
	if err := in.Component(component); err == nil || !strings.Contains(err.Error(), "SHA-256") {
		t.Fatalf("reuse with wrong archive checksum: %v", err)
	}
	component.SHA256 = checksum

	for _, corrupt := range []func() error{
		func() error { return os.WriteFile(binary, []byte("vX"), 0o755) },
		func() error { return os.Chmod(binary, 0o777) },
		func() error { return os.Remove(filepath.Join(app, "Contents/Resources/library")) },
		func() error { return os.WriteFile(filepath.Join(app, "unexpected"), nil, 0o644) },
	} {
		if err := corrupt(); err != nil {
			t.Fatal(err)
		}
		next := install()
		if os.SameFile(first, next) {
			t.Fatal("a changed Ollama app was reused")
		}
		first = next
	}
	writeBundle("v2")
	install()
	if got, err := os.ReadFile(binary); err != nil || string(got) != "v2" {
		t.Fatalf("after upgrade, Ollama binary = %q, %v", got, err)
	}
	if got, err := os.ReadFile(model); err != nil || string(got) != "model" {
		t.Fatalf("after upgrade, model = %q, %v", got, err)
	}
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

func TestACLEntryLetsOnlyTheOwnerRun(t *testing.T) {
	if got := aclEntry("alice"); got != "user:alice allow read,execute" {
		t.Fatalf("got %q", got)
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

// regression: I62
func TestPutReplacesAFileWithANewOne(t *testing.T) {
	dir := t.TempDir()
	root, err := os.OpenRoot(dir)
	if err != nil {
		t.Fatal(err)
	}
	defer root.Close()
	if err := put(root, "bin/python", 0o755, "", strings.NewReader("old")); err != nil {
		t.Fatal(err)
	}
	before, _ := os.Stat(filepath.Join(dir, "bin/python"))
	if err := put(root, "bin/python", 0o755, "", strings.NewReader("new")); err != nil {
		t.Fatal(err)
	}
	after, _ := os.Stat(filepath.Join(dir, "bin/python"))
	// A new file, not the old one truncated: macOS keeps a code signature per vnode.
	if os.SameFile(before, after) {
		t.Error("the re-run rewrote the old file in place")
	}
	if b, _ := os.ReadFile(filepath.Join(dir, "bin/python")); string(b) != "new" {
		t.Errorf("content is %q", b)
	}
	if after.Mode().Perm() != 0o755 {
		t.Errorf("mode is %v", after.Mode().Perm())
	}
	if ents, _ := os.ReadDir(filepath.Join(dir, "bin")); len(ents) != 1 {
		t.Errorf("left %v behind", ents)
	}
}

// regression: policy-engine D223 (Linux D197)
// GitHub sends a release file through a redirect to storage named by a random ID.
func TestComponentKeepsTheManifestsFileName(t *testing.T) {
	body := tarGz(t, entry{name: "python/bin/python3.14", body: "macho", mode: 0o755})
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
