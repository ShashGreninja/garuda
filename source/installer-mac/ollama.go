package main

import (
	"archive/zip"
	"bytes"
	"crypto/sha256"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"strings"
	"syscall"

	"golang.org/x/sys/unix"
)

const ollamaApp = "Ollama.app"
const ollamaExecutable = "Contents/Resources/ollama"

// Install from a ZIP that fetch has already checked against the manifest.
func installOllama(archive, dest string) (err error) {
	installed := filepath.Join(dest, ollamaApp)
	uid := uint32(os.Geteuid())
	same, err := ollamaMatches(archive, installed, uid)
	if err != nil || same {
		return err
	}
	if err := os.MkdirAll(dest, 0o755); err != nil {
		return err
	}
	folder, err := os.Lstat(dest)
	if err != nil {
		return err
	}
	if !folder.IsDir() || !safeOllamaMetadata(folder, uid) {
		return fmt.Errorf("unsafe Ollama install directory %s", dest)
	}
	stage, err := os.MkdirTemp(dest, ".ollama-")
	if err != nil {
		return err
	}
	defer func() {
		if cleanupErr := os.RemoveAll(stage); cleanupErr != nil {
			err = errors.Join(err, fmt.Errorf("cleaning up %s: %w", stage, cleanupErr))
		}
	}()
	if err := unpack(archive, stage); err != nil {
		return err
	}
	app := filepath.Join(stage, ollamaApp)
	info, err := os.Lstat(app)
	if err != nil || !info.IsDir() {
		return fmt.Errorf("archive has no %s directory", ollamaApp)
	}
	info, err = os.Lstat(filepath.Join(app, ollamaExecutable))
	if err != nil || !info.Mode().IsRegular() || info.Mode()&0o100 == 0 {
		return fmt.Errorf("archive has no executable %s/%s", ollamaApp, ollamaExecutable)
	}
	if err := unix.RenameatxNp(unix.AT_FDCWD, app, unix.AT_FDCWD, installed, unix.RENAME_EXCL); err != nil {
		if !errors.Is(err, fs.ErrExist) {
			return fmt.Errorf("placing %s: %w", installed, err)
		}
		// The existing app stays in place if macOS refuses the exchange.
		if err := unix.RenameatxNp(unix.AT_FDCWD, app, unix.AT_FDCWD, installed, unix.RENAME_SWAP); err != nil {
			return fmt.Errorf("replacing %s: %w", installed, err)
		}
	}
	return nil
}

var errOllamaMismatch = errors.New("installed Ollama app differs from the archive")

// Compare the whole app without writing inside it or depending on an earlier install record.
func ollamaMatches(archive, installed string, uid uint32) (bool, error) {
	info, err := os.Lstat(installed)
	if errors.Is(err, fs.ErrNotExist) || err == nil && !info.IsDir() {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	parent, err := os.Lstat(filepath.Dir(installed))
	if err != nil {
		return false, err
	}
	if !parent.IsDir() || !safeOllamaMetadata(parent, uid) {
		return false, fmt.Errorf("unsafe Ollama install directory %s", filepath.Dir(installed))
	}
	z, err := zip.OpenReader(archive)
	if err != nil {
		return false, err
	}
	defer z.Close()
	entries := map[string]*zip.File{".": nil}
	for _, entry := range z.File {
		name, ok := strings.CutPrefix(path.Clean(entry.Name), ollamaApp+"/")
		if !ok || !fs.ValidPath(name) {
			continue
		}
		entries[name] = entry
		// ZIPs may omit directory records.
		for dir := path.Dir(name); dir != "."; dir = path.Dir(dir) {
			if _, exists := entries[dir]; !exists {
				entries[dir] = nil
			}
		}
	}
	executable := entries[ollamaExecutable]
	if executable == nil || !executable.Mode().IsRegular() || executable.Mode()&0o100 == 0 {
		return false, fmt.Errorf("archive has no executable %s/%s", ollamaApp, ollamaExecutable)
	}
	root, err := os.OpenRoot(installed)
	if err != nil {
		return false, err
	}
	defer root.Close()
	err = fs.WalkDir(root.FS(), ".", func(name string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		entry, exists := entries[name]
		if !exists {
			return errOllamaMismatch
		}
		delete(entries, name)
		info, err := d.Info()
		if err != nil {
			return err
		}
		if !safeOllamaMetadata(info, uid) {
			return errOllamaMismatch
		}
		if entry == nil || entry.Mode().IsDir() {
			if d.IsDir() {
				return nil
			}
			return errOllamaMismatch
		}
		if info.Mode().Type() != entry.Mode().Type() || uint64(info.Size()) != entry.UncompressedSize64 ||
			info.Mode().IsRegular() && info.Mode()&0o100 != entry.Mode()&0o100 {
			return errOllamaMismatch
		}
		return matchOllamaEntry(root, name, entry)
	})
	if errors.Is(err, errOllamaMismatch) {
		return false, nil
	}
	return err == nil && len(entries) == 0, err
}

func safeOllamaMetadata(info fs.FileInfo, uid uint32) bool {
	const unsafeMode = 0o022 | fs.ModeSetuid | fs.ModeSetgid | fs.ModeSticky
	return info.Sys().(*syscall.Stat_t).Uid == uid &&
		(info.Mode()&fs.ModeSymlink != 0 || info.Mode()&unsafeMode == 0)
}

func matchOllamaEntry(root *os.Root, name string, entry *zip.File) error {
	expected, err := entry.Open()
	if err != nil {
		return err
	}
	defer expected.Close()
	if entry.Mode()&fs.ModeSymlink != 0 {
		target, err := root.Readlink(name)
		if err != nil {
			return err
		}
		link, err := io.ReadAll(io.LimitReader(expected, 4096))
		if err != nil {
			return err
		}
		if string(link) != target {
			return errOllamaMismatch
		}
		return nil
	}
	if !entry.Mode().IsRegular() {
		return errOllamaMismatch
	}
	actual, err := root.Open(name)
	if err != nil {
		return err
	}
	defer actual.Close()
	want, got := sha256.New(), sha256.New()
	if _, err := io.Copy(want, expected); err != nil {
		return err
	}
	if _, err := io.Copy(got, actual); err != nil {
		return err
	}
	if !bytes.Equal(want.Sum(nil), got.Sum(nil)) {
		return errOllamaMismatch
	}
	return nil
}
