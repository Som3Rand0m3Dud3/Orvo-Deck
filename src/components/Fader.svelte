<script lang="ts">
	// Orvo: a vertical volume fader drawn by the app itself, so it looks and behaves the same on
	// Windows and Linux (the browser's own vertical slider doesn't draw on every system).
	// Drag the knob or anywhere on the track, scroll for fine steps, double-click for 100 %.
	import { reduced } from "$lib/motion";

	export let value = 1;
	export let min = 0;
	export let max = 2;
	export let reset = 1;
	export let label = "";
	export let onChange: (value: number) => void;

	let track: HTMLDivElement;
	let dragging = false;
	let glide = false; // a click on the track lets the knob travel there instead of jumping
	const clamp = (v: number) => Math.min(max, Math.max(min, Math.round(v * 100) / 100));
	$: ratio = (value - min) / (max - min);

	function valueAt(clientY: number) {
		const box = track.getBoundingClientRect();
		const usable = box.height - 20; // the knob's centre stays inside the track
		return clamp(min + (1 - (clientY - box.top - 10) / usable) * (max - min));
	}
	function down(event: PointerEvent) {
		if (event.button != 0) return;
		const onKnob = !!(event.target as HTMLElement).closest(".knob");
		glide = !onKnob;
		dragging = true;
		track.setPointerCapture(event.pointerId);
		if (!onKnob) onChange(valueAt(event.clientY));
		event.preventDefault();
	}
	function move(event: PointerEvent) {
		if (!dragging) return;
		if (glide && Math.abs(event.movementY) > 0) glide = false;
		onChange(valueAt(event.clientY));
	}
	function up() {
		dragging = false;
		setTimeout(() => (glide = false), 160);
	}
	function wheel(event: WheelEvent) {
		event.preventDefault();
		onChange(clamp(value + (event.deltaY < 0 ? 0.02 : -0.02)));
	}
	function key(event: KeyboardEvent) {
		const step = event.shiftKey ? 0.1 : 0.02;
		if (event.key == "ArrowUp" || event.key == "ArrowRight") onChange(clamp(value + step));
		else if (event.key == "ArrowDown" || event.key == "ArrowLeft") onChange(clamp(value - step));
		else if (event.key == "Home") onChange(min);
		else if (event.key == "End") onChange(max);
		else return;
		event.preventDefault();
	}
</script>

<div
	bind:this={track}
	class="fader relative w-9 h-full cursor-pointer touch-none select-none outline-none"
	class:glide={glide && !$reduced}
	class:dragging
	role="slider"
	tabindex="0"
	aria-label={label}
	aria-orientation="vertical"
	aria-valuemin={Math.round(min * 100)}
	aria-valuemax={Math.round(max * 100)}
	aria-valuenow={Math.round(value * 100)}
	aria-valuetext="{Math.round(value * 100)}%"
	title="Drag, scroll, or double-click for {Math.round(reset * 100)}%"
	on:pointerdown={down}
	on:pointermove={move}
	on:pointerup={up}
	on:pointercancel={up}
	on:wheel|nonpassive={wheel}
	on:dblclick={() => onChange(reset)}
	on:keydown={key}
>
	<div class="absolute left-1/2 -translate-x-1/2 top-[10px] bottom-[10px] w-1.5 rounded-full bg-neutral-700 overflow-hidden">
		<div class="fill absolute left-0 right-0 bottom-0 rounded-full" style={`height: ${ratio * 100}%; background: var(--orvo-accent)`}></div>
	</div>
	<!-- where 100 % is -->
	<div class="absolute left-0 right-0 h-px bg-neutral-500" style={`bottom: calc(10px + ${((reset - min) / (max - min)) * 100}% - ${((reset - min) / (max - min)) * 20}px)`} aria-hidden="true"></div>
	<div class="knob absolute left-1/2 w-7 h-5 -ml-3.5 rounded-md bg-neutral-100 border border-neutral-400 shadow-md" style={`bottom: calc(${ratio * 100}% - ${ratio * 20}px)`}>
		<div class="absolute left-1.5 right-1.5 top-1/2 h-0.5 -mt-px rounded bg-neutral-500"></div>
	</div>
</div>

<style>
	.fader:focus-visible .knob {
		outline: 2px solid var(--orvo-accent);
		outline-offset: 2px;
	}
	.knob {
		transition: scale 120ms ease-out;
	}
	.fader:hover .knob {
		scale: 1.06;
	}
	.fader.dragging .knob {
		scale: 1.12;
	}
	.fader.glide .knob {
		transition:
			bottom 140ms cubic-bezier(0.22, 1, 0.36, 1),
			scale 120ms ease-out;
	}
	.fader.glide .fill {
		transition: height 140ms cubic-bezier(0.22, 1, 0.36, 1);
	}
</style>
