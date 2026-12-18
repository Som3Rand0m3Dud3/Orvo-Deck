package main

// The slider: the pad reports its position ("S1 0-1000"). If one of NineDeck's own slider
// actions (master / app / mic volume) is on it, the plugin sets that level directly, so the
// slider position and the volume always match. Any other plugin's dial action gets the movement
// as dial turns through OpenDeck.

import (
	"encoding/json"
	"fmt"
	"strconv"
	"strings"
	"sync"
	"time"
)

const (
	actMaster = "com.ninedeck.device.mastervolume"
	actApp    = "com.ninedeck.device.appvolume"
	actMic    = "com.ninedeck.device.miclevel"
	// Orvo Soundboard levels: Orvo Studio owns these, the plugin just passes the slider on.
	actSbMic   = "com.ninedeck.device.sbmic"
	actSbSound = "com.ninedeck.device.sbsound"
	actSbPc    = "com.ninedeck.device.sbpc"
)

// Soundboard levels as Orvo Studio last reported them (0-1, 1 = 100 %).
var (
	sbMu     sync.Mutex
	sbLevels = map[string]float32{"mic": 1, "sound": 1, "monitor": 0.6, "master": 1, "pc": 0.6}
)

// sbTarget: who a sounds-volume slider changes the sounds for ("all", "others" or "me").
func sbTarget(a *sliderAction) string {
	t, _ := a.settings["target"].(string)
	if t == "others" || t == "me" {
		return t
	}
	return "all"
}

// sbWhich: the Orvo Studio level a soundboard slider action moves.
func sbWhich(a *sliderAction) string {
	if a.action == actSbMic {
		return "mic"
	}
	if a.action == actSbPc {
		return "pc"
	}
	switch sbTarget(a) {
	case "others":
		return "sound"
	case "me":
		return "monitor"
	}
	return "master"
}

func setSoundboardLevels(levels map[string]*float64) {
	sbMu.Lock()
	defer sbMu.Unlock()
	for k, v := range levels {
		if v != nil {
			sbLevels[k] = float32(*v)
		}
	}
}

type sliderAction struct {
	action   string
	context  string
	settings map[string]any
}

// Everything below is kept per control: "<device>#<encoder position>". On the M1 positions 0 and 1
// are the two sliders and 2 and 3 the two dials; on the 9-key jig position 0 is its one slider.
var (
	slMu       sync.Mutex
	slActions  = map[string]*sliderAction{} // control -> our action on it
	slLast     = map[string]int{}           // slider -> last position (0-1000)
	slNameSent = map[string]string{}
	slKey      = map[string]string{} // slider -> what it controlled last ("action|app")
	slPickup   = map[string]int{}    // slider -> level (0-1000) it must reach to take over
)

func ctl(device string, pos int) string { return device + "#" + strconv.Itoa(pos) }

// encoderPos reads the position out of a context ("<device>.<profile>.Encoder.<pos>.<index>").
func encoderPos(context string) int {
	parts := strings.Split(context, ".")
	for i := 0; i+1 < len(parts); i++ {
		if parts[i] == "Encoder" {
			if n, err := strconv.Atoi(parts[i+1]); err == nil {
				return n
			}
		}
	}
	return 0
}

// sliderCmd writes a slider command in the form the pad's firmware expects.
func sliderCmd(p *pad, cmd string, idx int, val string) {
	if p.m1 {
		p.write(fmt.Sprintf("%s%d %s", cmd, idx+1, val))
		return
	}
	switch cmd { // 9-key jig: one slider, older spellings
	case "N":
		p.write("N1 " + val)
	default:
		p.write(cmd + val)
	}
}

// audioDev is one set of speakers or one microphone, as offered in the action's settings.
type audioDev struct {
	ID   string `json:"id"`
	Name string `json:"name"`
}

// devOf: the speakers / mic chosen for a master volume or mic level action ("" = Windows default).
func devOf(a *sliderAction) string {
	if a.action == actApp {
		return ""
	}
	dev, _ := a.settings["device"].(string)
	return dev
}

