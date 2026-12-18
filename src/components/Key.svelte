<script lang="ts">
	import type { ActionInstance } from "$lib/ActionInstance";
	import type { ActionState } from "$lib/ActionState";
	import type { Context } from "$lib/Context";
	import type { CopiedItem } from "$lib/propertyInspector";

	import Clipboard from "phosphor-svelte/lib/Clipboard";
	import Copy from "phosphor-svelte/lib/Copy";
	import PencilSimple from "phosphor-svelte/lib/PencilSimple";
	import Plus from "phosphor-svelte/lib/Plus";
	import Trash from "phosphor-svelte/lib/Trash";
	import InstanceEditor from "./InstanceEditor.svelte";

	import { t } from "$lib/i18n";
	import { copiedItem, inspectedInstance, inspectedParentAction, openContextMenu } from "$lib/propertyInspector";
	import { CanvasLock, renderImage, wantsVolumeBadge } from "$lib/rendererHelper";
	import { settings } from "$lib/settings";
	import { drag, dropTarget, pressToDrag, verdictForBox } from "$lib/drag";
	import { landingQuiet } from "$lib/motion";
	import { getWebserverUrl } from "$lib/ports";

	import { invoke } from "@tauri-apps/api/core";
	import { listen } from "@tauri-apps/api/event";
	import { tick } from "svelte";

	export let context: Context | null;
	export let label: string = "";
	export let tabindex: number = 0;
	export let role: string = "gridcell";

	// One-way binding for slot data.
	export let inslot: ActionInstance | null;
	let slot: ActionInstance | null;
	let lastInslot: ActionInstance | null | undefined;
	let landed = false;
	let lastPage: string | undefined;
	const update = (inslot: ActionInstance | null) => {
		if (inslot === lastInslot) return;
		if (inslot && context && inslot.context.split(".")[0] != context.device) return;
		// an action put on an empty box lands with a small pop (not when the whole page changes)
		if (active && inslot && lastInslot === null && lastPage == context?.profile && !landingQuiet()) {
			landed = true;
			setTimeout(() => (landed = false), 300);
		}
		lastPage = context?.profile;
		lastInslot = inslot;
		slot = inslot;
	};
	$: update(inslot);

	export let active: boolean = true;
	export let scale: number = 1;
	export let isTouchPoint: boolean = false;
	export let square: boolean = false; // Orvo: show an encoder/slider slot as a square box
	export let ownDrop: boolean = true; // false: something around this box takes the drops for it
	let pressed: boolean = false;

	let state: ActionState | undefined;
	$: {
		if (!slot) {
			state = undefined;
		} else {
			state = slot.states[slot.current_state];
		}
	}

	listen("update_state", ({ payload }: { payload: { context: string; contents: ActionInstance | null } }) => {
		if (payload.context == slot?.context) slot = payload.contents;
	});

	listen("key_moved", ({ payload }: { payload: { context: Context; pressed: boolean } }) => {
		if (JSON.stringify(context) == JSON.stringify(payload.context)) pressed = payload.pressed;
	});

	function select(event: MouseEvent | KeyboardEvent) {
		if (event instanceof MouseEvent && event.ctrlKey) return;
		$openContextMenu = null;
		if (!slot) {
			$inspectedInstance = context;
			return;
		}
		if (slot.action.uuid == "opendeck.multiaction" || slot.action.uuid == "opendeck.toggleaction") {
			$inspectedParentAction = context;
		} else {
			$inspectedInstance = slot.context;
		}
	}

	function onfocus() {
		$openContextMenu = null;
		if (!slot) {
			$inspectedInstance = context;
			return;
		}
		if (slot.action.uuid != "opendeck.multiaction" && slot.action.uuid != "opendeck.toggleaction") {
			$inspectedInstance = slot.context;
		} else {
			$inspectedInstance = context;
		}
	}

	let contextMenuEl: HTMLDivElement;
	async function contextMenu(event: MouseEvent | KeyboardEvent) {
		event.preventDefault();
		event.stopPropagation();
		if (!active || !context) return;
		const rect = canvas.getBoundingClientRect();
		// The menu is placed on the page itself (not inside the pad, which may be shrunk or
		// scrolled), so the pointer's position on the window is where it opens.
		const x = event instanceof MouseEvent && event.clientX ? event.clientX : rect.left;
		const y = event instanceof MouseEvent && event.clientY ? event.clientY : rect.bottom;
		$openContextMenu = { context, x, y };
		await tick();
		if (contextMenuEl) {
			// keep it on screen
			const m = contextMenuEl.getBoundingClientRect();
			contextMenuEl.style.left = `${Math.max(4, Math.min(x, window.innerWidth - m.width - 4))}px`;
			contextMenuEl.style.top = `${Math.max(4, Math.min(y, window.innerHeight - m.height - 4))}px`;
		}
		contextMenuEl?.querySelector("button")?.focus();
	}
	function toBody(node: HTMLElement) {
		document.body.appendChild(node);
		return { destroy: () => node.remove() };
	}
	function edit() {
		$openContextMenu = null;
		if (!context) return;
		if (!slot) $inspectedInstance = context;
		else if (slot.action.uuid == "opendeck.multiaction" || slot.action.uuid == "opendeck.toggleaction") $inspectedParentAction = context;
		else $inspectedInstance = slot.context;
	}

	let showEditor = false;

	// The full editor lives in the right panel while this box is selected.
	$: inspectedHere = !!slot && active && $inspectedInstance == slot.context;
	function portal(node: HTMLElement) {
		let frame = 0;
		const place = () => {
			const target = document.getElementById("orvo-instance-editor-slot");
			if (target) target.appendChild(node);
			else frame = requestAnimationFrame(place);
		};
		place();
		return {
			destroy() {
				cancelAnimationFrame(frame);
				node.remove();
			},
		};
	}

	function copy() {
		$openContextMenu = null;
		if (!context || !slot) return;
		copiedItem.set({ type: "instance", source: context });
	}

	export let handlePaste: ((item: CopiedItem, destination: Context) => Promise<void>) | undefined = undefined;
	async function paste() {
		$openContextMenu = null;
		if (!$copiedItem || !context || !handlePaste) return;
		await handlePaste($copiedItem, context);
		await tick();
		$inspectedInstance = `${context.device}.${context.profile}.${context.controller}.${context.position}.0`;
	}

	// Paste onto a box that already has an action: replace it.
	async function pasteOver() {
		$openContextMenu = null;
		if (!$copiedItem || !context || !handlePaste || !slot) return;
		const item = $copiedItem;
		if (item.type == "instance" && item.source.device == context.device && item.source.profile == context.profile && item.source.controller == context.controller && item.source.position == context.position) return;
		await invoke("remove_instance", { context: slot.context });
		slot = null;
		inslot = slot;
		await tick();
		await handlePaste(item, context);
		await tick();
		$inspectedInstance = `${context.device}.${context.profile}.${context.controller}.${context.position}.0`;
	}

	async function clear() {
		$openContextMenu = null;
		if (!slot) return;
		await invoke("remove_instance", { context: slot.context });
		showEditor = false;
		slot = null;
		inslot = slot;
		await tick();
		$inspectedInstance = context;
	}

	let showAlert: boolean = false;
	let showOk: boolean = false;
	let timeouts: number[] = [];
	listen("show_alert", ({ payload }: { payload: string }) => {
		if (!slot || payload != slot.context) return;
		timeouts.forEach(clearTimeout);
		showOk = false;
		showAlert = true;
		timeouts.push(setTimeout(() => (showAlert = false), 1.5e3));
	});
	listen("show_ok", ({ payload }: { payload: string }) => {
		if (!slot || payload != slot.context) return;
		timeouts.forEach(clearTimeout);
		showAlert = false;
		showOk = true;
		timeouts.push(setTimeout(() => (showOk = false), 1.5e3));
	});

	let canvas: HTMLCanvasElement;
	let lock = new CanvasLock();
	export let size = 144;
	// Canvas resolution defaults to a square `size`, but rectangular controllers (e.g. the Neo's infobar) can override this.
	export let width: number = size;
	export let height: number = size;
	$: (async () => {
		const sl = structuredClone(slot);
		if (!sl) {
			const unlock = await lock.lock();
			try {
				const ctx = canvas?.getContext("2d");
				if (ctx) ctx.clearRect(0, 0, canvas.width, canvas.height);
				if (active) await invoke("update_image", { context, image: null });
			} finally {
				unlock();
			}
		} else {
			const unlock = await lock.lock();
			try {
				let fallback = sl.action.states[sl.current_state]?.image ?? sl.action.icon;
				if (state && canvas) await renderImage(canvas, context, state, fallback, showOk, showAlert, true, active, pressed, $settings?.rotation, wantsVolumeBadge(sl.action.uuid, state.image_override));
			} finally {
				unlock();
			}
		}
	})();

	function clearAndRedraw() {
		canvas?.getContext("2d")?.clearRect(0, 0, canvas.width, canvas.height);
		slot = slot;
	}
	$: if ($settings?.rotation != undefined) {
		clearAndRedraw();
	}

	// Drag the action on this box somewhere else (a copy of the box follows the pointer).
	function ghostIcon(): string {
		try {
			return canvas.toDataURL();
		} catch {
			const icon = slot?.action.icon ?? "";
			return icon.startsWith("data:") ? icon : !icon.startsWith("opendeck/") ? getWebserverUrl(icon) : icon.replace("opendeck", "");
		}
	}
	function startDrag(event: PointerEvent) {
		if (!active || !context || !slot) return;
		const ctx = context;
		pressToDrag(event, () =>
			slot
				? {
						kind: "instance",
						source: ctx,
						controllers: slot.action.controllers,
						occupied: true,
						icon: ghostIcon(),
						name: (state?.show && (state?.text_override || state?.text)) || slot.action.name,
					}
				: null,
		);
	}
	$: verdict = verdictForBox($drag, context);
	$: draggingThis = !!$drag && $drag.payload.kind == "instance" && !!context && JSON.stringify($drag.payload.source) == JSON.stringify(context);

	async function triggerVirtualPress() {
		if (!active || !context || !slot) return;
		await invoke("trigger_virtual_press", { context });
	}

	$: accessibleLabel =
		label + (slot ? ": " + slot.action.name + (state?.show && (state?.text_override || state?.text) ? " - " + (state.text_override || state.text) : "") : "");
