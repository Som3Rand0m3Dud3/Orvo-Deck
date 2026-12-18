<script lang="ts">
	import type { DeviceInfo } from "$lib/DeviceInfo";
	import type { Profile } from "$lib/Profile";

	import { initPortBase } from "$lib/ports";
	import { inspectedInstance, inspectedParentAction } from "$lib/propertyInspector";
	import { actionList, deviceSelector, profileManager } from "$lib/singletons";

	import ActionList from "../components/ActionList.svelte";
	import BoxEditor from "../components/BoxEditor.svelte";
	import DeviceSelector from "../components/DeviceSelector.svelte";
	import DeviceView from "../components/DeviceView.svelte";
	import NoDevicesDetected from "../components/NoDevicesDetected.svelte";
	import PadFirmware from "../components/PadFirmware.svelte";
	import AppUpdateCard from "../components/AppUpdateCard.svelte";
	import OrvoDialog from "../components/OrvoDialog.svelte";
	import DragGhost from "../components/DragGhost.svelte";
	import "$lib/undo";
	import PadPreloader from "../components/PadPreloader.svelte";
	import PagesNav from "../components/PagesNav.svelte";
	import PanelResizer from "../components/PanelResizer.svelte";
	import ParentActionView from "../components/ParentActionView.svelte";
	import PluginManager from "../components/PluginManager.svelte";
	import ProfileManager from "../components/ProfileManager.svelte";
	import PropertyInspectorView from "../components/PropertyInspectorView.svelte";
	import SettingsView from "../components/SettingsView.svelte";
	import SoundboardView from "../components/SoundboardView.svelte";
	import TabBar from "../components/TabBar.svelte";
	import { EASE, gfx, hold, lite, pageSlide, play, replay } from "$lib/motion";
	import { mark } from "$lib/perf";
	import { tick } from "svelte";
	import { ask, closeDialog } from "$lib/dialog";
	import { invoke } from "@tauri-apps/api/core";
	import MixerView from "../components/MixerView.svelte";
	import { appView } from "$lib/soundboard";

	// Linux: graphics-card drawing was just switched on as a trial. Keep it only if someone can
	// see the window well enough to say so; otherwise go back to the safe way by ourselves.
	let trialAsked = false;
	$: if ($gfx?.trial && !trialAsked) {
		trialAsked = true;
		let answered = false;
		const giveUp = setTimeout(() => !answered && closeDialog(false), 20000);
		ask("Smooth graphics is now on.\n\nDoes everything look right? If nobody answers within 20 seconds, Orvo Studio switches it back off and restarts.", {
			title: "Keep smooth graphics?",
			kind: "info",
			okLabel: "Keep it on",
			cancelLabel: "Switch it off",
		}).then((keep) => {
			answered = true;
			clearTimeout(giveUp);
			if (keep) invoke("orvo_gfx_keep").catch(() => {});
			else invoke("restart").catch(() => {});
		});
	}

	// Which way the pages travel: toward the tab that was clicked.
	const ORDER = ["pad", "soundboard", "mixer"];
	let lastView = "pad";
	let pageDir = 1;
	$: if ($appView != lastView) {
		pageDir = Math.sign(ORDER.indexOf($appView) - ORDER.indexOf(lastView)) || 1;
		mark(`${lastView} -> ${$appView}`);
		lastView = $appView;
		hold(300);
	}
	// The pad page is never hidden or unloaded: it stays drawn, in place, as one finished layer.
	// Another page lies on top of it, on an opaque "curtain". Switching tabs therefore redraws
	// nothing on the pad page: it only moves sideways while the curtain fades over or off it.
	let curtainEl: HTMLElement;
	function padPage(node: HTMLElement, state: { active: boolean; dir: number }) {
		let active = state.active;
		let running: (Animation | null)[] = [];
		const rest = () => {
			node.inert = !active;
			if (!curtainEl) return;
			curtainEl.style.opacity = active ? "0" : "1";
			curtainEl.style.visibility = active ? "hidden" : "visible";
		};
		tick().then(rest);
		return {
			update(next: { active: boolean; dir: number }) {
				if (next.active == active) return;
				active = next.active;
				for (const animation of running) animation?.cancel();
				running = [];
				node.inert = !active;
				if (!curtainEl) return;
				curtainEl.style.visibility = "visible";
				curtainEl.style.opacity = active ? "0" : "1";
				if ($lite) return rest(); // no graphics card: the pad page just appears, nothing big moves
				const off = `translateX(${(active ? 1 : -1) * next.dir * 14}%)`;
				running = [
					play(curtainEl, active ? [{ opacity: 1 }, { opacity: 0 }] : [{ opacity: 0 }, { opacity: 1 }], 260, EASE),
					play(node, active ? [{ transform: off }, { transform: "none" }] : [{ transform: "none" }, { transform: off }], 260, EASE),
				];
				const last = running[0];
				if (last) last.onfinish = rest;
				else rest();
			},
		};
	}

	let devices: { [id: string]: DeviceInfo } = {};
	let selectedDevice: string;
	let selectedProfiles: { [id: string]: Profile } = {};

	initPortBase();

	// Side panel widths (drag the inner edge; double-click it to reset).
	const LEFT_DEFAULT = 288;
	const RIGHT_DEFAULT = 368;
	let leftWidth = LEFT_DEFAULT;
	let rightWidth = RIGHT_DEFAULT;

	// Remember the pad even while it briefly disconnects (e.g. during a firmware update).
	let lastDevice = "";
	$: if (selectedDevice) lastDevice = selectedDevice;
	$: hasDevice = Object.keys(devices).length > 0 && selectedDevice && devices[selectedDevice];
