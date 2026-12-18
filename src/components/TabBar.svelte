<script lang="ts">
	// Orvo: the page tabs. The dark pill behind the active tab flows to the tab you click like a
	// drop of liquid: its leading edge moves first and the trailing edge catches up.
	import { reduced } from "$lib/motion";
	import { onMount, tick } from "svelte";

	export let tabs: { id: string; label: string }[];
	export let value: string;
	export let onSelect: (id: string) => void;

	let bar: HTMLDivElement;
	let left = 0;
	let right = 0;
	let dir = 0;
	let ready = false;
	let lastIndex = -1;

	async function measure() {
		await tick();
		const index = tabs.findIndex((t) => t.id == value);
		const el = bar?.querySelectorAll<HTMLElement>("[role='tab']")[index];
		if (!el) return;
		dir = lastIndex < 0 ? 0 : Math.sign(index - lastIndex);
		lastIndex = index;
		left = el.offsetLeft;
		right = bar.clientWidth - el.offsetLeft - el.offsetWidth;
		if (!ready) requestAnimationFrame(() => (ready = true)); // the first placement doesn't animate
	}
	$: value, tabs, measure();
	onMount(() => {
		const watch = new ResizeObserver(() => {
			lastIndex = tabs.findIndex((t) => t.id == value);
			measure();
		});
		watch.observe(bar);
		return () => watch.disconnect();
	});
</script>

<div bind:this={bar} role="tablist" aria-label="Pages" class="relative isolate flex gap-1 p-1 rounded-xl bg-neutral-800 border border-neutral-700">
	<div
		class="drop absolute top-1 bottom-1 rounded-lg bg-neutral-950"
		class:ready={ready && !$reduced}
		class:to-right={dir > 0}
		class:to-left={dir < 0}
		style={`left: ${left}px; right: ${right}px`}
		aria-hidden="true"
	></div>
	{#each tabs as tab (tab.id)}
		<button
			role="tab"
			aria-selected={value == tab.id}
			class="relative z-[1] px-4 h-8 rounded-lg text-sm transition-colors duration-200 {value == tab.id ? 'text-neutral-100' : 'text-neutral-300 hover:text-neutral-100'}"
			on:click={() => onSelect(tab.id)}>{tab.label}</button
		>
	{/each}
</div>

<style>
	/* The edge in the direction of travel leads; the other one follows and overshoots a touch. */
	.drop.ready.to-right {
		transition:
			right 190ms cubic-bezier(0.3, 0, 0.2, 1),
			left 330ms cubic-bezier(0.5, 0, 0.2, 1.25);
	}
	.drop.ready.to-left {
		transition:
			left 190ms cubic-bezier(0.3, 0, 0.2, 1),
			right 330ms cubic-bezier(0.5, 0, 0.2, 1.25);
	}
</style>
