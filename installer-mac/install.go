package main

import (
	"archive/tar"
	"archive/zip"
	"compress/gzip"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"net"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path"
	"path/filepath"
	"strings"
	"sync/atomic"
	"time"
)

// Where components land. The pipeline keeps its own tree at /opt/ef-pipeline, because the wallet
// starts the pipeline only from there (wallet/src/helper.rs INSTALL).
var downloads = InstallRoot + "/.downloads" // a var so tests can download elsewhere

const (
	recordPath = InstallRoot + "/install.json"
	// Ollama-darwin.zip holds Ollama.app; its command-line binary sits in the bundle (Metal built in).
	ollamaBin  = InstallRoot + "/ollama/Ollama.app/Contents/Resources/ollama"
	ollamaHome = InstallRoot + "/ollama/models"
)

// Installer does a real install. Its fields are the choices the UI settled; Done counts the bytes
// of the current component, which the UI reads on every tick.
type Installer struct {
	Manifest Manifest
	Plan     Plan
	Arch     string // "arm64" or "amd64": what the manifest's `arch` selects on
	Owner    string
	Done     atomic.Int64

	hosts        []string // native-host registrations written, kept in the record
	skippedHosts []string // native-host folders macOS refused (no Full Disk Access), shown at the end
}

// Record is what an install leaves in recordPath, so uninstall knows what it wrote.
type Record struct {
	Release     string            `json:"release"`
	Owner       string            `json:"owner"`
	Privacy     string            `json:"privacy"`
	Facts       map[string]string `json:"facts"`
	Components  map[string]string `json:"components"` // id -> version
	NativeHosts []string          `json:"native_hosts"`
	Installed   string            `json:"installed"`
}

// Component installs one component, by its kind.
func (in *Installer) Component(c Component) error {
	in.Done.Store(0)
	switch {
	case c.Model != "":
		return pullModel(ollamaBin, ollamaHome, c.Model)
	}
	file, err := in.fetch(c)
	if err != nil {
		return err
	}
	defer os.RemoveAll(filepath.Dir(file))
	if c.Dest != "" {
		install := unpack
		if c.ID == "ollama" {
			install = installOllama
		}
		if err := install(file, c.Dest); err != nil {
			return fmt.Errorf("%s: %w", c.ID, err)
		}
	}
	if c.ID == zkapiComponentID {
		if err := checkZKAPIBundle(c.Dest); err != nil {
			return fmt.Errorf("%s: %w", c.ID, err)
		}
	}
	if len(c.Run) > 0 {
		argv := make([]string, len(c.Run))
		for i, a := range c.Run {
			argv[i] = strings.NewReplacer("{file}", file, "{dest}", c.Dest).Replace(a)
		}
		if err := run(argv[0], argv[1:]...); err != nil {
			return fmt.Errorf("%s: %w", c.ID, err)
		}
	}
	return nil
}

// fetch downloads c.URL into downloads, hashing as it writes, and keeps the file only if its
// SHA-256 is the manifest's. The file keeps the URL's name, which pip needs for a wheel.
func (in *Installer) fetch(c Component) (string, error) {
	if err := os.MkdirAll(downloads, 0o700); err != nil {
		return "", err
	}
	// The manifest's name, not the final URL's: GitHub redirects a release file to storage
	// whose last path part is a random ID, which would lose ".tar.gz" or ".dmg" (D197, D223).
	u, err := url.Parse(c.URL)
	if err != nil {
		return "", err
	}
	filename := path.Base(u.Path)
	if filename == "." || filename == ".." || filename == "/" {
		return "", fmt.Errorf("%s has no file name", c.ID)
	}
	var body io.ReadCloser
	switch u.Scheme {
	case "":
		if in.Manifest.Dir == "" || c.URL != filename {
			return "", fmt.Errorf("%s must name a file beside the manifest", c.ID)
		}
		body, err = os.Open(filepath.Join(in.Manifest.Dir, filename))
	case "http", "https":
		var resp *http.Response
		resp, err = http.Get(c.URL)
		if err == nil {
			if resp.StatusCode != http.StatusOK {
				resp.Body.Close()
				return "", fmt.Errorf("%s: %s answered %s", c.ID, c.URL, resp.Status)
			}
			body = resp.Body
		}
	default:
		return "", fmt.Errorf("%s has an unsupported URL scheme", c.ID)
	}
	if err != nil {
		return "", fmt.Errorf("%s: %w", c.ID, err)
	}
	defer body.Close()
	dir, err := os.MkdirTemp(downloads, "component-")
	if err != nil {
		return "", err
	}
	name := filepath.Join(dir, filename)
	f, err := os.OpenFile(name, os.O_CREATE|os.O_WRONLY|os.O_EXCL, 0o600)
	if err != nil {
		os.RemoveAll(dir)
		return "", err
	}
	h := sha256.New()
	_, err = io.Copy(io.MultiWriter(f, h, counter{&in.Done}), body)
	if cerr := f.Close(); err == nil {
		err = cerr
	}
	if err == nil && hex.EncodeToString(h.Sum(nil)) != c.SHA256 {
		err = fmt.Errorf("%s: the download's SHA-256 is not the manifest's; nothing from it was installed", c.ID)
	}
	if err != nil {
		os.RemoveAll(dir)
		return "", err
	}
	return name, nil
}

