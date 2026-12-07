//go:build linux

package main

// Linux audio levels through PipeWire / PulseAudio, using pactl (pipewire-pulse provides it).
// Like the Windows version, everything runs on one worker: while the slider moves only the newest
// level is applied, so a fast slide never queues up a backlog of pactl calls.

import (
	"encoding/json"
	"fmt"
	"log"
	"os"
	"os/exec"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
)

const (
	volMaster = iota
	volApp
	volMic
)

// the virtual mic Orvo Studio makes: never offered as a "mic" to set the level of
const orvoVirtualMic = "orvo_virtual_mic"

type volReq struct {
	kind  int
	app   string
	dev   string // chosen speakers / mic (PipeWire node name); "" = the default
	level float32
	get   chan float32
	list  chan []string
	devs  chan []audioDev
	mic   bool
}

var (
	volOnce sync.Once
	volMu   sync.Mutex
	volNext *volReq
	volWake = make(chan struct{}, 1)
	volCall = make(chan *volReq, 4)
)

func startVol() { volOnce.Do(func() { go volWorker() }) }

func appKey(app string) string {
	return strings.TrimSuffix(strings.ToLower(strings.TrimSpace(app)), ".exe")
}

func setVolume(kind int, app, dev string, level float32) {
	startVol()
	volMu.Lock()
	volNext = &volReq{kind: kind, app: app, dev: dev, level: level}
	volMu.Unlock()
	select {
	case volWake <- struct{}{}:
	default:
	}
}

// getVolume reads a level (0..1); ok is false if it could not be read.
func getVolume(kind int, app, dev string) (float32, bool) {
	startVol()
	r := &volReq{kind: kind, app: app, dev: dev, get: make(chan float32, 1)}
	volCall <- r
	select {
	case v := <-r.get:
		return v, v >= 0
	case <-time.After(800 * time.Millisecond):
		return 0, false
	}
}

// listApps returns the programs that are playing sound now (e.g. "firefox", "spotify").
func listApps() []string {
	startVol()
	r := &volReq{list: make(chan []string, 1)}
	volCall <- r
	select {
	case l := <-r.list:
		return l
	case <-time.After(1500 * time.Millisecond):
		return nil
	}
}

// listAudioDevices returns the speakers (mic == false) or microphones that are there now.
func listAudioDevices(mic bool) []audioDev {
	startVol()
	r := &volReq{devs: make(chan []audioDev, 1), mic: mic}
	volCall <- r
	select {
	case l := <-r.devs:
		return l
	case <-time.After(1500 * time.Millisecond):
		return nil
	}
}

func volWorker() {
	for {
		select {
		case r := <-volCall:
			switch {
			case r.devs != nil:
				r.devs <- devices(r.mic)
			case r.list != nil:
				r.list <- appNames()
			default:
				r.get <- readLevel(r)
			}
		case <-volWake:
			volMu.Lock()
			r := volNext
			volNext = nil
			volMu.Unlock()
			if r != nil {
				if err := applyVolume(r); err != nil {
					log.Println("audio:", err)
				}
			}
		}
	}
}

func pactl(args ...string) ([]byte, error) {
	cmd := exec.Command("pactl", args...)
	cmd.Env = append(os.Environ(), "LC_ALL=C")
	out, err := cmd.Output()
	if err != nil {
		if ee, ok := err.(*exec.ExitError); ok && len(ee.Stderr) > 0 {
			return nil, fmt.Errorf("pactl %s: %s", strings.Join(args, " "), strings.TrimSpace(string(ee.Stderr)))
		}
		return nil, fmt.Errorf("pactl %s: %w", strings.Join(args, " "), err)
	}
	return out, nil
}

type paVolume map[string]struct {
	Value        int    `json:"value"`
	ValuePercent string `json:"value_percent"`
}

type paObject struct {
	Index       int               `json:"index"`
	Name        string            `json:"name"`
	Description string            `json:"description"`
	Properties  map[string]string `json:"properties"`
	Volume      paVolume          `json:"volume"`
}

func paList(what string) []paObject {
	out, err := pactl("-f", "json", "list", what)
	if err != nil {
		log.Println("audio:", err)
		return nil
	}
	var objs []paObject
	if err := json.Unmarshal(out, &objs); err != nil {
		log.Println("audio: reading pactl:", err)
		return nil
	}
	return objs
}

