// Orvo: drag and drop for boxes and tray actions, done with pointer events instead of the
// browser's own drag. The browser's drag shows only a cursor on Linux; this one carries a copy
// of the tile under the pointer and lights up the box it would land on.

import type { Action } from "./Action";
import type { Context } from "./Context";

import { get, writable } from "svelte/store";

/** What is being dragged: an action from the tray, or the action on a box. */
export type DragPayload =
	| { kind: "action"; action: Action; icon: string; name: string; picture?: HTMLCanvasElement }
	| { kind: "instance"; source: Context; controllers: string[]; occupied: boolean; icon: string; name: string; picture?: HTMLCanvasElement };
// `picture`: the box's own drawing, copied straight onto the tile that follows the pointer.

/** A place things can be dropped: a box (with what it holds) or a multi-action's list. */
export type DropTarget = { kind: "box"; context: Context; occupied: boolean } | { kind: "parent"; id: string };

/** A dial's box holds two things, its push button and its turn; a drop goes to the one that fits. */
export type DialTarget = { kind: "dial"; click: Context; turn: Context; clickOccupied: boolean; turnOccupied: boolean; showing: "click" | "turn" };

function resolveDial(payload: DragPayload, dial: DialTarget): DropTarget {
	const side = (which: "click" | "turn"): DropTarget =>
		which == "click" ? { kind: "box", context: dial.click, occupied: dial.clickOccupied } : { kind: "box", context: dial.turn, occupied: dial.turnOccupied };
	if (payload.kind == "instance") return side(payload.source.controller == "Encoder" ? "turn" : "click");
	const other = dial.showing == "click" ? "turn" : "click";
	const fits = (which: "click" | "turn") => payload.action.controllers.includes(which == "click" ? "Keypad" : "Encoder");
	return side(fits(dial.showing) || !fits(other) ? dial.showing : other);
}

/** What dropping right here would do. */
export type DropVerdict = "add" | "move" | "swap" | "replace" | "none" | "blocked";

export type DragState = {
	payload: DragPayload;
	x: number;
	y: number;
	target: DropTarget | null;
	verdict: DropVerdict;
	// set by the target's handler for drops onto a multi-action list
	parentAccepts?: (payload: DragPayload) => boolean;
};

export const drag = writable<DragState | null>(null);

const sameBox = (a: Context, b: Context) => a.device == b.device && a.profile == b.profile && a.controller == b.controller && a.position == b.position;

export function verdictFor(payload: DragPayload, target: DropTarget | null, parentAccepts?: (payload: DragPayload) => boolean): DropVerdict {
	if (!target) return "none";
	if (target.kind == "parent") return payload.kind == "action" && (parentAccepts?.(payload) ?? true) ? "add" : "blocked";
	if (payload.kind == "action") {
		if (!payload.action.controllers.includes(target.context.controller)) return "blocked";
		return target.occupied ? "replace" : "add";
	}
	if (sameBox(payload.source, target.context)) return "none";
	// an action can only go where that kind of action fits: a key's action on keys, a dial's on dials
	if (payload.source.controller != target.context.controller || payload.source.device != target.context.device || payload.source.profile != target.context.profile) return "blocked";
	return target.occupied ? "swap" : "move";
}

// Who handles a finished drop: the pad view registers itself for boxes, a multi-action list for
// itself. Each returns true when it took the drop.
type DropHandler = (payload: DragPayload, target: DropTarget) => Promise<boolean> | boolean;
const handlers = new Set<DropHandler>();
export function onDrop(handler: DropHandler): () => void {
	handlers.add(handler);
	return () => handlers.delete(handler);
}

// Multi-action lists say which actions they accept, keyed by their target id.
const parentRules = new Map<string, (payload: DragPayload) => boolean>();
export function setParentRule(id: string, accepts: (payload: DragPayload) => boolean): () => void {
	parentRules.set(id, accepts);
	return () => parentRules.delete(id);
}