type counter struct{ n *atomic.Int64 }

func (c counter) Write(p []byte) (int, error) { c.n.Add(int64(len(p))); return len(p), nil }

// unpack puts an archive's files under dest (.tar.gz, .tgz or .zip), or a disk image's apps (.dmg);
// any other file is copied in.
// Every path goes through os.Root, so an entry can't write outside dest, and a symlink must point
// inside it. Modes keep only the permission bits, without setuid, setgid or write for others.
func unpack(file, dest string) error {
	if err := os.MkdirAll(dest, 0o755); err != nil {
		return err
	}
	root, err := os.OpenRoot(dest)
	if err != nil {
		return err
	}
	defer root.Close()
	switch {
	case strings.HasSuffix(file, ".dmg"):
		return installDMG(file, dest)
	case strings.HasSuffix(file, ".tar.gz"), strings.HasSuffix(file, ".tgz"):
		f, err := os.Open(file)
		if err != nil {
			return err
		}
		defer f.Close()
		gz, err := gzip.NewReader(f)
		if err != nil {
			return err
		}
		tr := tar.NewReader(gz)
		for {
			h, err := tr.Next()
			if err == io.EOF {
				return nil
			} else if err != nil {
				return err
			}
			if err := put(root, h.Name, h.FileInfo().Mode(), h.Linkname, tr); err != nil {
				return err
			}
		}
	case strings.HasSuffix(file, ".zip"):
		z, err := zip.OpenReader(file)
		if err != nil {
			return err
		}
		defer z.Close()
		for _, e := range z.File {
			r, err := e.Open()
			if err != nil {
				return err
			}
			link := ""
			if e.Mode()&fs.ModeSymlink != 0 {
				b, _ := io.ReadAll(io.LimitReader(r, 4096))
				link = string(b)
			}
			err = put(root, e.Name, e.Mode(), link, r)
			r.Close()
			if err != nil {
				return err
			}
		}
		return nil
	default:
		f, err := os.Open(file)
		if err != nil {
			return err
		}
		defer f.Close()
		return put(root, filepath.Base(file), 0o644, "", f)
	}
}

// installDMG mounts a disk image read-only and out of Finder's sight, copies each top-level .app
// into dest with ditto (which keeps the bundle's code signature and extended attributes), and
// unmounts it. A disk image's own checks (its signature, Gatekeeper on first open) still apply.
func installDMG(file, dest string) error {
	mnt, err := os.MkdirTemp("", "garuda-dmg-")
	if err != nil {
		return err
	}
	defer os.Remove(mnt)
	if err := run("hdiutil", "attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint", mnt, file); err != nil {
		return err
	}
	defer func() { _ = run("hdiutil", "detach", "-quiet", mnt) }()
	apps, _ := filepath.Glob(filepath.Join(mnt, "*.app"))
	if len(apps) == 0 {
		return fmt.Errorf("%s holds no app", filepath.Base(file))
	}
	for _, app := range apps {
		if err := run("ditto", app, filepath.Join(dest, filepath.Base(app))); err != nil {
			return err
		}
	}
	return nil
}

