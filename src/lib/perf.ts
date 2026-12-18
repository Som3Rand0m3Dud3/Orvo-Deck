// Orvo: a small recorder for "is it smooth?". Off unless started from Settings; while it runs it
// times every frame and counts what asked for a redraw, then writes a short report.

import { get } from "svelte/store";
import { gfx, lite, reduced } from "./motion";

let on = false;
let frames: number[] = [];
let marks: { at: number; label: string }[] = [];
let counts: Record<string, number> = {};

/** Counts one thing that happened (free when not recording). */
export function count(name: string) {
	if (on) counts[name] = (counts[name] ?? 0) + 1;
}
/** Notes a moment worth looking at, e.g. a tab switch. */
export function mark(label: string) {
	if (on) marks.push({ at: performance.now(), label });
}
export const recording = () => on;

const ms = (n: number) => n.toFixed(1);

/** Records for `seconds`, then returns the report. */
export function record(seconds = 12): Promise<string> {
	if (on) return Promise.reject(new Error("Already recording"));
	on = true;
	frames = [];
	marks = [];
	counts = {};
	const start = performance.now();
	return new Promise((done) => {
		const tick = (now: number) => {
			frames.push(now);
			if (now - start < seconds * 1000) requestAnimationFrame(tick);
			else {
				on = false;
				done(report(start, now));
			}
		};
		requestAnimationFrame(tick);
	});
}

function report(start: number, end: number): string {
	const gaps = frames.slice(1).map((t, i) => t - frames[i]);
	const sorted = [...gaps].sort((a, b) => a - b);
	const pick = (q: number) => sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * q))] ?? 0;
	const secs = (end - start) / 1000;
	const g = get(gfx);
	const lines = [
		"Orvo Studio smoothness report",
		new Date().toISOString(),
		navigator.userAgent,
		`window ${innerWidth}x${innerHeight} @${devicePixelRatio}  canvases ${document.querySelectorAll("canvas").length}  elements ${document.querySelectorAll("*").length}`,
		`graphics: ${g ? `on ${g.on} compositing ${g.compositing} direct ${g.direct} trial ${g.trial}` : "n/a (not Linux)"}  lite ${get(lite)}  reduced ${get(reduced)}`,
		"",
		`whole recording: ${secs.toFixed(1)} s, ${frames.length} frames (${(frames.length / secs).toFixed(0)} per second)`,
		`frame time ms: typical ${ms(pick(0.5))}  slow 5% ${ms(pick(0.95))}  slowest 1% ${ms(pick(0.99))}  worst ${ms(sorted[sorted.length - 1] ?? 0)}`,
		`frames over 34 ms: ${gaps.filter((x) => x > 34).length}   over 100 ms: ${gaps.filter((x) => x > 100).length}`,
		"",
		"per second: " + (Object.entries(counts).map(([k, v]) => `${k} ${(v / secs).toFixed(1)}`).join("   ") || "nothing counted"),
		"",
	];
	for (const m of marks) {
		// the half second after each mark, frame by frame
		const after = frames.filter((t) => t >= m.at && t <= m.at + 500);
		const first = after.length ? after[0] - m.at : -1;
		const steps = after.slice(1).map((t, i) => Math.round(t - after[i]));
		lines.push(`${((m.at - start) / 1000).toFixed(2)} s  ${m.label}`);
		lines.push(`   first frame after ${ms(first)} ms, then ${steps.length} frames: ${steps.join(" ")}`);
		lines.push(`   worst ${Math.max(0, ...steps)} ms`);
	}
	if (!marks.length) lines.push("(no tab was switched while recording)");
	return lines.join("\n") + "\n";
}