func targetKey(a *sliderAction) string {
	app, _ := a.settings["app"].(string)
	if a.action == actSbSound {
		return a.action + "|" + sbTarget(a)
	}
	if dev := devOf(a); dev != "" {
		return a.action + "|" + appKey(app) + "|" + dev
	}
	return a.action + "|" + appKey(app)
}

func levelOf(a *sliderAction) (float32, bool) {
	switch a.action {
	case actMaster:
		return getVolume(volMaster, "", devOf(a))
	case actMic:
		return getVolume(volMic, "", devOf(a))
	case actApp:
		app, _ := a.settings["app"].(string)
		return getVolume(volApp, app, "")
	case actSbMic, actSbSound, actSbPc:
		sbMu.Lock()
		defer sbMu.Unlock()
		v := sbLevels[sbWhich(a)]
		if v > 1 {
			v = 1
		}
		return v, true
	}
	return 0, false
}

// startPickup: the slider now controls something else (another page, or a new action). Instead of
// making the level jump to the slider, the slider only takes over once it passes the current level.
// The pad shows that level as an orange mark on its bar.
func startPickup(p *pad, idx int, a *sliderAction) {
	key := ctl(p.id, idx)
	lvl, ok := levelOf(a)
	slMu.Lock()
	pos, have := slLast[key]
	if !ok || !have {
		delete(slPickup, key)
		slMu.Unlock()
		sliderCmd(p, "G", idx, "-1")
		return
	}
	target := int(lvl*1000 + 0.5)
	if d := target - pos; d >= -15 && d <= 15 {
		delete(slPickup, key)
		slMu.Unlock()
		sliderCmd(p, "G", idx, "-1")
		return
	}
	slPickup[key] = target
	slMu.Unlock()
	sliderCmd(p, "G", idx, strconv.Itoa(target))
}

// Firmware 0.6+ has the slider.
func sliderCount(p *pad) int {
	if p.m1 {
		return p.sliders
	}
	if p.box > 0 && !newer("0.6", p.fw) {
		return 1
	}
	return 0
}

func sliderName(a *sliderAction) string {
	if a == nil {
		return "Slider"
	}
	switch a.action {
	case actMaster:
		return "Master volume"
	case actMic:
		return "Mic level"
	case actSbMic:
		return "Your voice"
	case actSbPc:
		return "PC audio"
	case actSbSound:
		switch sbTarget(a) {
		case "others":
			return "Sounds: others"
		case "me":
			return "Sounds: me"
		}
		return "Soundboard volume"
	case actApp:
		if app, _ := a.settings["app"].(string); app != "" {
			return cleanLabel(strings.TrimSuffix(strings.ToLower(app), ".exe")) + " volume"
		}
		return "App volume"
	}
	return "Slider"
}

func slActionFor(device string, pos int) *sliderAction {
	slMu.Lock()
	defer slMu.Unlock()
	return slActions[ctl(device, pos)]
}

// dialLabel: the short name the pad shows under a dial that carries one of our own actions.
func dialLabel(a *sliderAction) string {
	switch a.action {
	case actMaster:
		return "Master"
	case actMic:
		return "Mic"
	case actSbMic:
		return "Voice"
	case actSbPc:
		return "PC audio"
	case actSbSound:
		return "Sounds"
	case actApp:
		if app, _ := a.settings["app"].(string); app != "" {
			return cleanLabel(strings.TrimSuffix(strings.ToLower(app), ".exe"))
		}
		return "App"
	}
	return ""
}

// Icon the pad draws at the bottom of its level bar: 1 speakers, 2 mic, 3 an app.
func sliderIconOf(a *sliderAction) int {
	if a == nil {
		return 0
	}
	switch a.action {
	case actMaster, actSbSound, actSbPc:
		return 1
	case actMic, actSbMic:
		return 2
	case actApp:
		return 3
	}
	return 0
}

// The level each thing had before the slider first changed it, so removing the slider action
// puts it back (an app turned down doesn't stay quiet forever).
var origLevel = map[string]float32{} // targetKey -> level

