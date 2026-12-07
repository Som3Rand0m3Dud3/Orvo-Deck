//go:build linux

package main

import (
	"os"
	"os/exec"
	"path/filepath"
)

// mountUF2Drive mounts the pad's update drive (label RPI-RP2 or RP2350) through udisks, the way the
// file manager would; the next look finds it under /run/media.
func mountUF2Drive() {
	for _, label := range []string{"RPI-RP2", "RP2350"} {
		dev, err := filepath.EvalSymlinks(filepath.Join("/dev/disk/by-label", label))
		if err != nil {
			continue
		}
		if _, err := os.Stat(dev); err == nil {
			_ = exec.Command("udisksctl", "mount", "--no-user-interaction", "-b", dev).Run()
		}
	}
}