/** Marks an element as a drop target. Use as `use:dropTarget={target}`. */
export function dropTarget(node: HTMLElement, target: DropTarget | DialTarget | null) {
	const set = (t: DropTarget | DialTarget | null) => {
		if (t) node.dataset.orvoDrop = JSON.stringify(t);
		else delete node.dataset.orvoDrop;
	};
	set(target);
	return { update: set, destroy: () => delete node.dataset.orvoDrop };
}

function targetAt(x: number, y: number): DropTarget | DialTarget | null {
	for (const el of document.elementsFromPoint(x, y)) {
		const host = (el as HTMLElement).closest?.("[data-orvo-drop]") as HTMLElement | null;
		if (host?.dataset.orvoDrop) {
			try {
				return JSON.parse(host.dataset.orvoDrop);
			} catch {
				return null;
			}
		}
	}
	return null;
}

const THRESHOLD = 6; // pixels the pointer must travel before a press becomes a drag

/**
 * Call from a pointerdown. Nothing happens until the pointer moves a few pixels; a plain click
 * stays a click. `make` builds the payload only once the drag really starts.
 */
export function pressToDrag(event: PointerEvent, make: () => DragPayload | null) {
	if (event.button != 0 || event.ctrlKey || event.metaKey) return;
	const startX = event.clientX;
	const startY = event.clientY;
	const pointerId = event.pointerId;
	let started = false;

	const move = (e: PointerEvent) => {
		if (e.pointerId != pointerId) return;
		if (!started) {
			if (Math.hypot(e.clientX - startX, e.clientY - startY) < THRESHOLD) return;
			const payload = make();
			if (!payload) return finish();
			started = true;
			// (Only the root's cursor changes: restyling every element would stall the first frame.)
			document.documentElement.style.cursor = "grabbing";
			drag.set({ payload, x: e.clientX, y: e.clientY, target: null, verdict: "none" });
		}
		e.preventDefault();
		const raw = targetAt(e.clientX, e.clientY);
		drag.update((d) => {
			if (!d) return d;
			const target = raw?.kind == "dial" ? resolveDial(d.payload, raw) : raw;
			const rule = target?.kind == "parent" ? parentRules.get(target.id) : undefined;
			return { ...d, x: e.clientX, y: e.clientY, target, verdict: verdictFor(d.payload, target, rule) };
		});
	};

	const up = async (e: PointerEvent) => {
		if (e.pointerId != pointerId) return;
		const state = get(drag);
		finish();
		if (!started || !state) return;
		// the click that follows a drag must not also select or pick
		const swallow = (c: MouseEvent) => {
			c.stopPropagation();
			c.preventDefault();
		};
		window.addEventListener("click", swallow, { capture: true, once: true });
		setTimeout(() => window.removeEventListener("click", swallow, { capture: true }), 0);
		if (!state.target || state.verdict == "none" || state.verdict == "blocked") return;
		for (const handler of handlers) {
			if (await handler(state.payload, state.target)) break;
		}
	};

	const noSelect = (e: Event) => started && e.preventDefault();
	const cancel = (e: KeyboardEvent) => {
		if (e.key == "Escape") finish();
	};

	function finish() {
		window.removeEventListener("pointermove", move, true);
		window.removeEventListener("pointerup", up, true);
		window.removeEventListener("pointercancel", finish, true);
		window.removeEventListener("keydown", cancel, true);
		window.removeEventListener("selectstart", noSelect, true);
		document.documentElement.style.cursor = "";
		drag.set(null);
	}

	window.addEventListener("selectstart", noSelect, true);
	window.addEventListener("pointermove", move, true);
	window.addEventListener("pointerup", up, true);
	window.addEventListener("pointercancel", finish, true);
	window.addEventListener("keydown", cancel, true);
}

/** Is this box what the current drag points at? Gives the verdict for it, else null. */
export function verdictForBox(state: DragState | null, context: Context | null): DropVerdict | null {
	if (!state || !context || state.target?.kind != "box") return null;
	return sameBox(state.target.context, context) ? state.verdict : null;
}
