//go:build !linux

package main

// Windows and macOS open a new USB drive by themselves.
func mountUF2Drive(chip string) (string, error) {
	return "", nil
}