// level of a volume as 0..1 (the loudest channel; 65536 = 100 %)
func (v paVolume) level() float32 {
	best := -1
	for _, ch := range v {
		if ch.Value > best {
			best = ch.Value
		}
	}
	if best < 0 {
		return -1
	}
	l := float32(best) / 65536
	if l > 1 {
		l = 1
	}
	return l
}

// appOf: the program a stream belongs to, as the settings name it.
func appOf(o paObject) string {
	for _, k := range []string{"application.process.binary", "application.name"} {
		if v := o.Properties[k]; v != "" {
			return appKey(filepath.Base(v))
		}
	}
	return ""
}

// orvo's own streams (Orvo Studio and this plugin) are not "apps"
func ownStream(o paObject) bool {
	bin := strings.ToLower(o.Properties["application.process.binary"])
	return strings.Contains(bin, "orvo") || strings.Contains(bin, "ninedeck") ||
		strings.HasPrefix(o.Properties["node.name"], "orvo")
}

func appNames() []string {
	seen := map[string]bool{}
	var names []string
	for _, o := range paList("sink-inputs") {
		if n := appOf(o); n != "" && !ownStream(o) && !seen[n] {
			seen[n] = true
			names = append(names, n)
		}
	}
	sort.Strings(names)
	return names
}

func devices(mic bool) []audioDev {
	what := "sinks"
	if mic {
		what = "sources"
	}
	var out []audioDev
	for _, o := range paList(what) {
		if mic && (o.Properties["device.class"] == "monitor" || strings.HasSuffix(o.Name, ".monitor") || o.Name == orvoVirtualMic) {
			continue
		}
		name := o.Description
		if name == "" {
			name = o.Name
		}
		out = append(out, audioDev{ID: o.Name, Name: name})
	}
	return out
}

// target of a master / mic level: the chosen device while it is there, otherwise the default
func endpoint(kind int, dev string) string {
	def := "@DEFAULT_SINK@"
	what := "sinks"
	if kind == volMic {
		def, what = "@DEFAULT_SOURCE@", "sources"
	}
	if dev == "" {
		return def
	}
	if out, err := pactl("list", "short", what); err == nil {
		for _, line := range strings.Split(string(out), "\n") {
			if f := strings.Fields(line); len(f) > 1 && f[1] == dev {
				return dev
			}
		}
	}
	return def
}

func readLevel(r *volReq) float32 {
	switch r.kind {
	case volMaster, volMic:
		what, verb := "sinks", "get-sink-volume"
		if r.kind == volMic {
			what, verb = "sources", "get-source-volume"
		}
		target := endpoint(r.kind, r.dev)
		if !strings.HasPrefix(target, "@") {
			for _, o := range paList(what) {
				if o.Name == target {
					return o.Volume.level()
				}
			}
			return -1
		}
		out, err := pactl(verb, target)
		if err != nil {
			return -1
		}
		return percentOf(string(out))
	case volApp:
		want := appKey(r.app)
		for _, o := range paList("sink-inputs") {
			if n := appOf(o); n != "" && strings.Contains(n, want) {
				return o.Volume.level()
			}
		}
	}
	return -1
}

// the first "NN%" in pactl's get-*-volume answer
func percentOf(s string) float32 {
	for _, f := range strings.Fields(s) {
		if strings.HasSuffix(f, "%") {
			if p, err := strconv.ParseFloat(strings.TrimSuffix(f, "%"), 32); err == nil {
				l := float32(p / 100)
				if l > 1 {
					l = 1
				}
				return l
			}
		}
	}
	return -1
}

func pct(level float32) string {
	if level < 0 {
		level = 0
	}
	if level > 1 {
		level = 1
	}
	return fmt.Sprintf("%d%%", int(level*100+0.5))
}

func applyVolume(r *volReq) error {
	switch r.kind {
	case volMaster:
		_, err := pactl("set-sink-volume", endpoint(volMaster, r.dev), pct(r.level))
		return err
	case volMic:
		_, err := pactl("set-source-volume", endpoint(volMic, r.dev), pct(r.level))
		return err
	case volApp:
		want := appKey(r.app)
		var last error
		for _, o := range paList("sink-inputs") {
			if n := appOf(o); n != "" && strings.Contains(n, want) {
				if _, err := pactl("set-sink-input-volume", strconv.Itoa(o.Index), pct(r.level)); err != nil {
					last = err
				}
			}
		}
		return last
	}
	return nil
}