func rememberOriginal(a *sliderAction) {
	key := targetKey(a)
	slMu.Lock()
	_, have := origLevel[key]
	slMu.Unlock()
	if have {
		return
	}
	if lvl, ok := levelOf(a); ok {
		slMu.Lock()
		if _, have := origLevel[key]; !have {
			origLevel[key] = lvl
		}
		slMu.Unlock()
	}
}

// actionRemoved: the user deleted a slider action (not just a page change): restore the level.
func actionRemoved(device, action string, settings map[string]any) {
	a := &sliderAction{action: action, settings: settings}
	key := targetKey(a)
	slMu.Lock()
	lvl, have := origLevel[key]
	delete(origLevel, key)
	for k, v := range slKey {
		if v == key && strings.HasPrefix(k, device+"#") {
			delete(slKey, k)
		}
	}
	slMu.Unlock()
	if have {
		applyLevel(a, lvl)
	}
}

func updateSliderName(device string, idx int) {
	p := padByID(device)
	if p == nil || idx >= sliderCount(p) {
		return
	}
	key := ctl(device, idx)
	slMu.Lock()
	a := slActions[key]
	name := sliderName(a)
	same := slNameSent[key] == name
	slNameSent[key] = name
	slMu.Unlock()
	if !same {
		sliderCmd(p, "N", idx, name)
		if !newer("0.9.1", p.fw) {
			sliderCmd(p, "Y", idx, strconv.Itoa(sliderIconOf(a)))
		}
	}
}

// The app's slider bar follows the real one: send the newest position, at most ~30 times a second.
var (
	uiMu    sync.Mutex
	uiLast  = map[string]time.Time{}
	uiTimer = map[string]*time.Timer{}
	uiValue = map[string]int{}
)

func showInApp(device string, idx, v int) {
	key := ctl(device, idx)
	uiMu.Lock()
	defer uiMu.Unlock()
	uiValue[key] = v
	sendNow := func() {
		uiMu.Lock()
		val := uiValue[key]
		uiLast[key] = time.Now()
		uiTimer[key] = nil
		uiMu.Unlock()
		send(map[string]any{"event": "orvoSlider", "payload": map[string]any{"device": device, "index": idx, "value": val}})
	}
	if wait := 33*time.Millisecond - time.Since(uiLast[key]); wait > 0 {
		if uiTimer[key] == nil {
			uiTimer[key] = time.AfterFunc(wait, sendNow)
		}
		return
	}
	uiLast[key] = time.Now()
	go send(map[string]any{"event": "orvoSlider", "payload": map[string]any{"device": device, "index": idx, "value": v}})
}

func sliderMoved(p *pad, idx, v int) {
	key := ctl(p.id, idx)
	showInApp(p.id, idx, v)
	slMu.Lock()
	last, had := slLast[key]
	slLast[key] = v
	a := slActions[key]
	target, picking := slPickup[key]
	if picking && had && ((last-target)*(v-target) <= 0 || abs(v-target) <= 15) {
		delete(slPickup, key) // passed the current level: take over
		picking = false
		go sliderCmd(p, "G", idx, "-1")
	}
	slMu.Unlock()
	if picking {
		return
	}
	if a != nil {
		rememberOriginal(a)
		applyLevel(a, float32(v)/1000)
		return
	}
	slMu.Lock()
	delete(slKey, key) // moved with nothing on it: the next action picks up again
	slMu.Unlock()
	// someone else's dial action: send the movement as dial turns (1 turn = 1 %)
	if had {
		if ticks := v/10 - last/10; ticks != 0 {
			send(map[string]any{"event": "encoderChange", "payload": map[string]any{"device": p.id, "position": idx, "ticks": ticks}})
		}
	}
}

// dialTurned: one of the M1's dials moved by `steps` clicks. With one of our own volume actions on it
// each click is 2 %; anything else gets the clicks as dial turns through OpenDeck.
func dialTurned(p *pad, d, steps int) {
	pos := p.sliders + d
	if a := slActionFor(p.id, pos); a != nil {
		if lvl, ok := levelOf(a); ok {
			rememberOriginal(a)
			lvl += float32(steps) * 0.02
			if lvl < 0 {
				lvl = 0
			}
			if lvl > 1 {
				lvl = 1
			}
			applyLevel(a, lvl)
			p.write(fmt.Sprintf("Q%d %d", d+1, int(lvl*1000+0.5))) // shown on the pad's dial card
			return
		}
	}
	send(map[string]any{"event": "encoderChange", "payload": map[string]any{"device": p.id, "position": pos, "ticks": steps}})
}

