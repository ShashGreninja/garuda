package main

import (
	"fmt"
	"os"
)

const launcherTarget = "wallet"

func installLauncher(path string) error {
	err := os.Symlink(launcherTarget, path)
	if os.IsExist(err) {
		if target, readErr := os.Readlink(path); readErr == nil && target == launcherTarget {
			return nil
		}
		return fmt.Errorf("%s already exists. Move it aside, then rerun the installer", path)
	}
	return err
}

func removeLauncher(path string) error {
	if target, err := os.Readlink(path); err == nil && target == launcherTarget {
		return os.Remove(path)
	}
	return nil
}