</script>

<div
	class="group relative transition-opacity"
	class:opacity-40={draggingThis}
	class:orvo-land={landed}
	data-orvo-box={context ? `${context.controller}.${context.position}` : undefined}
	style={`transform: scale(${(112 /* desired inner size */ / size) * scale});`}
	use:dropTarget={active && context && ownDrop ? { kind: "box", context, occupied: !!slot } : null}
>
	<canvas
		bind:this={canvas}
		class="key-face relative border-3 border-neutral-700 rounded-3xl outline-none outline-offset-2 outline-blue-500"
		class:key-down={pressed && active}
		style={`margin: ${-((size + 3 * 2 /* border */ - 132) /* desired outer size */ / 2)}px;`}
		class:outline-solid={active && ((slot && $inspectedInstance == slot.context) || (context && $inspectedInstance == context))}
		class:rounded-full!={context?.controller == "Encoder" && !square}
		class:rounded-lg!={context?.controller == "Infobar"}
		style:background={slot != null ? "#181c18" : undefined}
		{width}
		{height}
		{tabindex}
		{role}
		aria-label={accessibleLabel}
		on:pointerdown={startDrag}
		on:click|stopPropagation={select}
		on:dblclick|stopPropagation={triggerVirtualPress}
		on:keydown={(e) => {
			if (!active || !context) return;
			if (e.key == "Enter") select(e);
			else if ((e.ctrlKey || e.metaKey) && e.key == "c") copy();
			else if ((e.ctrlKey || e.metaKey) && e.key == "v") paste();
			else if (e.key == "Delete") clear();
			else if (e.key == "ContextMenu" || (e.shiftKey && e.key == "F10")) contextMenu(e);
		}}
		on:keyup|stopPropagation={(e) => {
			if (!active || !context) return;
			if (e.key == " ") select(e);
		}}
		on:focus={onfocus}
		on:contextmenu={contextMenu}
	/>
	{#if !slot && active && !isTouchPoint && (context?.controller == "Keypad" || context?.controller == "Encoder")}
		<!-- Orvo Studio only: the pad's screen keeps empty boxes empty. -->
		<div class="absolute inset-0 flex items-center justify-center pointer-events-none text-neutral-600 group-hover:text-neutral-400 transition-colors" aria-hidden="true">
			<Plus size="40" weight="bold" />
		</div>
	{/if}
	{#if verdict && verdict != "none"}
		<!-- where the dragged tile would land: blue = goes here, orange = swaps / replaces, red = can't -->
		<div
			class="absolute inset-0 pointer-events-none rounded-3xl drop-mark"
			class:drop-ok={verdict == "add" || verdict == "move"}
			class:drop-swap={verdict == "swap" || verdict == "replace"}
			class:drop-no={verdict == "blocked"}
			class:rounded-full!={context?.controller == "Encoder" && !square}
			aria-hidden="true"
		></div>
	{/if}
	{#if isTouchPoint && !slot}
		<div class="absolute left-1/4 top-1/2 w-1/2 border-t-4 border-neutral-700 pointer-events-none"></div>
	{/if}
</div>

{#if $openContextMenu && $openContextMenu?.context == context}
	<div
		bind:this={contextMenuEl}
		use:toBody
		class="orvo-pop origin-top-left fixed w-40 font-semibold text-sm text-neutral-300 bg-neutral-800 border border-neutral-600 rounded-lg shadow-xl z-[60] overflow-hidden"
		style={`left: ${$openContextMenu.x}px; top: ${$openContextMenu.y}px;`}
		role="menu"
	>
		<button class="menu-item" role="menuitem" on:click|stopPropagation={edit}>
			<PencilSimple size="18" class="text-neutral-300" />
			<span class="ml-2">{slot ? "Edit" : "Add action"}</span>
		</button>
		{#if slot}
			<button class="menu-item" role="menuitem" on:click|stopPropagation={copy}>
				<Copy size="18" class="text-neutral-300" />
				<span class="ml-2">{$t("key.copy")}</span>
			</button>
		{/if}
		{#if $copiedItem}
			<button class="menu-item" role="menuitem" on:click|stopPropagation={slot ? pasteOver : paste}>
				<Clipboard size="18" class="text-neutral-300" />
				<span class="ml-2">{$t("key.paste")}</span>
			</button>
		{/if}
		{#if slot}
			<button class="menu-item" role="menuitem" on:click|stopPropagation={clear}>
				<Trash size="18" class="text-red-400" />
				<span class="ml-2">{$t("key.delete")}</span>
			</button>
		{/if}
	</div>
{/if}

{#if slot && inspectedHere}
	<div use:portal>
		<InstanceEditor bind:instance={slot} bind:showEditor panel={true} />
	</div>
{/if}

<style>
	.menu-item {
		display: flex;
		flex-direction: row;
		align-items: center;
		width: 100%;
		padding: 0.5rem;
		cursor: pointer;
		transition: background-color 0.15s;
	}
	.menu-item:hover,
	.menu-item:focus-visible {
		background: var(--color-neutral-700, #404040);
		outline: none;
	}
	.menu-item + .menu-item {
		border-top: 1px solid var(--color-neutral-600, #525252);
	}
	/* Pressed on the real pad: the box dips and glows, and springs back on release. */
	.key-face {
		transition:
			scale 200ms var(--orvo-spring),
			box-shadow 260ms ease-out;
	}
	.key-face.key-down {
		scale: 0.93;
		box-shadow: 0 0 0 3px var(--orvo-accent), 0 0 22px 2px color-mix(in srgb, var(--orvo-accent) 55%, transparent);
		transition:
			scale 60ms ease-out,
			box-shadow 60ms ease-out;
	}
	.drop-mark {
		margin: -4px;
		border: 4px solid transparent;
	}
	.drop-ok {
		border-color: var(--orvo-accent);
		background: color-mix(in srgb, var(--orvo-accent) 18%, transparent);
	}
	.drop-swap {
		border-color: #fb923c;
		background: rgb(251 146 60 / 0.16);
	}
	.drop-no {
		border-color: #f87171;
		background: rgb(248 113 113 / 0.12);
	}
</style>
