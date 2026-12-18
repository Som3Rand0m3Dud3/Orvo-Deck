//go:build linux

package main

import (
	"bytes"
	"errors"
	"log"
	"os"
	"os/exec"
	"strings"

	"github.com/godbus/dbus/v5"
)

// uf2Label is the name the pad's update drive shows up under.
func uf2Label(chip string) string {
	if chip == "RP2350" {
		return "RP2350"
	}
	return "RPI-RP2"
}

// mountUF2Drive opens the pad's update drive and returns where it is mounted. Many Linux
// desktops don't open a new USB drive by themselves, so the plugin asks the system's disk
// service (UDisks2) directly, the same way a file manager does when the drive is clicked.
func mountUF2Drive(chip string) (string, error) {
	path, err := mountWithUDisks(uf2Label(chip))
	if err == nil {
		return path, nil
	}
	log.Println("could not open the update drive through UDisks2:", err)
	return mountWithUdisksctl(uf2Label(chip))
}

func mountWithUDisks(label string) (string, error) {
	conn, err := dbus.ConnectSystemBus()
	if err != nil {
		return "", err
	}
	defer conn.Close()

	const service = "org.freedesktop.UDisks2"
	var objects map[dbus.ObjectPath]map[string]map[string]dbus.Variant
	err = conn.Object(service, "/org/freedesktop/UDisks2").Call("org.freedesktop.DBus.ObjectManager.GetManagedObjects", 0).Store(&objects)
	if err != nil {
		return "", err
	}
	for path, interfaces := range objects {
		block, ok := interfaces[service+".Block"]
		if !ok {
			continue
		}
		if l, _ := block["IdLabel"].Value().(string); l != label {
			continue
		}
		filesystem, ok := interfaces[service+".Filesystem"]
		if !ok {
			continue
		}
		// already open (the desktop or the user got there first)
		if points, ok := filesystem["MountPoints"].Value().([][]byte); ok && len(points) > 0 {
			return string(bytes.TrimRight(points[0], "\x00")), nil
		}
		var mounted string
		err := conn.Object(service, path).Call(service+".Filesystem.Mount", 0, map[string]dbus.Variant{}).Store(&mounted)
		if err != nil {
			return "", err
		}
		return mounted, nil
	}
	return "", errors.New("no drive named " + label)
}

// mountWithUdisksctl is the fallback: the command-line tool, run with a plain environment so
// that libraries bundled with Orvo Studio (AppImage) are not forced onto a system program.
func mountWithUdisksctl(label string) (string, error) {
	device := "/dev/disk/by-label/" + label
	if !fileExists(device) {
		return "", errors.New("no drive named " + label)
	}
	cmd := exec.Command("udisksctl", "mount", "-b", device)
	cmd.Env = nil
	for _, key := range []string{"PATH", "HOME", "USER", "LANG", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"} {
		if value, ok := os.LookupEnv(key); ok {
			cmd.Env = append(cmd.Env, key+"="+value)
		}
	}
	out, err := cmd.CombinedOutput()
	if err != nil {
		return "", errors.New(strings.TrimSpace(string(out)) + ": " + err.Error())
	}
	// "Mounted /dev/sdb1 at /run/media/user/RP2350"
	if i := strings.LastIndex(string(out), " at "); i >= 0 {
		return strings.TrimSpace(strings.TrimSuffix(strings.TrimSpace(string(out)[i+4:]), ".")), nil
	}
	return "", nil
}
