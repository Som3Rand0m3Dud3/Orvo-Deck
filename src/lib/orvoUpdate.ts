import { listen } from "@tauri-apps/api/event";
import { writable } from "svelte/store";

// Newest Orvo Studio version found by the background check (null = up to date / not checked).
export const appUpdate = writable<{ tag: string } | null>(null);

// While a new version downloads: bytes so far, the file's size, and bytes per second.
export type UpdateProgress = { done: number; total: number; speed: number };
export const updateProgress = writable<UpdateProgress | null>(null);
listen<UpdateProgress>("orvo_update_progress", ({ payload }) => updateProgress.set(payload)).catch(() => {});

export function progressText(p: UpdateProgress): string {
	const mb = (n: number) => (n / 1048576).toFixed(n < 10485760 ? 1 : 0);
	const left = p.speed > 0 && p.total > p.done ? Math.ceil((p.total - p.done) / p.speed) : null;
	const time = left == null ? "" : left >= 60 ? ` · ${Math.floor(left / 60)} min ${left % 60} s left` : ` · ${left} s left`;
	return `${mb(p.done)}${p.total ? ` of ${mb(p.total)}` : ""} MB · ${(p.speed / 1048576).toFixed(1)} MB/s${time}`;
}
