<script lang="ts">
	// Orvo: the tile that follows the pointer while something is dragged.
	import { drag } from "$lib/drag";

	const words: { [verdict: string]: string } = {
		add: "Drop here",
		move: "Move here",
		swap: "Swap",
		replace: "Replace",
		blocked: "Can't go here",
	};
</script>

{#if $drag}
	{@const d = $drag}
	<div class="fixed z-[100] pointer-events-none" style={`left: ${d.x}px; top: ${d.y}px; transform: translate(-50%, -50%)`} aria-hidden="true">
		<div
			class="flex flex-col items-center justify-center gap-1.5 w-[96px] h-[96px] px-1 rounded-2xl bg-neutral-800 border-2 shadow-2xl ghost"
			style={`border-color: ${d.verdict == "blocked" ? "#f87171" : d.verdict == "swap" || d.verdict == "replace" ? "#fb923c" : "var(--orvo-accent)"}`}
		>
			{#if d.payload.icon}<img src={d.payload.icon} alt="" class="w-11 h-11 rounded-lg" />{/if}
			<span class="ghost-name text-xs leading-tight text-center text-neutral-100">{d.payload.name}</span>
		</div>
		{#if words[d.verdict]}
			<div
				class="absolute left-1/2 -translate-x-1/2 top-full mt-1.5 px-2 py-0.5 rounded-full text-xs font-semibold whitespace-nowrap text-neutral-950"
				style={`background: ${d.verdict == "blocked" ? "#f87171" : d.verdict == "swap" || d.verdict == "replace" ? "#fb923c" : "var(--orvo-accent)"}`}
			>
				{words[d.verdict]}
			</div>
		{/if}
	</div>
{/if}

<style>
	.ghost {
		opacity: 0.92;
		transform: rotate(-3deg);
	}
	.ghost-name {
		display: -webkit-box;
		-webkit-line-clamp: 2;
		line-clamp: 2;
		-webkit-box-orient: vertical;
		overflow: hidden;
	}
	:global(body.orvo-dragging),
	:global(body.orvo-dragging *) {
		cursor: grabbing !important;
		user-select: none !important;
	}
</style>
