<script lang="ts">
	import type { ActionInstance } from "$lib/ActionInstance";
	import type { Context } from "$lib/Context";
	import type { DeviceInfo } from "$lib/DeviceInfo";
	import type { Profile } from "$lib/Profile";
	import type { CopiedItem } from "$lib/propertyInspector";

	import ArrowsClockwise from "phosphor-svelte/lib/ArrowsClockwise";
	import HandTap from "phosphor-svelte/lib/HandTap";
	import Key from "./Key.svelte";

	import { t } from "$lib/i18n";
	import { inspectedInstance, inspectedParentAction, placeAction } from "$lib/propertyInspector";
	import { profileManager } from "$lib/singletons";
	import { listen } from "@tauri-apps/api/event";
	import { onDestroy, tick } from "svelte";

	import { invoke } from "@tauri-apps/api/core";
	import { finishSoundKey, plainAction } from "$lib/soundboard";
	import { drag, dropTarget, onDrop, type DragPayload, type DropTarget } from "$lib/drag";
	import { pushUndo } from "$lib/undo";
	import { EASE, EASE_OUT, MED, PANEL_MS, calm, lite, moving, play, quietLanding } from "$lib/motion";
	import { count } from "$lib/perf";
	import { fade } from "svelte/transition";

	export let device: DeviceInfo;
	export let profile: Profile;

	export let selectedDevice: string;

	// Orvo: drops from the drag system (tray actions and boxes being moved). A tray action on a
	// taken box replaces it; a box dropped on another box swaps them. Ctrl+Z undoes either.
	const arrayFor = (controller: string) => (controller == "Encoder" ? profile.sliders : controller == "Infobar" ? profile.infobars : profile.keys);
	const slotAt = (context: Context) => arrayFor(context.controller)[context.position] ?? null;
	function setSlot(context: Context, instance: ActionInstance | null) {
		arrayFor(context.controller)[context.position] = instance;
		profile = profile;
	}
	const contextKey = (c: Context, index = 0) => `${c.device}.${c.profile}.${c.controller}.${c.position}.${index}`;

	async function dropOnBox(payload: DragPayload, target: DropTarget): Promise<boolean> {
		if (target.kind != "box" || target.context.device != device.id || target.context.profile != profile.id) return false;
		const destination = target.context;
		if (payload.kind == "action") {
			if (!payload.action.controllers.includes(destination.controller)) return true;
			const old = slotAt(destination);
			const stash: string | null = old ? await invoke("orvo_stash_instance", { context: destination }) : null;
			if (old) setSlot(destination, null);
			const created = await finishSoundKey(await invoke("create_instance", { context: destination, action: plainAction(payload.action) }), payload.action);
			setSlot(destination, created);
			showDialSide(destination);
			if (created) inspectedInstance.set(created.context);
			const page = profile.id;
			pushUndo("drop", async () => {
				if (profile.id != page) return;
				const now = slotAt(destination);
				if (now) await invoke("remove_instance", { context: now.context });
				setSlot(destination, null);
				if (stash) setSlot(destination, await invoke("orvo_unstash_instance", { stash }));
				inspectedInstance.set(destination);
				await reloadProfile();
			});
			return true;
		}
		const source = payload.source;
		const swap = async () => {
			// Where the two boxes are now, so each can be seen travelling to the other's place.
			const boxOf = (c: Context) => padEl?.querySelector<HTMLElement>(`[data-orvo-box="${c.controller}.${c.position}"]`);
			const [elA, elB] = [boxOf(source), boxOf(destination)];
			const [rectA, rectB] = [elA?.getBoundingClientRect(), elB?.getBoundingClientRect()];
			const result: [ActionInstance | null, ActionInstance | null] | null = await invoke("swap_instances", { a: source, b: destination });
			if (!result) return false;
			quietLanding();
			setSlot(source, result[0]);
			setSlot(destination, result[1]);
			if (rectA && rectB) {
				const dx = (rectB.left - rectA.left) / padZoom;
				const dy = (rectB.top - rectA.top) / padZoom;
				for (const [el, held, x, y] of [[elA, result[0], dx, dy], [elB, result[1], -dx, -dy]] as [HTMLElement | null | undefined, ActionInstance | null, number, number][]) {
					if (!el || !held) continue;
					el.style.zIndex = "5";
					const moving = play(el, { translate: [`${x}px ${y}px`, "0px 0px"] }, 260, EASE);
					if (moving) moving.onfinish = () => (el.style.zIndex = "");
					else el.style.zIndex = "";
				}
			}
			return true;
		};
		const wasInspected = $inspectedInstance == contextKey(source);
		if (!(await swap())) return true;
		showDialSide(destination);
		if (wasInspected) inspectedInstance.set(contextKey(destination));
		const page = profile.id;
		pushUndo("move", async () => {
			if (profile.id != page) return;
			await swap();
			await reloadProfile();
		});
		return true;
	}
	const stopDrops = onDrop(dropOnBox);
	onDestroy(stopDrops);

	async function handlePaste(item: CopiedItem, destination: Context) {
		let array = destination.controller == "Encoder" ? profile.sliders : destination.controller == "Infobar" ? profile.infobars : profile.keys;

		if (item.type == "action") {
			if (array[destination.position]) return;
			array[destination.position] = await finishSoundKey(await invoke("create_instance", { context: destination, action: plainAction(item.action) }), item.action);
			profile = profile;
			return;
		}

		let response: ActionInstance = await invoke("move_instance", { source: item.source, destination, retain: true });
		if (response) {
			array[destination.position] = response;
			profile = profile;
		}
	}

	// A click only clears the selection when it also started on the background. Opening the action
	// tray mid-click shrinks the pad, so the release can land beside the box that was pressed.
	let pressStartedOnBox = false;
	function notePress(event: PointerEvent) {
		pressStartedOnBox = !!(event.target as HTMLElement | null)?.closest?.("canvas, button");
	}
	function clearOnBackground() {
		if (!pressStartedOnBox) inspectedInstance.set(null);
		pressStartedOnBox = false;
	}

	// Orvo: the action tray puts an action on the selected empty box (click a box, then click an action).
	$: if ($placeAction && $placeAction.context.device == device.id && $placeAction.context.profile == profile.id) {
		const { context, action } = $placeAction;
		placeAction.set(null);
		handlePaste({ type: "action", action }, context).then(async () => {
			await tick();
			const array = context.controller == "Encoder" ? profile.sliders : context.controller == "Infobar" ? profile.infobars : profile.keys;
			if (array[context.position]) inspectedInstance.set(`${context.device}.${context.profile}.${context.controller}.${context.position}.0`);
		});
	}

	// Orvo: NineDeck shows its slider as a tall bar beside the keys, moving live with the real one.
	$: isNineDeck = device.id.startsWith("nd-");
	// The M1 has 12 keys (4 rows), 2 sliders and 2 dials; the 9-key jig has one slider.
	$: isM1 = isNineDeck && device.rows == 4;
	$: sliderCount = isNineDeck ? Math.min(device.encoders, isM1 ? 2 : 1) : 0;
	$: dialCount = isM1 ? Math.max(0, Math.min(2, device.encoders - sliderCount)) : 0;
	let sliderValues: (number | null)[] = [null, null];
	const sliderWaiting: (number | null)[] = [null, null];

	// Each dial has one box that shows either its push button ("click") or its turning ("turn");
	// the small button in the box's corner switches between the two.
	let dialMode: ("click" | "turn")[] = ["click", "click"];
	$: dialClick = (i: number): Context => ({ device: device.id, profile: profile.id, controller: "Keypad", position: device.rows * device.columns + i });
	$: dialTurn = (i: number): Context => ({ device: device.id, profile: profile.id, controller: "Encoder", position: sliderCount + i });
	const sameBox = (a: Context, b: Context) => a.controller == b.controller && a.position == b.position && a.profile == b.profile && a.device == b.device;
	function dialSideOf(context: Context): [number, "click" | "turn"] | null {
		for (let i = 0; i < dialCount; i++) {
			if (sameBox(context, dialClick(i))) return [i, "click"];
			if (sameBox(context, dialTurn(i))) return [i, "turn"];
		}
		return null;
	}
	function showDialSide(context: Context) {
		const side = dialSideOf(context);
		if (side) dialMode[side[0]] = side[1];
	}
	async function toggleDial(i: number, box?: HTMLElement | null) {
		// the box turns over like a card: edge-on, swap what it shows, face-on again
		const half = play(box, [{ transform: "perspective(500px) rotateY(0deg)" }, { transform: "perspective(500px) rotateY(88deg)" }], 110, "ease-in");
		if (half) await half.finished.catch(() => {});
		dialMode[i] = dialMode[i] == "click" ? "turn" : "click";
		play(box, [{ transform: "perspective(500px) rotateY(-88deg)" }, { transform: "perspective(500px) rotateY(0deg)" }], 150, EASE_OUT);
		// keep the right panel on what the box shows now
		const context = dialMode[i] == "click" ? dialClick(i) : dialTurn(i);
		const held = slotAt(context);
		inspectedInstance.set(held ? held.context : context);
	}
	// while something is dragged over a dial box: what dropping would do, and on which side
	$: dialHover = (i: number): { verdict: string; side: "click" | "turn" } | null => {
		const target = $drag?.target;
		if (!$drag || target?.kind != "box") return null;
		const side = dialSideOf(target.context);
		return side && side[0] == i ? { verdict: $drag.verdict, side: side[1] } : null;
	};

	// Locks, one per slider and one per dial's turning: locked (default) = that control does the
	// same thing on every page; each page's own action is kept underneath and comes back when
	// unlocked. A dial's push button is an ordinary key and is never locked.
	let locks: boolean[] = [];
	let lockDevice = "";
	$: if (isNineDeck && device.id != lockDevice) {
		lockDevice = device.id;
		invoke("orvo_slider_locks", { device: device.id }).then((v) => (locks = v as boolean[])).catch(() => {});
	}
	async function reloadProfile() {
		try {
			const fresh: Profile = await invoke("get_selected_profile", { device: device.id });
			if (fresh.id == profile.id) {
				profile = fresh;
				lastSliderSync = `${profile.id}|${sliderSig(profile)}`;
			}
		} catch {}
	}
	async function toggleLock(position: number) {
		locks[position] = !(locks[position] ?? true);
		try {
			locks = await invoke("orvo_slider_lock", { device: device.id, profile: profile.id, position, locked: locks[position] });
		} catch {}
		await reloadProfile();
	}
	const sliderSig = (p: Profile) => (p.sliders ?? []).map((s) => (s ? `${s.action.uuid}` : "")).join(",");
	let lastSliderSync = "";
	$: if (isNineDeck && profile && device.encoders > 0) {
		const pageId = profile.id;
		const key = `${pageId}|${sliderSig(profile)}`;
		if (key != lastSliderSync) {
			const samePage = lastSliderSync.startsWith(pageId + "|");
			lastSliderSync = key;
			if (samePage) invoke("orvo_slider_changed", { device: device.id, profile: pageId }).catch(() => {});
			else invoke("orvo_slider_refresh", { device: device.id }).then(reloadProfile).catch(() => {});
		}
	}
	const unlistenSlider = listen("pad_slider", ({ payload }: { payload: { device: string; value: number; index?: number } }) => {
		if (payload.device != device.id) return;
		count("slider moves");
		const index = payload.index ?? 0;
		if (!moving()) sliderValues[index] = payload.value;
		else {
			// a page is sliding: keep only the newest position and show it once the page has landed
			const first = sliderWaiting[index] == null;
			sliderWaiting[index] = payload.value;
			if (first)
				calm().then(() => {
					sliderValues[index] = sliderWaiting[index] ?? sliderValues[index];
					sliderWaiting[index] = null;
				});
		}
	});
	onDestroy(() => unlistenSlider.then((f) => f()));

	// Page bar under the pad: the same ◀ ▶ the pad's page keys use.
	let pages: string[] = [];
	async function loadPages(_id: string) {
		try {
			pages = ((await invoke("get_profiles", { device: device.id })) as string[]).sort((a, b) => a.localeCompare(b));
		} catch {
			pages = [];
		}
	}
	$: loadPages(profile.id);
	$: pageIndex = Math.max(0, pages.indexOf(profile.id));
	const pageName = (id: string) => (id?.includes("/") ? id.split("/")[1] : id);
	function flip(step: number) {
		if (pages.length < 2) return;
		$profileManager?.setProfile(pages[(pageIndex + step + pages.length) % pages.length]);
	}

	// The M1's two touchpoints are its dial push buttons: drawn under the sliders, not as a row.
	$: touchRow = isNineDeck ? 0 : device.touchpoints;
	$: overflowsX = Math.max(device.columns, device.encoders, touchRow) > 8;
	$: overflowsY = device.rows + Math.min(device.encoders, 1) + Math.min(touchRow, 1) > 4;

	// Grid navigation: track focused cell and compute row lengths for arrow key movement.
	let focusedRow = 0;
	let focusedCol = 0;

	$: gridRowLengths = [
		...Array(device.rows).fill(device.columns),
		...(device.encoders > 0 ? [device.encoders] : []),
		...(touchRow > 0 || device.infobars > 0 ? [touchRow + device.infobars] : []),
	];
	$: encoderRowIndex = device.rows;
	$: touchpointRowIndex = device.rows + (device.encoders > 0 ? 1 : 0);
	$: keypadRowWidth = device.columns * 132;

	// Orvo: the action tray sits under the pad, so shrink the pad to fit the room that is left.
	let availableHeight = 0;
	let availableWidth = 0;
	$: naturalWidth = 40 + device.columns * 132 + (isNineDeck ? 24 + 308 : 0);
	$: naturalHeight =
		52 + 40 + (isNineDeck ? Math.max(device.rows * 132, 396) : device.rows * 132 + (device.encoders > 0 ? 132 : 0) + (pages.length > 0 ? 68 : 0)) + (touchRow > 0 ? 132 : 0);
	$: padZoom =
		availableHeight > 0 && availableWidth > 0 && !overflowsX && !overflowsY
			? Math.max(0.5, Math.min(1, (availableHeight - 40) / naturalHeight, (availableWidth - 56) / naturalWidth))
			: 1;

	// Changing page slides the keys in from the side the new page is on, like the pad's screen.
	let padEl: HTMLElement;
	let keysEl: HTMLElement;
	let shownPage = "";
	let shownIndex = 0;
	$: if (profile.id != shownPage) {
		if (shownPage && keysEl) {
			quietLanding();
			let step = pageIndex - shownIndex;
			if (pages.length > 2 && Math.abs(step) == pages.length - 1) step = -step; // wrapped round
			const from = (Math.sign(step) || 1) * 46;
			play(keysEl, [{ translate: `${from}px 0px`, opacity: 0.2 }, { translate: "0px 0px", opacity: 1 }], MED, EASE_OUT);
		}
		shownPage = profile.id;
		shownIndex = pageIndex;
	}

	// The pad moves and resizes to fit when the actions panel opens or closes. Its new place applies
	// at once (one layout pass) and it glides there from where it was, in step with the panel.
	let flipEl: HTMLElement;
	let lastBox: DOMRect | null = null;
	async function settle() {
		await tick();
		if (!flipEl || flipEl.offsetParent == null) return (lastBox = null);
		// Measured against the pad's own area, so a page that is itself sliding (a tab change)
		// can't be mistaken for the pad having moved.
		const [own, room] = [flipEl.getBoundingClientRect(), roomEl?.getBoundingClientRect()];
		const box = new DOMRect(own.left - (room?.left ?? 0), own.top - (room?.top ?? 0), own.width, own.height);
		const was = lastBox;
		lastBox = box;
		if (!was || !box.width || $lite) return;
		const [dx, dy, scale] = [was.left - box.left, was.top - box.top, was.width / box.width];
		// small steps (dragging an edge, resizing the window) follow directly
		if (Math.abs(dx) < 10 && Math.abs(dy) < 10 && Math.abs(scale - 1) < 0.03) return;
		play(flipEl, [{ transformOrigin: "0 0", transform: `translate(${dx}px, ${dy}px) scale(${scale})` }, { transformOrigin: "0 0", transform: "none" }], PANEL_MS, EASE);
	}
	let roomEl: HTMLElement | null = null;
	function watchRoom(node: HTMLElement) {
		roomEl = node;
		const watch = new ResizeObserver(settle);
		watch.observe(node);
		return { destroy: () => watch.disconnect() };
	}

	function flatIndexFromRowCol(row: number, col: number): number {
		let index = 0;
		for (let r = 0; r < row; r++) index += gridRowLengths[r];
		return index + col;
	}

	function rowColFromFlatIndex(flatIndex: number): [number, number] {
		let remaining = flatIndex;
		for (let r = 0; r < gridRowLengths.length; r++) {
			if (remaining < gridRowLengths[r]) return [r, remaining];
			remaining -= gridRowLengths[r];
		}
		return [0, 0];
	}

	function handleGridKeydown(event: KeyboardEvent) {
		const target = event.target as HTMLElement;
		if (target.getAttribute("role") !== "gridcell") return;
		if (!["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;

		event.preventDefault();
		event.stopPropagation();

		let newRow = focusedRow;
		let newCol = focusedCol;

		switch (event.key) {
			case "ArrowRight":
				newCol = Math.min(focusedCol + 1, gridRowLengths[focusedRow] - 1);
				break;
			case "ArrowLeft":
				newCol = Math.max(focusedCol - 1, 0);
				break;
			case "ArrowDown":
				newRow = Math.min(focusedRow + 1, gridRowLengths.length - 1);
				newCol = Math.min(focusedCol, gridRowLengths[newRow] - 1);
				break;
			case "ArrowUp":
				newRow = Math.max(focusedRow - 1, 0);
				newCol = Math.min(focusedCol, gridRowLengths[newRow] - 1);
				break;
			case "Home":
				newCol = 0;
				break;
			case "End":
				newCol = gridRowLengths[focusedRow] - 1;
				break;
		}

		if (newRow === focusedRow && newCol === focusedCol) return;

		focusedRow = newRow;
		focusedCol = newCol;

		const grid = event.currentTarget as HTMLElement;
		const cells = grid.querySelectorAll("[role='gridcell']");
		(cells[flatIndexFromRowCol(newRow, newCol)] as HTMLElement)?.focus();
	}

	function handleGridFocusin(event: FocusEvent) {
		const grid = event.currentTarget as HTMLElement;
		const cells = Array.from(grid.querySelectorAll("[role='gridcell']"));
		const index = cells.indexOf(event.target as Element);
		if (index === -1) return;
		[focusedRow, focusedCol] = rowColFromFlatIndex(index);
	}
</script>

{#key device}
	<span id="grid-description" class="sr-only">{$t("device_view.grid_description")}</span>
	<div
		class="flex flex-col justify-center grow min-h-0 px-6 py-4 overflow-auto"
		bind:clientHeight={availableHeight}
		bind:clientWidth={availableWidth}
		class:items-center={device.columns <= 9}
		class:hidden={$inspectedParentAction || selectedDevice != device.id}
		class:device-fade-x={overflowsX && !overflowsY}
		class:device-fade-y={overflowsY && !overflowsX}
		class:device-fade-xy={overflowsX && overflowsY}
		role="grid"
		aria-label={device.name}
		aria-describedby="grid-description"
		tabindex="-1"
		use:watchRoom
		on:pointerdown|capture={notePress}
		on:click={clearOnBackground}
		on:keyup={() => inspectedInstance.set(null)}
		on:keydown|capture={handleGridKeydown}
		on:focusin={handleGridFocusin}
	>
		<div bind:this={flipEl} class="flex flex-col" class:items-center={device.columns <= 9} in:fade={{ duration: 220 }}>
		<div class="flex flex-col" class:items-center={device.columns <= 9} style={`zoom: ${padZoom}; --orvo-zoom: ${padZoom}`}>
		<div class="flex items-baseline gap-3 mb-5 flex-wrap" style={`max-width: ${Math.max(keypadRowWidth, 440) + 48}px; width: 100%`}>
			<h1 class="m-0 text-2xl font-bold tracking-tight text-neutral-100">{pageName(profile.id)}</h1>
			<span class="text-sm text-neutral-400">Page {pageIndex + 1} of {Math.max(pages.length, 1)} · click a box to edit it</span>
		</div>
		<div bind:this={padEl} class="p-5 rounded-3xl bg-neutral-900 border border-neutral-700" style="box-shadow: var(--orvo-shadow)">
		<div class="flex flex-row items-start gap-6">
		<div bind:this={keysEl} class="flex flex-col" role="rowgroup">
			{#each { length: device.rows } as _, r}
				<div class="flex flex-row" role="row">
					{#each { length: device.columns } as _, c}
						<Key
							context={{ device: device.id, profile: profile.id, controller: "Keypad", position: r * device.columns + c }}
							bind:inslot={profile.keys[r * device.columns + c]}
							{handlePaste}
							size={device.id.startsWith("sd-") && device.rows == 4 && device.columns == 8 ? 192 : 144}
							label="{$t('device_view.key')} {String.fromCharCode(65 + r)}{c + 1}"
							tabindex={focusedRow === r && focusedCol === c ? 0 : -1}
						/>
					{/each}
				</div>
			{/each}
		</div>

		{#if isNineDeck}
			<!-- Same layout as the pad's screen: page keys at the top, a level bar per slider under
			     them, and on the M1 a dial under each bar. -->
			<div class="flex flex-row gap-3" aria-label="Page keys, sliders and dials">
				{#each [0, 1] as i}
					<div class="flex flex-col gap-3 w-[148px]">
						<button
							class="flex items-center justify-center h-[128px] rounded-2xl bg-neutral-800 border border-neutral-600 text-3xl text-neutral-200 hover:border-blue-500 transition-colors"
							aria-label={i == 0 ? "Previous page" : "Next page"}
							title={i == 0 ? "Previous page" : "Next page"}
							on:click|stopPropagation={() => flip(i == 0 ? -1 : 1)}>{i == 0 ? "◀" : "▶"}</button
						>
						{#if i < sliderCount}
							<div
								class="relative flex flex-col items-center justify-center rounded-2xl border border-neutral-600 bg-neutral-800 overflow-hidden"
								style="height: 244px"
								role="gridcell"
								aria-label="Slider {i + 1}{sliderValues[i] != null ? `, ${Math.round((sliderValues[i] ?? 0) / 10)}%` : ''}"
							>
								<div class="absolute left-0 right-0 bottom-0 transition-[height] duration-75" style={`height: ${(sliderValues[i] ?? 0) / 10}%; background: var(--orvo-accent); opacity: 0.28`}></div>
								<span class="absolute top-2 left-0 right-0 text-center text-lg font-bold text-neutral-100 tabular-nums">{sliderValues[i] != null ? Math.round((sliderValues[i] ?? 0) / 10) : "–"}</span>
								<button
									class="absolute top-1.5 right-1.5 z-10 p-1 rounded-md hover:bg-neutral-700 {(locks[i] ?? true) ? 'text-neutral-200' : 'text-neutral-500'}"
									title={(locks[i] ?? true) ? "Locked: this slider does the same thing on every page. Click to unlock (each page gets its own)." : "Unlocked: each page has its own action for this slider. Click to lock one for all pages."}
									aria-label={(locks[i] ?? true) ? "Locked to all pages" : "Set per page"}
									aria-pressed={locks[i] ?? true}
									on:click|stopPropagation={() => toggleLock(i)}
								>
									<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round">
										<rect x="4" y="11" width="16" height="10" rx="2" />
										{#if locks[i] ?? true}<path d="M8 11V7a4 4 0 0 1 8 0v4" />{:else}<path d="M8 11V7a4 4 0 0 1 7.5-2" />{/if}
									</svg>
								</button>
								<div class="mt-6">
									<Key
										context={{ device: device.id, profile: profile.id, controller: "Encoder", position: i }}
										bind:inslot={profile.sliders[i]}
										{handlePaste}
										square={true}
										label="Slider {i + 1}"
										tabindex={-1}
									/>
								</div>
							</div>
						{:else}
							<div class="rounded-2xl border border-dashed border-neutral-700" style="height: 244px" title="This pad has one slider"></div>
						{/if}
						{#if i < dialCount}
							{@const hover = dialHover(i)}
							<!-- One box per dial. It shows the push button's action or the turn's action; the
							     corner button switches. A dropped action goes to the side it fits. -->
							<div
								class="relative flex items-center justify-center h-[132px] rounded-2xl border border-neutral-600 bg-neutral-800"
								use:dropTarget={{
									kind: "dial",
									click: dialClick(i),
									turn: dialTurn(i),
									clickOccupied: !!profile.keys[device.rows * device.columns + i],
									turnOccupied: !!profile.sliders[sliderCount + i],
									showing: dialMode[i],
								}}
							>
								<div class:hidden={dialMode[i] != "click"}>
									<Key
										context={dialClick(i)}
										bind:inslot={profile.keys[device.rows * device.columns + i]}
										{handlePaste}
										ownDrop={false}
										label="Dial {i + 1} push button"
										tabindex={-1}
									/>
								</div>
								<div class:hidden={dialMode[i] != "turn"}>
									<Key
										context={dialTurn(i)}
										bind:inslot={profile.sliders[sliderCount + i]}
										{handlePaste}
										ownDrop={false}
										label="Dial {i + 1} turn"
										tabindex={-1}
									/>
								</div>
								{#if hover && hover.verdict != "none"}
									<div
										class="absolute inset-0 rounded-2xl pointer-events-none border-4 flex items-end justify-center pb-1"
										style={`border-color: ${hover.verdict == "blocked" ? "#f87171" : hover.verdict == "swap" || hover.verdict == "replace" ? "#fb923c" : "var(--orvo-accent)"}; background: rgb(0 0 0 / 0.25)`}
										aria-hidden="true"
									>
										{#if hover.verdict != "blocked"}<span class="text-[11px] font-semibold text-neutral-100">{hover.side == "click" ? "Click" : "Turn"}</span>{/if}
									</div>
								{/if}
								<button
									class="absolute top-1 left-1 z-10 flex items-center gap-1 h-6 px-1.5 rounded-md text-[11px] font-semibold bg-neutral-900 border border-neutral-600 text-neutral-200 hover:border-blue-500 transition-colors"
									title={dialMode[i] == "click" ? "Showing what pushing the dial does. Click to show what turning it does." : "Showing what turning the dial does. Click to show what pushing it does."}
									aria-label="Dial {i + 1}: showing {dialMode[i] == 'click' ? 'push button' : 'turn'}. Switch."
									on:click|stopPropagation={(e) => toggleDial(i, e.currentTarget.parentElement)}
								>
									{#if dialMode[i] == "click"}<HandTap size="13" weight="bold" />Click{:else}<ArrowsClockwise size="13" weight="bold" />Turn{/if}
								</button>
								{#if dialMode[i] == "turn"}
									<!-- the lock is for what turning does; the push button is never locked -->
								<button
									class="absolute top-1.5 right-1.5 z-10 p-1 rounded-md hover:bg-neutral-700 {(locks[sliderCount + i] ?? true) ? 'text-neutral-200' : 'text-neutral-500'}"
									title={(locks[sliderCount + i] ?? true) ? "Locked: turning this dial does the same thing on every page. Click to unlock (each page gets its own)." : "Unlocked: each page has its own action for turning this dial. Click to lock one for all pages."}
									aria-label={(locks[sliderCount + i] ?? true) ? "Locked to all pages" : "Set per page"}
									aria-pressed={locks[sliderCount + i] ?? true}
									on:click|stopPropagation={() => toggleLock(sliderCount + i)}
								>
									<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round">
										<rect x="4" y="11" width="16" height="10" rx="2" />
										{#if locks[sliderCount + i] ?? true}<path d="M8 11V7a4 4 0 0 1 8 0v4" />{:else}<path d="M8 11V7a4 4 0 0 1 7.5-2" />{/if}
									</svg>
								</button>
								{/if}
							</div>
						{/if}
					</div>
				{/each}
			</div>
		{/if}
		</div>

		{#if !isNineDeck}
		<div class="flex flex-row justify-between" role="row" style={`width: ${keypadRowWidth}px;`}>
			{#each { length: device.encoders } as _, i}
				<Key
					context={{ device: device.id, profile: profile.id, controller: "Encoder", position: i }}
					bind:inslot={profile.sliders[i]}
					{handlePaste}
					size={device.id.startsWith("sd-") && device.rows == 4 && device.columns == 8 ? 192 : 144}
					label="{$t('device_view.encoder')} {i + 1}"
					tabindex={focusedRow === encoderRowIndex && focusedCol === i ? 0 : -1}
				/>
			{/each}
		</div>
		{/if}

		<div class="flex flex-row items-center" role="row">
			{#each { length: touchRow } as _, i}
				<!-- On the Stream Deck Neo, the infobar display sits physically between the two touchpoints. -->
				{#if device.infobars > 0 && i === 1}
					{#each { length: device.infobars } as _, j}
						<div class="px-3.5 py-[3.5px]">
							<Key
								context={{ device: device.id, profile: profile.id, controller: "Infobar", position: j }}
								bind:inslot={profile.infobars[j]}
								{handlePaste}
								size={device.id.startsWith("sd-") && device.rows == 4 && device.columns == 8 ? 192 : 144}
								width={248}
								height={58}
							/>
						</div>
					{/each}
				{/if}
				<Key
					context={{ device: device.id, profile: profile.id, controller: "Keypad", position: device.rows * device.columns + i }}
					bind:inslot={profile.keys[device.rows * device.columns + i]}
					{handlePaste}
					size={device.id.startsWith("sd-") && device.rows == 4 && device.columns == 8 ? 192 : 144}
					isTouchPoint
					label="{$t('device_view.touchpoint')} {i + 1}"
					tabindex={focusedRow === touchpointRowIndex && focusedCol === i ? 0 : -1}
				/>
			{/each}
		</div>
		</div>

		{#if pages.length > 0 && !isNineDeck}
			<div class="flex items-center justify-center gap-3 mt-5" role="group" aria-label="Page keys">
				<button
					class="flex items-center justify-center w-14 h-12 rounded-xl bg-neutral-900 border border-neutral-700 text-neutral-200 hover:border-blue-500 transition-colors"
					aria-label="Previous page"
					on:click|stopPropagation={() => flip(-1)}>◀</button
				>
				<span class="min-w-40 text-center text-sm text-neutral-300"><span class="font-semibold text-neutral-100">{pageName(profile.id)}</span> · {pageIndex + 1}/{pages.length}</span>
				<button
					class="flex items-center justify-center w-14 h-12 rounded-xl bg-neutral-900 border border-neutral-700 text-neutral-200 hover:border-blue-500 transition-colors"
					aria-label="Next page"
					on:click|stopPropagation={() => flip(1)}>▶</button
				>
			</div>
		{/if}
		</div>
		</div>
	</div>
{/key}

<style>
	.device-fade-x {
		mask-image: linear-gradient(to right, transparent, black 7.5rem, black calc(100% - 7.5rem), transparent);
	}
	.device-fade-y {
		mask-image: linear-gradient(to bottom, transparent, black 7.5rem, black calc(100% - 7.5rem), transparent);
	}
	.device-fade-xy {
		mask-image:
			linear-gradient(to right, transparent, black 7.5rem, black calc(100% - 7.5rem), transparent),
			linear-gradient(to bottom, transparent, black 7.5rem, black calc(100% - 7.5rem), transparent);
		mask-composite: intersect;
	}
</style>
