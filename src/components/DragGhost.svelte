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
	const colour = (verdict: string) => (verdict == "blocked" ? "#f87171" : verdict == "swap" || verdict == "replace" ? "#fb923c" : "var(--orvo-accent)");

	// A dragged box shows its own drawing, copied once (no picture file is made for it).
	function copy(canvas: HTMLCanvasElement, source: HTMLCanvasElement) {
		canvas.width = source.width;
		canvas.height = source.height;
		try {
			canvas.getContext("2d")?.drawImage(source, 0, 0);
		} catch {}
	}
</script>

{#if $drag}
	{@const d = $drag}
	<!-- moved with a transform only, so following the pointer never lays the page out again -->
	<div class="fixed left-0 top-0 z-[100] pointer-events-none" style={`transform: translate3d(${d.x}px, ${d.y}px, 0) translate(-50%, -50%); will-change: transform`} aria-hidden="true">
		<div class="ghost flex flex-col items-center justify-center gap-1.5 w-[96px] h-[96px] px-1 rounded-2xl bg-neutral-800 border-2 shadow-2xl" style={`border-color: ${colour(d.verdict)}`}>
			{#if d.payload.picture}
				<canvas use:copy={d.payload.picture} class="w-[84px] h-[84px] rounded-xl"></canvas>
			{:else}
				{#if d.payload.icon}<img src={d.payload.icon} alt="" class="w-11 h-11 rounded-lg" />{/if}
				<span class="ghost-name text-xs leading-tight text-center text-neutral-100">{d.payload.name}</span>
			{/if}
		</div>
		{#if words[d.verdict]}
			<div class="absolute left-1/2 -translate-x-1/2 top-full mt-1.5 px-2 py-0.5 rounded-full text-xs font-semibold whitespace-nowrap text-neutral-950" style={`background: ${colour(d.verdict)}`}>
				{words[d.verdict]}
			</div>
		{/if}
	</div>
{/if}

<style>
	.ghost {
		opacity: 0.94;
		rotate: -3deg;
	}
	.ghost-name {
		display: -webkit-box;
		-webkit-line-clamp: 2;
		line-clamp: 2;
		-webkit-box-orient: vertical;
		overflow: hidden;
	}
</style>
