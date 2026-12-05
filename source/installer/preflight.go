package main

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"syscall"
)

var libcVersion = regexp.MustCompile(`^glibc ([0-9]+)\.([0-9]+)\b`)

func checkHost(man Manifest) error {
	s := Detect()
	if !s.Has["systemd"] || probeOutput("systemctl", "show", "-p", "Version", "--value") == "" {
		if strings.Contains(strings.ToLower(s.Kernel), "microsoft") {
			return fmt.Errorf("Garuda requires WSL 2 with systemd enabled. Set systemd=true under [boot] in /etc/wsl.conf, run wsl.exe --shutdown from PowerShell, then reopen the distro and retry")
		}
		return fmt.Errorf("Garuda requires a running systemd service manager on Linux")
	}
	version := probeOutput("getconf", "GNU_LIBC_VERSION")
	if err := checkPlatform(s, version); err != nil {
		return err
	}
	for _, tool := range []string{"getent", "groupadd", "useradd", "gpasswd", "runuser", map[string]string{"deb": "apt-get", "rpm": "dnf"}[s.Family]} {
		if _, err := exec.LookPath(tool); err != nil {
			return fmt.Errorf("required system command %s is missing", tool)
		}
	}
	for _, dir := range []string{"/opt", binDir} {
		if err := checkInstallFS(dir); err != nil {
			return err
		}
	}
	var required []Component
	for _, c := range man.Components {
		if len(c.When) == 0 {
			required = append(required, c)
		}
	}
	return checkDisk(required)
}

func checkPlatform(s System, version string) error {
	if s.Arch != "amd64" {
		return fmt.Errorf("Garuda requires x86-64 Linux (detected %s)", s.Arch)
	}
	if s.Family != "deb" && s.Family != "rpm" {
		return fmt.Errorf("Garuda requires a Debian- or Fedora-family distribution (detected %s)", s.Distro)
	}
	m := libcVersion.FindStringSubmatch(version)
	if len(m) != 3 {
		return fmt.Errorf("Garuda requires glibc 2.35 or later")
	}
	major, _ := strconv.Atoi(m[1])
	minor, _ := strconv.Atoi(m[2])
	if major < 2 || (major == 2 && minor < 35) {
		return fmt.Errorf("Garuda requires glibc 2.35 or later (detected %s)", version)
	}
	if s.Landlock < 4 {
		return fmt.Errorf("Garuda requires Landlock ABI 4 or later for network isolation (detected %d). Boot a kernel with Landlock enabled and ABI 4 support (Linux 6.7 or later), or update WSL 2 and restart it", s.Landlock)
	}
	return nil
}

func checkInstallFS(dir string) error {
	var fs syscall.Statfs_t
	if err := syscall.Statfs(dir, &fs); err != nil {
		return fmt.Errorf("check installation filesystem %s: %w", dir, err)
	}
	const readOnlyNoSuidOrNoExec = 1 | 2 | 8 // Linux statvfs mount flags
	switch uint32(fs.Type) {
	case 0x01021997, 0x786f4256, 0x517b, 0xff534d42, 0x6969: // 9p, vboxsf, SMB, CIFS, NFS
		return fmt.Errorf("%s must be on a native Linux filesystem with POSIX ACLs and setgid support", dir)
	}
	if fs.Flags&readOnlyNoSuidOrNoExec != 0 {
		return fmt.Errorf("%s must be writable and allow setgid execution", dir)
	}
	return nil
}

func checkTargetACL() error {
	if _, uid, _, err := ownerHome(or(os.Getenv("SUDO_USER"), os.Getenv("USER"))); err == nil && uid != 0 {
		for _, dir := range []string{"/opt", binDir} {
			f, err := os.CreateTemp(dir, ".garuda-acl-*")
			if err != nil {
				return err
			}
			err = f.Chmod(0o750 | os.ModeSetgid)
			if err == nil {
				err = syscall.Setxattr(f.Name(), "system.posix_acl_access", accessACL(7, uint32(uid), 5, 5, 0), 0)
			}
			if err == nil {
				var info os.FileInfo
				info, err = f.Stat()
				if err == nil && info.Mode()&os.ModeSetgid == 0 {
					err = fmt.Errorf("filesystem cleared the setgid bit")
				}
			}
			f.Close()
			os.Remove(f.Name())
			if err != nil {
				return fmt.Errorf("%s does not support the required setgid mode and POSIX ACLs: %w", dir, err)
			}
		}
		return nil
	}
	return fmt.Errorf("run Garuda as the Linux user who will own the wallet, using sudo when prompted")
}

func checkDisk(selected []Component) error {
	return checkDiskWithSwap(selected, 0)
}

func checkDiskWithSwap(selected []Component, swapMiB int) error {
	type volume struct {
		path string
		need int
	}
	volumes := map[uint64]volume{}
	charge := func(path string, size int) error {
		var st syscall.Stat_t
		for {
			err := syscall.Stat(path, &st)
			if err == nil {
				break
			}
			if !os.IsNotExist(err) || filepath.Dir(path) == path {
				return fmt.Errorf("cannot check free space at %s: %w", path, err)
			}
			path = filepath.Dir(path)
		}
		v, exists := volumes[st.Dev]
		if !exists {
			v = volume{path: path, need: 256}
		}
		v.need += size
		volumes[st.Dev] = v
		return nil
	}
	if len(selected) == 0 {
		return nil
	}
	for _, path := range []string{InstallRoot, "/var", binDir} {
		if err := charge(path, 256); err != nil {
			return err
		}
	}
	if swapMiB > 0 {
		if err := charge("/var/tmp", swapMiB); err != nil {
			return err
		}
	}
	// Compressed source, extraction, and the wheels plus their installed copies can
	// coexist. Model sizes already describe their final on-disk footprint.
	for _, c := range selected {
		path, size := or(c.Dest, InstallRoot), c.SizeMB
		switch {
		case c.URL != "":
			if err := charge(InstallRoot, c.SizeMB); err != nil {
				return err
			}
			size *= 2
		case len(c.Packages) != 0:
			if err := charge("/var", c.SizeMB); err != nil {
				return err
			}
			path = "/usr"
		}
		if err := charge(path, size); err != nil {
			return err
		}
	}
	for _, v := range volumes {
		if free := diskFreeMB(v.path); free < v.need {
			return fmt.Errorf("installation needs about %d MiB free on the filesystem at %s (available %d MiB)", v.need, v.path, free)
		}
	}
	return nil
}

func acquireInstallLock() (*os.File, error) {
	f, err := os.OpenFile("/run/garuda-install.lock", os.O_CREATE|os.O_RDWR, 0o600)
	if err != nil {
		return nil, err
	}
	if err := syscall.Flock(int(f.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		f.Close()
		return nil, fmt.Errorf("another Garuda install or uninstall is running: %w", err)
	}
	return f, nil
}

func probeOutput(name string, args ...string) string {
	out, err := exec.Command(name, args...).Output()
	if err != nil {
		return ""
	}
	return strings.TrimSpace(string(out))
}
