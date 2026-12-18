// Orvo: one set of timings and curves for every animation in the app, and the "Reduce motion"
// switch. Everything moves with transforms and opacity only (cheap on any graphics card), nothing
// takes longer than 300 ms, and nothing blocks clicks while it moves.

import { get, writable } from "svelte/store";

export const EASE = "cubic-bezier(0.65, 0, 0.35, 1)"; // starts slow, speeds up, ends slow
export const EASE_OUT = "cubic-bezier(0.22, 1, 0.36, 1)"; // quick start, soft landing
export const SPRING = "cubic-bezier(0.34, 1.56, 0.64, 1)"; // lands with a small bounce
export const FAST = 120;
export const MED = 220;
export const SLOW = 280;
export const PANEL_MS = 300; // the actions panel and the pad above it move together

// "system" follows the computer's own setting (Windows: Settings > Accessibility > Visual effects).
export type MotionChoice = "system" | "on" | "off";
function saved(): MotionChoice {
	try {
		const v = localStorage.getItem("orvo-motion");
		if (v == "on" || v == "off") return v;
	} catch {}
	return "system";
}
export const motionChoice = writable<MotionChoice>(saved());
const systemReduced = globalThis.matchMedia?.("(prefers-reduced-motion: reduce)");
export const reduced = writable(false);
function apply() {
	const choice = get(motionChoice);
	const off = choice == "off" || (choice == "system" && !!systemReduced?.matches);
	reduced.set(off);
	if (off) document.documentElement.dataset.motion = "reduce";
	else delete document.documentElement.dataset.motion;
}
motionChoice.subscribe((choice) => {
	try {
		localStorage.setItem("orvo-motion", choice);
	} catch {}
	apply();
});
systemReduced?.addEventListener?.("change", apply);

// "Reduced" keeps things readable instead of teleporting them: everything still moves, briefly.
const SHORT = 90;
/** A duration that respects "Reduced". */
export const dur = (ms: number) => (get(reduced) ? Math.min(ms, SHORT) : ms);

// Linux only: the window is being drawn without the graphics card (see Settings). Moving a whole
// page costs too much then, so the big movements become short fades.
export const lite = writable(false);
export type GfxState = { choice: boolean; on: boolean; trial: boolean; compositing: boolean; direct: boolean };
export const gfx = writable<GfxState | null>(null);
import("@tauri-apps/api/core")
	.then(({ invoke }) => invoke<GfxState>("orvo_gfx_state"))
	.then((state) => {
		gfx.set(state);
		lite.set(!!state && !(state.on && state.compositing));
	})
	.catch(() => {});

/** Plays keyframes on an element (nothing when motion is reduced). */
export function play(node: Element | null | undefined, keyframes: Keyframe[] | PropertyIndexedKeyframes, ms = MED, easing = EASE): Animation | null {
	if (!node) return null;
	try {
		return node.animate(keyframes, { duration: dur(ms), easing });
	} catch {
		return null;
	}
}

/** Use as `use:replay={value}`: a quick fade each time the value changes (content swapped in place). */
export function replay(node: HTMLElement, _value: unknown) {
	return {
		update() {
			play(node, [{ opacity: 0.35 }, { opacity: 1 }], FAST, "ease-out");
		},
	};
}

// A box that just got its action plays a small "landed" pop, except when whole pages change or
// boxes trade places (those have their own motion).
let quietUntil = 0;
export const quietLanding = (ms = 400) => (quietUntil = performance.now() + ms);
export const landingQuiet = () => performance.now() < quietUntil;

/** Svelte transition: pop-ups and menus grow in slightly from 96 %. */
export function pop(_node: Element, { duration = FAST }: { duration?: number } = {}) {
	return {
		duration: dur(duration),
		css: (t: number) => `opacity: ${t}; scale: ${0.96 + 0.04 * t}`,
	};
}

const inOut = (t: number) => (t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2);
/** Svelte transition: a page sliding in from / out to one side (dir 1 = from the right). */
export function pageSlide(_node: Element, { dir = 1, out = false, duration = 260 }: { dir?: number; out?: boolean; duration?: number } = {}) {
	if (get(lite)) return out ? { duration: 0 } : { duration: dur(110), css: (t: number) => `opacity: ${0.4 + 0.6 * t}` };
	return {
		duration: dur(duration),
		easing: inOut,
		css: (t: number) => `opacity: ${t}; transform: translateX(${(out ? -dir : dir) * (1 - t) * 14}%)`,
	};
}

/** Svelte transitions: a menu opening out of its top-left corner, and folding back into it. */
export function cornerOpen(_node: Element, { duration = 150 }: { duration?: number } = {}) {
	const ease = (t: number) => 1 - Math.pow(1 - t, 3);
	return { duration: dur(duration), css: (t: number) => `transform-origin: 0 0; transform: scale(${0.15 + 0.85 * ease(t)}); opacity: ${Math.min(1, t * 2.5)}` };
}
export function cornerClose(_node: Element, { duration = 90 }: { duration?: number } = {}) {
	return { duration: dur(duration), css: (t: number) => `transform-origin: 0 0; transform: scale(${0.3 + 0.7 * t}); opacity: ${t}` };
}

// While a whole page is sliding, nothing else should ask for a redraw: slider positions and box
// pictures wait these few frames and land right after.
let holdUntil = 0;
/** Marks the next `ms` as "a page is moving". */
export const hold = (ms = 300) => (holdUntil = Math.max(holdUntil, performance.now() + dur(ms) + 20));
export const moving = () => performance.now() < holdUntil;
/** Resolves at once, or as soon as the page that is moving has landed. */
export function calm(): Promise<void> {
	const left = holdUntil - performance.now();
	return left > 0 ? new Promise((done) => setTimeout(done, left)) : Promise.resolve();
}