func applyLevel(a *sliderAction, level float32) {
	switch a.action {
	case actMaster:
		setVolume(volMaster, "", devOf(a), level)
	case actMic:
		setVolume(volMic, "", devOf(a), level)
	case actApp:
		app, _ := a.settings["app"].(string)
		setVolume(volApp, app, "", level)
	case actSbMic, actSbSound, actSbPc:
		which := sbWhich(a)
		sbMu.Lock()
		sbLevels[which] = level
		sbMu.Unlock()
		send(map[string]any{"event": "orvoSoundboardLevel", "payload": map[string]any{"which": which, "value": level}})
	}
}

// handleActionEvent tracks NineDeck's own slider actions as OpenDeck places and removes them.
func handleActionEvent(msg []byte) {
	var ev struct {
		Event   string `json:"event"`
		Action  string `json:"action"`
		Context string `json:"context"`
		Device  string `json:"device"`
		Payload struct {
			Settings   map[string]any `json:"settings"`
			Controller string         `json:"controller"`
		} `json:"payload"`
	}
	if json.Unmarshal(msg, &ev) != nil || !strings.HasPrefix(ev.Action, "com.ninedeck.device.") {
		return
	}
	// Soundboard keys are played by Orvo Studio itself; they are not slider actions.
	switch ev.Action {
	case "com.ninedeck.device.sound", "com.ninedeck.device.voice", "com.ninedeck.device.voiceoff", "com.ninedeck.device.voicenext", "com.ninedeck.device.voicemute":
		return
	}
	switch ev.Event {
	case "willAppear", "didReceiveSettings":
		a := &sliderAction{action: ev.Action, context: ev.Context, settings: ev.Payload.Settings}
		key := targetKey(a)
		pos := encoderPos(ev.Context)
		slMu.Lock()
		slActions[ctl(ev.Device, pos)] = a
		changed := slKey[ctl(ev.Device, pos)] != key
		slKey[ctl(ev.Device, pos)] = key
		slMu.Unlock()
		if p := padByID(ev.Device); p != nil && pos >= sliderCount(p) {
			kickLabels() // on a dial: its name on the pad comes from the label loop
		} else {
			updateSliderName(ev.Device, pos)
			if changed && ev.Payload.Controller == "Encoder" && p != nil {
				go startPickup(p, pos, a)
			}
		}
		send(map[string]any{"event": "setTitle", "context": ev.Context, "payload": map[string]any{"title": ""}}) // no words unless the user adds them
	case "orvoActionRemoved":
		go actionRemoved(ev.Device, ev.Action, ev.Payload.Settings)
		return
	case "propertyInspectorDidAppear", "sendToPlugin":
		if ev.Action == actApp {
			go func() {
				send(map[string]any{"event": "sendToPropertyInspector", "action": ev.Action, "context": ev.Context,
					"payload": map[string]any{"apps": listApps()}})
			}()
		} else if ev.Action == actMaster || ev.Action == actMic {
			go func() {
				devices := listAudioDevices(ev.Action == actMic)
				if devices == nil {
					devices = []audioDev{}
				}
				send(map[string]any{"event": "sendToPropertyInspector", "action": ev.Action, "context": ev.Context,
					"payload": map[string]any{"devices": devices}})
			}()
		}
		return
	case "willDisappear":
		pos := encoderPos(ev.Context)
		slMu.Lock()
		if cur := slActions[ctl(ev.Device, pos)]; cur != nil && cur.context == ev.Context {
			delete(slActions, ctl(ev.Device, pos))
		}
		slMu.Unlock()
		updateSliderName(ev.Device, pos)
		kickLabels()
	}
	_ = fmt.Sprint
}

func abs(x int) int {
	if x < 0 {
		return -x
	}
	return x
}
