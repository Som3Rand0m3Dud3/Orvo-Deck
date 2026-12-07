//go:build !windows && !linux

package main

import "strings"

const (
	volMaster = iota
	volApp
	volMic
)

// Volume control is Windows and Linux only for now.
func setVolume(kind int, app, dev string, level float32)  {}
func getVolume(kind int, app, dev string) (float32, bool) { return 0, false }
func listApps() []string                                  { return nil }
func listAudioDevices(mic bool) []audioDev                { return nil }

func appKey(app string) string {
	return strings.TrimSuffix(strings.ToLower(strings.TrimSpace(app)), ".exe")
}
