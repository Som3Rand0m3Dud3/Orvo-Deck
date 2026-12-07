//go:build !linux

package main

// mountUF2Drive: Windows and macOS mount the update drive by themselves.
func mountUF2Drive() {}
