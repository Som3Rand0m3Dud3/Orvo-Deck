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

/** A duration that respects "Reduce motion". */
export const dur = (ms: number) => (get(reduced) ? 0 : ms);

/** Plays keyframes on an element (nothing when motion is reduced). */
export function play(node: Element | null | undefined, keyframes: Keyframe[] | PropertyIndexedKeyframes, ms = MED, easing = EASE): Animation | null {
	if (!node || get(reduced)) return null;
	try {
		return node.animate(keyframes, { duration: ms, easing });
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
	return {
		duration: dur(duration),
		easing: inOut,
		css: (t: number) => `opacity: ${t}; transform: translateX(${(out ? -dir : dir) * (1 - t) * 14}%)`,
	};
}