</script>

<svelte:window
	on:dragover={(event) => event.preventDefault()}
	on:drop={(event) => event.preventDefault()}
	on:contextmenu={(event) => {
		// The web engine's own menu (Back, Reload…) has no place in the app. Text boxes keep
		// theirs for copy and paste; Shift + right-click still opens it for debugging.
		const target = event.target instanceof HTMLElement ? event.target : null;
		if (!event.shiftKey && !target?.closest("input, textarea, [contenteditable]")) event.preventDefault();
	}}
/>

<div class="relative flex flex-col h-screen text-neutral-300" style="background: var(--orvo-stage)">
	<header class="flex items-center gap-4 h-14 px-5 shrink-0 bg-neutral-900 border-b border-neutral-700">
		<div class="flex items-center gap-2.5">
			<img src="/orvo-logo.svg" width="28" height="28" alt="" aria-hidden="true" />
			<span class="font-bold text-base text-neutral-100 tracking-tight">Orvo Studio</span>
		</div>

		<div class="flex items-center gap-2 h-9 px-3 rounded-full bg-neutral-800 border border-neutral-700">
			{#key !!hasDevice}<span class="w-2 h-2 rounded-full" class:orvo-ping={hasDevice} class:bg-emerald-400={hasDevice} class:bg-neutral-500={!hasDevice}></span>{/key}
			<DeviceSelector bind:devices bind:value={selectedDevice} bind:selectedProfiles bind:this={$deviceSelector} />
			{#if !hasDevice}<span class="text-sm text-neutral-400">No device</span>{/if}
		</div>

		<TabBar
			tabs={[
				{ id: "pad", label: (hasDevice && devices[selectedDevice]?.name) || "Orvo M1" },
				{ id: "soundboard", label: "Soundboard" },
				{ id: "mixer", label: "Mixer" },
			]}
			value={$appView}
			onSelect={(id) => appView.set(id == "soundboard" || id == "mixer" ? id : "pad")}
		/>

		<div class="grow"></div>
		<PluginManager />
		<SettingsView />
	</header>

	<!-- The pages slide sideways into each other, toward the tab that was clicked. The pad page
	     stays drawn underneath the others (it keeps the pad's screen up to date); the order of
	     the three layers below is what stacks them: pad page, curtain, the other page. -->
	<div class="relative grow min-h-0 overflow-hidden">
	<div class="absolute inset-0 flex flex-row" style="will-change: opacity" use:padPage={{ active: $appView == "pad", dir: pageDir }}>
		<div class="relative flex shrink-0 min-h-0" style="width: {leftWidth}px">
			<aside class="flex flex-col w-full bg-neutral-900 border-r border-neutral-700 min-h-0">
				<div class="p-3">
					{#key selectedDevice}
						{#if hasDevice}
							<PagesNav device={devices[selectedDevice]} profile={selectedProfiles[selectedDevice]} />
							<ProfileManager
								showSelect={false}
								bind:device={devices[selectedDevice]}
								bind:profile={selectedProfiles[selectedDevice]}
								bind:this={$profileManager}
							/>
						{/if}
					{/key}
				</div>
				<div class="grow"></div>
				<AppUpdateCard />
				{#if lastDevice}<PadFirmware device={lastDevice} />{/if}
				{#each Object.keys(devices) as id (id)}
					<PadPreloader device={id} profile={selectedProfiles[id]} />
				{/each}
			</aside>
			<PanelResizer bind:width={leftWidth} min={220} max={480} initial={LEFT_DEFAULT} edge="right" storageKey="orvo-left-width" label="Resize left panel" />
		</div>

		<main class="relative flex flex-col grow min-w-0">
			{#if Object.keys(devices).length > 0 && selectedProfiles}
				{#if $inspectedParentAction}
					<ParentActionView bind:profile={selectedProfiles[selectedDevice]} />
				{/if}

				{#each Object.entries(devices) as [id, device]}
					{#if device && selectedProfiles[id]}
						<DeviceView bind:device bind:profile={selectedProfiles[id]} bind:selectedDevice />
					{/if}
				{/each}
			{:else}
				<NoDevicesDetected />
			{/if}
			<ActionList bind:this={$actionList} />
		</main>

		<div class="relative flex shrink-0 min-h-0" style="width: {rightWidth}px">
			<PanelResizer bind:width={rightWidth} min={300} max={640} initial={RIGHT_DEFAULT} edge="left" storageKey="orvo-right-width" label="Resize right panel" />
			<aside class="relative flex flex-col w-full bg-neutral-900 border-l border-neutral-700 min-h-0 overflow-auto" use:replay={$inspectedInstance}>
				{#if hasDevice && selectedProfiles[selectedDevice]}
					<BoxEditor bind:profile={selectedProfiles[selectedDevice]} />
					<div class:hidden={typeof $inspectedInstance != "string"} class="flex flex-col grow border-t border-neutral-700">
						<p class="orvo-label px-5 pt-4 pb-1">Action settings</p>
						<PropertyInspectorView bind:device={devices[selectedDevice]} bind:profile={selectedProfiles[selectedDevice]} />
					</div>
				{:else}
					<BoxEditor profile={null} />
				{/if}
			</aside>
		</div>
	</div>
	<div bind:this={curtainEl} class="absolute inset-0 pointer-events-none" style="background: var(--orvo-stage); will-change: opacity; opacity: 0; visibility: hidden" aria-hidden="true"></div>
	{#if $appView == "soundboard"}
		<div class="absolute inset-0 flex flex-col" in:pageSlide={{ dir: pageDir }} out:pageSlide={{ dir: pageDir, out: true }}><SoundboardView /></div>
	{:else if $appView == "mixer"}
		<div class="absolute inset-0 flex flex-col" in:pageSlide={{ dir: pageDir }} out:pageSlide={{ dir: pageDir, out: true }}><MixerView /></div>
	{/if}
	</div>
</div>

<OrvoDialog />
<DragGhost />
