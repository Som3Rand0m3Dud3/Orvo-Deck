<script lang="ts">
	import type { Action } from "$lib/Action";
	import type { Context } from "$lib/Context";

	import CaretDown from "phosphor-svelte/lib/CaretDown";
	import CaretUp from "phosphor-svelte/lib/CaretUp";
	import MagnifyingGlass from "phosphor-svelte/lib/MagnifyingGlass";

	import { t } from "$lib/i18n";
	import { getWebserverUrl } from "$lib/ports";
	import { copiedItem, inspectedInstance, placeAction } from "$lib/propertyInspector";
	import { localisations } from "$lib/settings";
	import { PRODUCT_NAME } from "$lib/singletons";

	import { trayScale } from "$lib/tray";
	import { MIXER_ACTIONS, PC_ACTION, SB_SLIDERS, SOUND_ACTION, appView, soundboard, voiceIcon, type SoundAction } from "$lib/soundboard";
	import { actionLooks, lookKey } from "$lib/actionLooks";
	import { pressToDrag } from "$lib/drag";
	import { PANEL_MS, dur } from "$lib/motion";
	import ActionLookEditor from "./ActionLookEditor.svelte";

	import { invoke } from "@tauri-apps/api/core";
	import { tick } from "svelte";
	import { fly, type TransitionConfig } from "svelte/transition";

	// Orvo: the action tray under the keys. Category tabs on one scrolling row, two rows of
	// action cubes, and an arrow that tucks the whole tray away.

	type Category = { icon?: string; actions: Action[] };
	let categories: { [name: string]: Category } = {};
	let plugins: any[] = [];
	export async function reload() {
		categories = await invoke("get_categories");
		plugins = await invoke("list_plugins");
	}
	reload();

	// Orvo Soundboard: one cube per sound, each the hidden "Play sound" action set to that sound.
	const SOUNDBOARD = "Soundboard";
	$: soundAction = Object.values(categories)
		.flatMap((c) => c.actions)
		.find((a) => a.uuid == SOUND_ACTION);
	$: soundCubes = soundAction
		? ($soundboard?.sounds ?? []).map((s): SoundAction => ({
				...soundAction!,
				name: s.name,
				tooltip: `Plays "${s.name}"`,
				orvoSound: { id: s.id, name: s.name },
			}))
		: [];

	$: soundSliders = Object.values(categories)
		.flatMap((c) => c.actions)
		.filter((a) => SB_SLIDERS.includes(a.uuid) || a.uuid == PC_ACTION);
	const cubeKey = (action: SoundAction) => action.plugin + action.uuid + (action.orvoSound?.id ?? "") + (action.orvoPreset?.settings?.preset ?? "");

	// Orvo Voices: one cube per voice (press to switch it on/off), plus voice controls.
	const MIXER = "Voices";
	$: mixerActions = Object.values(categories)
		.flatMap((c) => c.actions)
		.filter((a) => MIXER_ACTIONS.includes(a.uuid));
	$: voiceAction = mixerActions.find((a) => a.uuid == MIXER_ACTIONS[0]);
	$: mixerCubes = [
		...(voiceAction
			? [
					...($soundboard?.voice_presets ?? []).filter((p) => p.id != "off").map((p) => ({ id: p.id, name: p.name, image: null as string | null | undefined })),
					...($soundboard?.config.my_voices ?? []).map((v) => ({ id: `my:${v.id}`, name: v.name, image: null as string | null | undefined })),
					...($soundboard?.config.ai_voices ?? []).map((v) => ({ id: `ai:${v.id}`, name: v.name, image: v.image })),
				].map((p): SoundAction => ({
					...voiceAction!,
					name: p.name,
					icon: voiceIcon(p.id, p.name, p.image),
					tooltip: `Press to switch "${p.name}" on or off (hold mode in the key's settings)`,
					orvoPreset: { settings: { preset: p.id, mode: "toggle", name: p.name }, title: p.name },
				}))
			: []),
		...mixerActions.filter((a) => a.uuid != MIXER_ACTIONS[0]),
	];

	let sorted: [string, Category][] = [];
	$: sorted = [
		...Object.entries(categories)
			.map(([name, c]): [string, Category] => [
				name,
				{
					...c,
					actions: c.actions.filter(
						(a) => a.visible_in_action_list !== false && a.uuid != SOUND_ACTION && a.uuid != PC_ACTION && !SB_SLIDERS.includes(a.uuid) && !MIXER_ACTIONS.includes(a.uuid),
					),
				},
			])
			.filter(([_, { actions }]) => actions.length > 0),
		...(soundAction ? [[SOUNDBOARD, { icon: soundAction.icon, actions: [...soundSliders, ...soundCubes] }] as [string, Category]] : []),
		...(mixerCubes.length ? [[MIXER, { icon: voiceAction?.icon, actions: mixerCubes }] as [string, Category]] : []),
	].sort((a, b) =>
		a[0] == PRODUCT_NAME
			? -1
			: b[0] == PRODUCT_NAME
				? 1
				: a[0] == SOUNDBOARD
					? -1
					: b[0] == SOUNDBOARD
						? 1
						: a[0] == MIXER
							? -1
							: b[0] == MIXER
								? 1
								: a[0].localeCompare(b[0]),
	);

	const read = (key: string) => {
		try {
			return localStorage.getItem(key);
		} catch {
			return null;
		}
	};
	const write = (key: string, value: string) => {
		try {
			localStorage.setItem(key, value);
		} catch {}
	};

	let selected = read("orvo-tray-tab") ?? "";
	$: if (sorted.length > 0 && !sorted.some(([name]) => name == selected)) selected = sorted[0][0];
	// Cubes slide toward the tab you picked: a tab to the right pushes them left, and the other way.
	let dir = 0;
	function selectTab(name: string, event: Event) {
		const from = query.trim() ? -1 : sorted.findIndex(([n]) => n == selected);
		const to = sorted.findIndex(([n]) => n == name);
		dir = from < 0 || to < 0 ? 0 : Math.sign(to - from);
		selected = name;
		query = "";
		write("orvo-tray-tab", name);
		(event.currentTarget as HTMLElement).scrollIntoView({ inline: "nearest", block: "nearest" });
	}

	$: nameOf = (action: Action): string => $localisations?.[action.plugin]?.[action.uuid]?.Name ?? action.name;

	let query = "";
	let lastSearching = false;
	$: if (!!query.trim() != lastSearching) {
		lastSearching = !!query.trim();
		dir = 0;
	}
	$: gridKey = query.trim() ? "\u0000search" : selected;
	const inOut = (t: number) => (t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2);
	const SLIDE = { duration: 240, easing: inOut, opacity: 0 };
	function slideIn(node: Element): TransitionConfig {
		return dir ? fly(node, { ...SLIDE, x: dir * (node.parentElement?.clientWidth ?? 600) }) : { duration: 0 };
	}
	function slideOut(node: Element): TransitionConfig {
		return dir ? fly(node, { ...SLIDE, x: -dir * (node.parentElement?.clientWidth ?? 600) }) : { duration: 0 };
	}

	let shown: Action[] = [];
	$: {
		const lower = query.toLowerCase().trim();
		shown = lower
			? sorted.flatMap(([name, { actions }]) =>
					name.toLowerCase().includes(lower) ? actions : actions.filter((action) => nameOf(action).toLowerCase().includes(lower)),
				)
			: (sorted.find(([name]) => name == selected)?.[1].actions ?? []);
	}

	function categoryIcon(name: string, category: Category, plugins: any[]): string | null {
		if (category.icon) return !category.icon.startsWith("opendeck/") ? getWebserverUrl(category.icon) : category.icon.replace("opendeck", "");
		const first = category.actions[0];
		const plugin = first && plugins.find((x) => x.id == first.plugin);
		if (plugin && category.actions.every((x) => x.plugin == first.plugin)) return getWebserverUrl(plugin.icon);
		return null;
	}
	const actionIcon = (action: Action) =>
		action.icon.startsWith("data:") ? action.icon : !action.icon.startsWith("opendeck/") ? getWebserverUrl(action.icon) : action.icon.replace("opendeck", "");
	// your own picture / name for a cube (right-click → Edit action)
	const cubeIcon = (action: SoundAction, looks: typeof $actionLooks) => looks[lookKey(action)]?.image ?? actionIcon(action);
	const cubeName = (action: SoundAction, looks: typeof $actionLooks) => looks[lookKey(action)]?.name || nameOf(action);
	let editingLook: SoundAction | null = null;

	// The panel takes (or gives back) its room in one step and slides with a transform, so the
	// pad above is laid out once instead of on every frame of the slide.
	const inOutCubic = (t: number) => (t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2);
	function trayIn(_node: Element): TransitionConfig {
		return { duration: dur(PANEL_MS), easing: inOutCubic, css: (t) => `transform: translateY(${(1 - t) * 100}%)` };
	}
	function trayOut(node: Element): TransitionConfig {
		const el = node as HTMLElement;
		el.style.position = "absolute";
		el.style.left = el.style.right = el.style.bottom = "0";
		el.style.background = "inherit";
		return { duration: dur(PANEL_MS), easing: inOutCubic, css: (t) => `transform: translateY(${(1 - t) * 100}%)` };
	}

	// Minimized: only the arrow shows. The arrow, or clicking an empty box, pulls the tray back up.
	let minimized = read("orvo-tray-min") == "1";

	// Height of the cube area (screen pixels): three rows by default, drag the top edge to change it.
	const ROW = 86;
	const GAP = 6;
	const rowsHeight = (rows: number, scale: number) => (rows * ROW + (rows - 1) * GAP) * scale;
	let savedHeight = parseFloat(read("orvo-tray-height") ?? "");
	let gridHeight = savedHeight > 0 ? savedHeight : rowsHeight(3, $trayScale);
	let windowHeight = globalThis.innerHeight ?? 800;
	$: minHeight = rowsHeight(1, $trayScale);
	$: maxHeight = Math.max(minHeight, windowHeight * 0.55);
	$: shownHeight = Math.min(maxHeight, Math.max(minHeight, gridHeight));
	let resizing = false;
	let startY = 0;
	let startHeight = 0;
	function startResize(event: PointerEvent) {
		if (event.button != 0) return;
		resizing = true;
		startY = event.clientY;
		startHeight = shownHeight;
		(event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
		event.preventDefault();
	}
	function moveResize(event: PointerEvent) {
		if (resizing) gridHeight = Math.min(maxHeight, Math.max(minHeight, startHeight + startY - event.clientY));
	}
	function endResize() {
		if (!resizing) return;
		resizing = false;
		write("orvo-tray-height", String(Math.round(gridHeight)));
	}
	function resizeKey(event: KeyboardEvent) {
		const step = event.key == "ArrowUp" ? 24 : event.key == "ArrowDown" ? -24 : 0;
		if (!step) return;
		event.preventDefault();
		gridHeight = Math.min(maxHeight, Math.max(minHeight, shownHeight + step));
		write("orvo-tray-height", String(Math.round(gridHeight)));
	}
	function setMinimized(value: boolean) {
		minimized = value;
		write("orvo-tray-min", value ? "1" : "0");
	}

	// An empty box is selected: clicking a cube puts that action on it.
	let armed: Context | null = null;
	$: armed = $inspectedInstance && typeof $inspectedInstance == "object" ? $inspectedInstance : null;
	$: if (armed) setMinimized(false);
	// On the Orvo pads the boxes after the 12 keys are the dials' push buttons, and the encoders
	// are the sliders (positions 0 and 1), then the dials' turning.
	function boxName(target: Context): string {
		const pad = target.device.startsWith("nd-");
		if (target.controller == "Keypad") return pad && target.position >= 12 ? `Dial ${target.position - 11} button` : `Key ${target.position + 1}`;
		if (target.controller == "Encoder") {
			if (!pad) return `Dial ${target.position + 1}`;
			return target.position < 2 ? `Slider ${target.position + 1}` : `Dial ${target.position - 1} turn`;
		}
		return target.controller;
	}
	$: armedLabel = armed ? boxName(armed) : "";
	const fits = (action: Action, target: Context | null) => !target || action.controllers.includes(target.controller);
	function pick(action: Action) {
		if (!armed || !fits(action, armed)) return;
		placeAction.set({ context: armed, action });
	}

	// Tabs never wrap: the row scrolls sideways. Wheel up moves it right, wheel down left.
	let tabsEl: HTMLDivElement;
	let fadeLeft = false;
	let fadeRight = false;
	function updateFade() {
		if (!tabsEl) return;
		fadeLeft = tabsEl.scrollLeft > 2;
		fadeRight = tabsEl.scrollLeft + tabsEl.clientWidth < tabsEl.scrollWidth - 2;
	}
	function tabsWheel(event: WheelEvent) {
		if (!tabsEl || tabsEl.scrollWidth <= tabsEl.clientWidth) return;
		event.preventDefault();
		tabsEl.scrollLeft += Math.abs(event.deltaX) > Math.abs(event.deltaY) ? event.deltaX : -event.deltaY;
		updateFade();
	}
	$: if (sorted && !minimized) tick().then(updateFade);
</script>

<svelte:window
	on:resize={() => {
		windowHeight = globalThis.innerHeight;
		updateFade();
	}}
/>

<div class="relative shrink-0 bg-neutral-900 border-t border-neutral-700 select-none" class:cursor-ns-resize={resizing}>
	{#if !minimized}
		<!-- A focusable separator is the standard resize handle (arrow keys resize too). -->
		<!-- svelte-ignore a11y-no-noninteractive-tabindex a11y-no-noninteractive-element-interactions -->
		<div
			class="absolute left-0 right-0 -top-1.5 h-3 z-[5] cursor-ns-resize"
			role="separator"
			aria-orientation="horizontal"
			aria-label="Resize the actions panel"
			aria-valuemin={Math.round(minHeight)}
			aria-valuemax={Math.round(maxHeight)}
			aria-valuenow={Math.round(shownHeight)}
			tabindex="0"
			title="Drag to resize"
			on:pointerdown={startResize}
			on:pointermove={moveResize}
			on:pointerup={endResize}
			on:pointercancel={endResize}
			on:keydown={resizeKey}
		></div>
	{/if}
	<button
		class="absolute left-1/2 -translate-x-1/2 -top-[26px] z-10 flex items-center justify-center w-[72px] h-[26px] rounded-t-xl bg-neutral-900 border border-b-0 border-neutral-700 text-neutral-300 hover:text-neutral-100 transition-colors"
		aria-label={minimized ? "Show actions" : "Hide actions"}
		title={minimized ? "Show actions" : "Hide actions"}
		aria-expanded={!minimized}
		on:click={() => setMinimized(!minimized)}
	>
		{#if minimized}<CaretUp size="16" weight="bold" />{:else}<CaretDown size="16" weight="bold" />{/if}
	</button>

	{#if !minimized}
		<div in:trayIn out:trayOut>
			<div class="flex flex-col gap-2 p-2.5" style={`zoom: ${$trayScale}`}>
				<div class="flex flex-row items-center gap-2 min-w-0">
					<div
						bind:this={tabsEl}
						class="tray-tabs flex flex-row items-center gap-1.5 grow min-w-0 overflow-x-auto"
						class:fade-left={fadeLeft}
						class:fade-right={fadeRight}
						role="tablist"
						aria-label="Action categories"
						on:wheel|nonpassive={tabsWheel}
						on:scroll={updateFade}
					>
						{#each sorted as [name, category] (name)}
							{@const icon = categoryIcon(name, category, plugins)}
							{@const on = !query.trim() && name == selected}
							<button
								class="flex flex-row items-center gap-2 shrink-0 h-10 px-3.5 rounded-full border text-sm whitespace-nowrap transition-colors {on
									? 'bg-neutral-800 text-neutral-100'
									: 'border-neutral-700 text-neutral-300 hover:bg-neutral-800'}"
								style={on ? "border-color: var(--orvo-accent)" : ""}
								role="tab"
								aria-selected={on}
								on:click={(event) => selectTab(name, event)}
							>
								{#if icon}<img src={icon} alt="" class="w-5 h-5 rounded-xs" />{/if}
								<span>{name}</span>
								<span class="text-xs text-neutral-400">{category.actions.length}</span>
							</button>
						{/each}
					</div>

					{#if armed}
						<span
							class="shrink-0 h-10 px-3.5 flex items-center rounded-full bg-neutral-800 border text-sm text-neutral-100 whitespace-nowrap"
							style="border-color: var(--orvo-accent)"
							title="Click an action below to put it on {armedLabel}"
						>
							Adding to&nbsp;<strong>{armedLabel}</strong>
						</span>
					{/if}

					<label
						class="tray-search flex flex-row items-center shrink-0 h-10 bg-neutral-800 border border-neutral-700 rounded-full overflow-hidden cursor-text"
						class:open={query != ""}
						title={$t("action_list.search_placeholder")}
					>
						<MagnifyingGlass size="14" class="shrink-0 ml-[12px] mr-1 text-neutral-300" />
						<input
							bind:value={query}
							class="w-full p-1 pr-3 text-sm text-neutral-200 bg-transparent"
							placeholder={$t("action_list.search_placeholder")}
							type="search"
							spellcheck="false"
						/>
					</label>
				</div>

				<div class="relative overflow-hidden" style={`height: ${shownHeight / $trayScale}px`}>
					{#key gridKey}
						<div
							class="tray-grid absolute inset-0 grid gap-1.5 overflow-y-auto"
							role="listbox"
							aria-label={query.trim() ? "Search results" : selected}
							in:slideIn
							out:slideOut
						>
							{#each shown as action (cubeKey(action))}
								<div
									class="flex flex-col items-center justify-center gap-1.5 h-[86px] px-1 rounded-xl bg-neutral-800 border border-neutral-700 hover:border-neutral-500 transition-colors {armed
										? fits(action, armed)
											? 'cursor-pointer'
											: 'opacity-40 cursor-not-allowed'
										: 'cursor-grab active:cursor-grabbing'}"
									title={$localisations?.[action.plugin]?.[action.uuid]?.Tooltip ?? action.tooltip}
									role="option"
									aria-selected="false"
									aria-disabled={!fits(action, armed)}
									aria-label={nameOf(action)}
									tabindex="0"
									on:pointerdown={(event) =>
										pressToDrag(event, () => ({ kind: "action", action, icon: cubeIcon(action, $actionLooks), name: cubeName(action, $actionLooks) }))}
									on:click={() => pick(action)}
									on:contextmenu|preventDefault={() => (editingLook = action)}
									on:keydown={(event) => {
										if ((event.ctrlKey || event.metaKey) && event.key == "c") copiedItem.set({ type: "action", action });
										else if (event.key == "Enter") pick(action);
									}}
								>
									<img src={cubeIcon(action, $actionLooks)} alt="" class="w-9 h-9 rounded-lg border border-neutral-700 pointer-events-none" />
									<span class="tray-name text-xs leading-tight text-center text-neutral-200 pointer-events-none">{cubeName(action, $actionLooks)}</span>
								</div>
							{:else}
								{#if selected == SOUNDBOARD && !query.trim()}
									<div class="col-span-full self-center flex flex-col items-center gap-2 text-sm text-neutral-400">
										<p>No sounds yet. Add some on the Soundboard page, then put them on keys from here.</p>
										<button
											class="px-3 h-8 rounded-lg text-sm font-semibold text-white"
											style="background: var(--orvo-accent)"
											on:click={() => appView.set("soundboard")}>Open Soundboard</button
										>
									</div>
								{:else}
									<p class="col-span-full self-center text-center text-sm text-neutral-400">No actions found.</p>
								{/if}
							{/each}
						</div>
					{/key}
				</div>
			</div>
		</div>
	{/if}
</div>

{#if editingLook}
	<ActionLookEditor action={editingLook} defaultIcon={actionIcon(editingLook)} defaultName={nameOf(editingLook)} on:close={() => (editingLook = null)} />
{/if}

<style>
	/* Search is a round button until it is used, so the tabs keep the room. */
	.tray-search {
		width: 2.5rem;
		transition: width 0.15s;
	}
	.tray-search:focus-within,
	.tray-search.open {
		width: 11rem;
	}
	.tray-tabs {
		scrollbar-width: none;
	}
	.tray-tabs::-webkit-scrollbar {
		display: none;
	}
	.tray-tabs.fade-left {
		mask-image: linear-gradient(to right, transparent, black 2.5rem);
	}
	.tray-tabs.fade-right {
		mask-image: linear-gradient(to left, transparent, black 2.5rem);
	}
	.tray-tabs.fade-left.fade-right {
		mask-image: linear-gradient(to right, transparent, black 2.5rem, black calc(100% - 2.5rem), transparent);
	}
	/* As many rows of cubes as the panel's height fits; more than that scrolls. */
	.tray-grid {
		grid-template-columns: repeat(auto-fill, minmax(104px, 1fr));
		grid-auto-rows: 86px;
		align-content: start;
	}
	.tray-name {
		display: -webkit-box;
		-webkit-line-clamp: 2;
		line-clamp: 2;
		-webkit-box-orient: vertical;
		overflow: hidden;
	}
</style>