func put(root *os.Root, name string, mode fs.FileMode, link string, r io.Reader) error {
	if !filepath.IsLocal(name) { // "../x" and "/x" mean a broken or tampered archive: stop
		return fmt.Errorf("archive entry %q leaves the install folder", name)
	}
	if name = path.Clean(name); name == "." {
		return nil
	}
	if err := root.MkdirAll(path.Dir(name), 0o755); err != nil && path.Dir(name) != "." {
		return err
	}
	perm := mode.Perm() &^ 0o002
	switch {
	case mode.IsDir():
		return root.MkdirAll(name, perm|0o700)
	case mode&fs.ModeSymlink != 0:
		if filepath.IsAbs(link) || !filepath.IsLocal(path.Join(path.Dir(name), link)) {
			return fmt.Errorf("archive link %q -> %q leaves the install folder", name, link)
		}
		_ = root.Remove(name)
		return root.Symlink(link, name)
	case mode.IsRegular():
		// Written beside the old file and renamed over it, never truncated in place: macOS caches a
		// binary's code signature per vnode, so rewriting a file that already ran (python3.14 on a
		// re-run) gets the new code killed at start with the old signature.
		tmp := name + ".garuda"
		_ = root.Remove(tmp)
		f, err := root.OpenFile(tmp, os.O_CREATE|os.O_EXCL|os.O_WRONLY, perm)
		if err != nil {
			return err
		}
		_, err = io.Copy(f, r)
		if cerr := f.Close(); err == nil {
			err = cerr
		}
		if err == nil {
			err = root.Chmod(tmp, perm) // OpenFile's mode passes through the umask
		}
		if err == nil {
			err = root.Rename(tmp, name)
		}
		if err != nil {
			_ = root.Remove(tmp)
		}
		return err
	}
	return nil // devices, fifos: never needed, never written
}

// pullModel starts a private Ollama on a free port, pulls the model into home and stops it. The
// wallet starts Ollama only while it runs, so none is left running after the install.
func pullModel(bin, home, model string) error {
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return err
	}
	addr := l.Addr().String()
	l.Close()
	env := append(os.Environ(), "OLLAMA_HOST="+addr, "OLLAMA_MODELS="+home)
	if err := os.MkdirAll(home, 0o755); err != nil {
		return err
	}
	serve := exec.Command(bin, "serve")
	serve.Env = env
	if err := serve.Start(); err != nil {
		return fmt.Errorf("starting ollama: %w", err)
	}
	defer func() { _ = serve.Process.Kill(); _ = serve.Wait() }()
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	for {
		req, _ := http.NewRequestWithContext(ctx, "GET", "http://"+addr+"/api/version", nil)
		if resp, err := http.DefaultClient.Do(req); err == nil {
			resp.Body.Close()
			break
		}
		select {
		case <-ctx.Done():
			return errors.New("ollama didn't start within 30 s")
		case <-time.After(200 * time.Millisecond):
		}
	}
	pull := exec.Command(bin, "pull", model)
	pull.Env = env
	if out, err := pull.CombinedOutput(); err != nil {
		return fmt.Errorf("ollama pull %s: %w: %s", model, err, tail(out))
	}
	return nil
}

// run runs a command and puts the end of its output in the error.
func run(name string, args ...string) error {
	out, err := exec.Command(name, args...).CombinedOutput()
	if err != nil {
		return fmt.Errorf("%s %s: %w: %s", name, strings.Join(args, " "), err, tail(out))
	}
	return nil
}

func tail(b []byte) string {
	s := strings.TrimSpace(string(b))
	if len(s) > 400 {
		s = "…" + s[len(s)-400:]
	}
	return s
}

func (in *Installer) saveRecord(selected []Component) error {
	r := Record{Release: in.Manifest.Release, Owner: in.Owner, Privacy: in.Plan.Privacy,
		Facts: in.Plan.Facts(in.Arch), Components: map[string]string{}, NativeHosts: in.hosts,
		Installed: time.Now().UTC().Format(time.RFC3339)}
	for _, c := range selected {
		r.Components[c.ID] = c.Version
	}
	b, _ := json.MarshalIndent(r, "", "  ")
	return os.WriteFile(recordPath, append(b, '\n'), 0o644)
}

func loadRecord() (Record, error) {
	var r Record
	b, err := os.ReadFile(recordPath)
	if err == nil {
		err = json.Unmarshal(b, &r)
	}
	return r, err
}
