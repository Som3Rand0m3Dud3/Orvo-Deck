// Orvo: Ctrl+Z for changes made on the pad view (drops that replace, move or swap boxes).

type Step = { label: string; undo: () => Promise<void> };
const steps: Step[] = [];
const LIMIT = 30;

export function pushUndo(label: string, undo: () => Promise<void>) {
	steps.push({ label, undo });
	if (steps.length > LIMIT) steps.shift();
}

function typing(target: EventTarget | null) {
	const el = target as HTMLElement | null;
	return !!el && (el.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName));
}

let busy = false;
globalThis.addEventListener?.("keydown", async (event: KeyboardEvent) => {
	if (!(event.ctrlKey || event.metaKey) || event.shiftKey || event.key.toLowerCase() != "z" || typing(event.target)) return;
	const step = steps.pop();
	if (!step) return;
	event.preventDefault();
	if (busy) return;
	busy = true;
	try {
		await step.undo();
	} catch (error) {
		console.error("undo failed:", error);
	} finally {
		busy = false;
	}
});
