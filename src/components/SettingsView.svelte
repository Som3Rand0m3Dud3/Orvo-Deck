<script lang="ts">
	import { trayScale } from "$lib/tray";
	import { appUpdate, progressText, updateProgress } from "$lib/orvoUpdate";
	import ClockClockwise from "phosphor-svelte/lib/ClockClockwise";
	import ClockCounterClockwise from "phosphor-svelte/lib/ClockCounterClockwise";
	import Gear from "phosphor-svelte/lib/Gear";
	import Scroll from "phosphor-svelte/lib/Scroll";
	import Popup from "./Popup.svelte";
	import Tooltip from "./Tooltip.svelte";

	import { t } from "$lib/i18n";
	import { settings } from "$lib/settings";
	import { PRODUCT_NAME } from "$lib/singletons";

	import { invoke } from "@tauri-apps/api/core";
	import { listen } from "@tauri-apps/api/event";
	import { ask, message } from "$lib/dialog";
	import { gfx, motionChoice, type MotionChoice } from "$lib/motion";
	import { record } from "$lib/perf";

	type Release = { tag: string; version: string; name: string; notes: string; date: string; page: string; installer: string | null; newer: boolean; current: boolean; prerelease: boolean };
	let releases: Release[] | null = null;
	let selectedTag = "";
	let updateState: "idle" | "checking" | "error" | "installing" = "idle";
	$: currentVersion = buildInfo?.match(/v(\d+\.\d+\.\d+[^\s<]*)/)?.[1] ?? "";
	$: newest = releases?.find((r) => r.newer);

	// Page slide speed on the pad (ms, 0 = off)
	const SLIDE_PRESETS: [string, number][] = [["Off", 0], ["Fast", 110], ["Normal", 180], ["Slow", 320]];
	let slideMs = 180;
	try {
		const saved = localStorage.getItem("orvo-slide-ms");
		if (saved != null) slideMs = parseInt(saved) || 0;
	} catch {}
	function setSlide(value: number) {
		slideMs = value;
		try {
			localStorage.setItem("orvo-slide-ms", String(value));
		} catch {}
		invoke("orvo_pad_settings", { slideMs: value }).catch(() => {});
	}

	// Sliders: linear (B) or audio-taper (A) pot, direction and calibration, kept per slider.
	// (The 9-key jig has one slider; the M1 has two.)
	const taperKey = (i: number) => (i == 0 ? "orvo-slider-taper" : "orvo-slider2-taper");
	const flipKey = (i: number) => (i == 0 ? "orvo-slider-flip" : "orvo-slider2-flip");
	let tapers = [0, 0];
	let flips = [false, false];
	try {
		for (const i of [0, 1]) {
			tapers[i] = localStorage.getItem(taperKey(i)) == "1" ? 1 : 0;
			flips[i] = localStorage.getItem(flipKey(i)) == "1";
		}
	} catch {}
	function setTaper(i: number, value: number) {
		tapers[i] = value;
		try {
			localStorage.setItem(taperKey(i), String(value));
		} catch {}
		invoke("orvo_pad_settings", { slider: i, taper: value }).catch(() => {});
	}
	function setFlip(i: number, value: boolean) {
		flips[i] = value;
		try {
			localStorage.setItem(flipKey(i), value ? "1" : "0");
		} catch {}
		invoke("orvo_pad_settings", { slider: i, flip: value }).catch(() => {});
	}
	function recalibrate(i: number) {
		invoke("orvo_pad_settings", { slider: i, recalibrate: true }).catch(() => {});
		message(`Look at the pad's screen. Move slider ${i + 1} to each point it asks for and press key 1:\n\n1. Bottom\n2. One quarter up\n3. Middle\n4. Three quarters up\n5. Top`, { title: `Slider ${i + 1} calibration`, kind: "info" });
	}

	// M1 only: dial direction, screen, and the F13-F24 keys while Orvo Studio is closed
	let dialFlips = [false, false];
	let padRotate = false;
	let padBright = 100;
	let padFkeys = false;
	try {
		dialFlips = [localStorage.getItem("orvo-dial1-flip") == "1", localStorage.getItem("orvo-dial2-flip") == "1"];
		padRotate = localStorage.getItem("orvo-pad-rotate") == "1";
		padBright = Math.min(100, Math.max(5, parseInt(localStorage.getItem("orvo-pad-bright") ?? "100") || 100));
		padFkeys = localStorage.getItem("orvo-pad-fkeys") == "1";
	} catch {}
	function savePad(key: string, value: string) {
		try {
			localStorage.setItem(key, value);
		} catch {}
	}
	function setDialFlip(d: number, value: boolean) {
		dialFlips[d] = value;
		savePad(d == 0 ? "orvo-dial1-flip" : "orvo-dial2-flip", value ? "1" : "0");
		invoke("orvo_pad_settings", { dial: d, dialFlip: value }).catch(() => {});
	}
	function setRotate(value: boolean) {
		padRotate = value;
		savePad("orvo-pad-rotate", value ? "1" : "0");
		invoke("orvo_pad_settings", { rotate: value }).catch(() => {});
	}
	function setBright(value: number) {
		padBright = value;
		savePad("orvo-pad-bright", String(value));
		invoke("orvo_pad_settings", { brightness: value }).catch(() => {});
	}
	function setFkeys(value: boolean) {
		padFkeys = value;
		savePad("orvo-pad-fkeys", value ? "1" : "0");
		invoke("orvo_pad_settings", { fkeys: value }).catch(() => {});
	}

	// Linux AppImage: install into ~/Applications with an app menu entry.
	let installOffer: { from: string; to: string } | null = null;
	invoke<{ from: string; to: string } | null>("orvo_install_offer")
		.then((o) => (installOffer = o))
		.catch(() => {});
	let installing = false;
	async function installApp() {
		installing = true;
		try {
			await invoke("orvo_install_appimage");
		} catch (error) {
			installing = false;
			await message(String(error), { title: "Install Orvo Studio", kind: "error" });
		}
	}

	let testVersions = true;
	try {
		const saved = localStorage.getItem("orvo-test-versions");
		if (saved != null) testVersions = saved == "1";
	} catch {}
	function setTestVersions(value: boolean) {
		testVersions = value;
		try {
			localStorage.setItem("orvo-test-versions", value ? "1" : "0");
		} catch {}
		if (releases) checkUpdates();
	}

	async function checkUpdates() {
		updateState = "checking";
		try {
			releases = await invoke<Release[]>("list_releases", { includePrerelease: testVersions });
			appUpdate.set(releases.find((r) => r.newer) ? { tag: releases.find((r) => r.newer)!.tag } : null);
			selectedTag = (releases.find((r) => r.newer) ?? releases.find((r) => r.current) ?? releases[0])?.tag ?? "";
			updateState = "idle";
		} catch {
			updateState = "error";
		}
	}

	async function installSelected() {
		const release = releases?.find((r) => r.tag == selectedTag);
		if (!release || release.current) return;
		const prompt = release.newer ? $t("settings.updates.confirm", { TAG: release.tag }) : $t("settings.updates.rollback", { TAG: release.tag });
		if (!(await ask(prompt, { title: $t("settings.updates.title"), kind: release.newer ? "info" : "warning" }))) return;
		updateState = "installing";
		try {
			await invoke("install_release", { tag: release.tag });
		} catch (error) {
			updateState = "error";
			await message(String(error), { title: $t("settings.updates.title"), kind: "error" });
		}
		updateState = "idle";
	}

	let showPopup: boolean;
	// opening Settings checks for updates straight away
	let wasOpen = false;
	$: if (showPopup && !wasOpen) {
		wasOpen = true;
		if (updateState != "installing") checkUpdates();
	} else if (!showPopup) wasOpen = false;

	// "Is it smooth?": closes Settings, times every frame for 12 seconds while tabs are switched,
	// and saves what it saw as a small text file.
	let measuring = false;
	async function measure() {
		if (measuring) return;
		if (!(await ask("Check smoothness?\n\nSettings closes and Orvo Studio records for 12 seconds. During that time, switch between the tabs a few times, the way you normally would. A short report is then saved in your Downloads folder.", { title: "Smoothness check", kind: "info", okLabel: "Start", cancelLabel: "Cancel" })))
			return;
		measuring = true;
		showPopup = false;
		try {
			const text = await record(12);
			const path: string = await invoke("orvo_save_report", { text });
			await message(`Saved:\n${path}`, { title: "Smoothness check" });
		} catch (error) {
			await message(String(error), { title: "Smoothness check", kind: "error" });
		}
		measuring = false;
	}

	async function setGfx(on: boolean) {
		if (on && !(await ask("Turn on smooth graphics?\n\nOrvo Studio restarts and asks if everything looks right. If the window comes back blank, just wait 20 seconds: it switches itself off and restarts.", { title: "Smooth graphics", kind: "info", okLabel: "Turn on", cancelLabel: "Cancel" })))
			return;
		invoke("orvo_gfx_request", { on }).catch((error) => message(String(error), { title: "Smooth graphics", kind: "error" }));
	}
	let theme = document.documentElement.dataset.theme == "light" ? "light" : "dark";
	const MOTION: [MotionChoice, string][] = [["system", "Same as my computer"], ["on", "On"], ["off", "Reduced"]];
	function setTheme(value: "dark" | "light") {
		theme = value;
		document.documentElement.dataset.theme = value;
		try {
			localStorage.setItem("orvo-theme", value);
		} catch {}
	}
	let buildInfo: string;
	(async () => (buildInfo = await invoke("get_build_info")))();

	listen("device_brightness", ({ payload }: { payload: { action: string; value: number } }) => {
		if (!$settings) return;
		let value = $settings.brightness;
		switch (payload.action) {
			case "increase":
				value += payload.value;
				break;
			case "decrease":
				value -= payload.value;
				break;
			default:
				value = payload.value;
				break;
		}
		$settings.brightness = Math.max(0, Math.min(100, value));
	});

	async function backupConfig() {
		await message($t("settings.backup_config.prompt"), { title: $t("settings.backup_config.title"), buttons: { ok: $t("dialog.ok") } });
		if (await invoke("backup_config_directory")) {
			await message($t("settings.backup_config.success.prompt"), { title: $t("settings.backup_config.success.title"), buttons: { ok: $t("dialog.ok") } });
		}
	}

	async function restoreConfig() {
		await message($t("settings.restore_config.prompt"), { title: $t("settings.restore_config.title"), buttons: { ok: $t("dialog.ok") } });
		await invoke("restore_config_directory");
	}
</script>

<button
	class="relative px-3 py-1 text-sm text-neutral-300 bg-neutral-700 hover:bg-neutral-600 transition-colors border border-neutral-600 rounded-lg"
	on:click={() => (showPopup = true)}
	title={$appUpdate ? `Orvo Studio ${$appUpdate.tag} is available` : undefined}
>
	{$t("settings.button")}
	{#if $appUpdate}<span class="absolute -top-1 -right-1 w-2.5 h-2.5 rounded-full bg-emerald-400 ring-2 ring-neutral-900" aria-label="Update available"></span>{/if}
</button>

<svelte:window
	on:keydown={(event) => {
		if (event.key == "Escape") showPopup = false;
	}}
/>

<Popup show={showPopup} label={$t("settings.button")}>
	<svelte:fragment slot="header">
		<button class="mr-2 my-1 float-right text-xl text-neutral-300" on:click={() => (showPopup = false)} aria-label={$t("settings.close")}>✕</button>
		<h2 class="m-2 font-semibold text-xl text-neutral-300">{$t("settings.button")}</h2>
	</svelte:fragment>

	<div class="flex flex-row items-center mx-2 mb-3 space-x-3">
		<span class="text-neutral-400">Appearance:</span>
		<div role="group" aria-label="Appearance" class="flex gap-1 p-1 rounded-xl bg-neutral-700">
			<button class="px-4 h-9 rounded-lg text-sm" class:bg-neutral-900={theme == "dark"} class:text-neutral-100={theme == "dark"} on:click={() => setTheme("dark")}>Dark</button>
			<button class="px-4 h-9 rounded-lg text-sm" class:bg-neutral-900={theme == "light"} class:text-neutral-100={theme == "light"} on:click={() => setTheme("light")}>Light</button>
		</div>
	</div>

	<div class="flex flex-row items-center mx-2 mb-3 space-x-3">
		<span class="text-neutral-400" title="Slides, fades and other movement in the app">Animations:</span>
		<div role="group" aria-label="Animations" class="flex gap-1 p-1 rounded-xl bg-neutral-700">
			{#each MOTION as [id, label]}
				<button class="px-4 h-9 rounded-lg text-sm" class:bg-neutral-900={$motionChoice == id} class:text-neutral-100={$motionChoice == id} on:click={() => motionChoice.set(id)}>{label}</button>
			{/each}
		</div>
	</div>

	{#if $gfx?.choice}
		<!-- Linux only: Windows always draws with the graphics card. -->
		<div class="flex flex-row items-center mx-2 mb-1 space-x-3">
			<span class="text-neutral-400">Smooth graphics:</span>
			<div role="group" aria-label="Smooth graphics" class="flex gap-1 p-1 rounded-xl bg-neutral-700">
				<button class="px-4 h-9 rounded-lg text-sm" class:bg-neutral-900={$gfx.on} class:text-neutral-100={$gfx.on} disabled={$gfx.on} on:click={() => setGfx(true)}>On</button>
				<button class="px-4 h-9 rounded-lg text-sm" class:bg-neutral-900={!$gfx.on} class:text-neutral-100={!$gfx.on} disabled={!$gfx.on} on:click={() => setGfx(false)}>Off</button>
			</div>
		</div>
		<p class="mx-2 mb-3 max-w-[34rem] text-xs text-neutral-500">
			Draws the app with your graphics card, which makes every animation smooth. Off by default on Linux because a few graphics drivers show a blank window with it. Turning it
			on restarts Orvo Studio and asks if everything looks right; if nobody answers, it switches itself back off.
			<br />
			<span class="text-neutral-400">Running now: drawing on the graphics card {$gfx.compositing ? "yes" : "no"} · frames sent straight to the screen {$gfx.direct ? "yes" : "no"}</span>
		</p>
	{/if}

	<div class="flex flex-row items-center mx-2 mb-3 gap-3">
		<span class="text-neutral-400" title="Times every frame for 12 seconds and saves a short report">Smoothness check:</span>
		<button class="px-4 h-9 rounded-lg text-sm bg-neutral-700 text-neutral-100 hover:bg-neutral-600" disabled={measuring} on:click={measure}>Record 12 seconds</button>
	</div>

	<div class="flex flex-row items-center mx-2 mb-3 gap-3">
		<label for="settings-tray-scale" class="text-neutral-400">Bottom panel size:</label>
		<input
			type="range"
			min="75"
			max="150"
			step="5"
			value={Math.round($trayScale * 100)}
			on:input={(e) => trayScale.set(parseInt(e.currentTarget.value) / 100)}
			id="settings-tray-scale"
		/>
		<span class="w-12 text-sm text-neutral-400 tabular-nums">{Math.round($trayScale * 100)}%</span>
		{#if $trayScale != 1}
			<button class="px-3 h-9 rounded-lg text-sm border border-neutral-600" on:click={() => trayScale.set(1)}>Reset</button>
		{/if}
	</div>

	<div class="mx-2 mb-3 p-3 border border-neutral-600 rounded-lg">
		<p class="font-semibold text-neutral-300">Pad</p>
		<div class="flex flex-row flex-wrap items-center gap-2 mt-2">
			<span class="text-neutral-400">Page slide speed:</span>
			{#each SLIDE_PRESETS as [label, ms]}
				<button
					class="px-3 h-9 rounded-lg text-sm border border-neutral-600"
					class:bg-neutral-900={slideMs == ms}
					class:text-neutral-100={slideMs == ms}
					on:click={() => setSlide(ms)}>{label}</button
				>
			{/each}
		</div>
		<div class="flex flex-row items-center gap-3 mt-2">
			<input type="range" min="0" max="500" step="10" value={slideMs} on:change={(e) => setSlide(parseInt(e.currentTarget.value))} aria-label="Page slide speed in milliseconds" />
			<span class="text-sm text-neutral-400 tabular-nums">{slideMs == 0 ? "no slide" : `${slideMs} ms`}</span>
		</div>
		{#each [0, 1] as i}
			<div class="flex flex-row flex-wrap items-center gap-2 mt-3">
				<span class="text-neutral-400">Slider {i + 1}:</span>
				<button class="px-3 h-9 rounded-lg text-sm border border-neutral-600" class:bg-neutral-900={tapers[i] == 0} class:text-neutral-100={tapers[i] == 0} on:click={() => setTaper(i, 0)}>Linear (B)</button>
				<button class="px-3 h-9 rounded-lg text-sm border border-neutral-600" class:bg-neutral-900={tapers[i] == 1} class:text-neutral-100={tapers[i] == 1} on:click={() => setTaper(i, 1)}>Audio (A)</button>
				<button class="px-3 h-9 rounded-lg text-sm border border-neutral-600" on:click={() => recalibrate(i)}>Calibrate…</button>
				<label class="flex items-center gap-2 ml-2 text-sm text-neutral-400"><input type="checkbox" checked={flips[i]} on:change={(e) => setFlip(i, e.currentTarget.checked)} /> Flip direction</label>
			</div>
		{/each}
		<p class="text-xs text-neutral-500 mt-1">Slider 2 and the settings below are for the Orvo M1.</p>
		<div class="flex flex-row flex-wrap items-center gap-4 mt-3">
			<span class="text-neutral-400">Dials:</span>
			{#each [0, 1] as d}
				<label class="flex items-center gap-2 text-sm text-neutral-400"><input type="checkbox" checked={dialFlips[d]} on:change={(e) => setDialFlip(d, e.currentTarget.checked)} /> Flip dial {d + 1}</label>
			{/each}
		</div>
		<div class="flex flex-row flex-wrap items-center gap-3 mt-3">
			<span class="text-neutral-400">Screen brightness:</span>
			<input type="range" min="5" max="100" step="5" value={padBright} on:change={(e) => setBright(parseInt(e.currentTarget.value))} aria-label="Pad screen brightness in percent" />
			<span class="text-sm text-neutral-400 tabular-nums">{padBright}%</span>
			<label class="flex items-center gap-2 ml-2 text-sm text-neutral-400"><input type="checkbox" checked={padRotate} on:change={(e) => setRotate(e.currentTarget.checked)} /> Turn the screen 180°</label>
		</div>
		<label class="flex items-center gap-2 mt-3 text-sm text-neutral-400" title="Off: the keys do nothing until Orvo Studio is running. On: they act as the keyboard keys F13 to F24, for shortcuts in games or other apps. On Linux some of those keys already do things (F13 opens Settings, F21 switches the touchpad).">
			<input type="checkbox" checked={padFkeys} on:change={(e) => setFkeys(e.currentTarget.checked)} /> Keys send F13–F24 while Orvo Studio is closed
		</label>
	</div>

	{#if $settings}
		<div class="flex flex-row items-center mx-2 mb-2 space-x-2">
			<label for="settings-language" class="text-neutral-400">{$t("settings.language")}</label>
			<div class="select-wrapper">
				<select bind:value={$settings.language} class="w-auto pr-10!" id="settings-language">
					<option value="de">Deutsch</option>
					<option value="en">English</option>
					<option value="es">Español</option>
					<option value="fr">Français</option>
					<option value="pt_BR">Português (Brasil)</option>
					<option value="sv">Svenska</option>
					<option value="uk">Українська</option>
					<option value="zh_CN">中文</option>
					<option value="ja">日本語</option>
					<option value="ko">한국어</option>
				</select>
			</div>
			<Tooltip>
				{$t("settings.language.tooltip", { PRODUCT_NAME })}
			</Tooltip>
		</div>

		<div class="flex flex-row items-center m-2 space-x-2">
			<label for="settings-brightness" class="text-neutral-400">{$t("settings.brightness")}</label>
			<input type="range" min="0" max="100" bind:value={$settings.brightness} id="settings-brightness" />
		</div>

		<div class="flex flex-row items-center m-2 space-x-2">
			<label for="settings-sleep_timeout_minutes" class="text-neutral-400">{$t("settings.sleep_timeout_minutes")}</label>
			<input
				type="number"
				min="0"
				bind:value={$settings.sleep_timeout_minutes}
				class="w-12 px-1 text-neutral-300 border border-neutral-600 rounded-lg"
				id="settings-sleep_timeout_minutes"
			/>
			<span class="text-neutral-400">{$t("settings.sleep_timeout_minutes.minutes")}</span>
			<Tooltip>{$t("settings.sleep_timeout_minutes.tooltip")}</Tooltip>
		</div>

		<div class="flex flex-row items-center m-2 space-x-2">
			<label for="settings-sleep_when_computer_locked" class="text-neutral-400">{$t("settings.sleep_when_computer_locked")}</label>
			<input type="checkbox" bind:checked={$settings.sleep_when_computer_locked} id="settings-sleep_when_computer_locked" />
			<Tooltip>{$t("settings.sleep_when_computer_locked.tooltip")}</Tooltip>
		</div>

		<div class="flex flex-row items-center m-2 space-x-2">
			<label for="settings-rotation" class="text-neutral-400">{$t("settings.rotation")}</label>
			<input type="range" min="0" max="270" step="90" bind:value={$settings.rotation} id="settings-rotation" />
		</div>

		<div class="flex flex-row items-center m-2 space-x-2">
			<label for="settings-background" class="text-neutral-400">{$t("settings.background")}</label>
			<input type="checkbox" bind:checked={$settings.background} id="settings-background" />
			<Tooltip>{$t("settings.background.tooltip", { PRODUCT_NAME })}</Tooltip>
		</div>

		<div class="flex flex-row items-center m-2 space-x-2">
			<label for="settings-autolaunch" class="text-neutral-400">{$t("settings.autolaunch")}</label>
			<input type="checkbox" bind:checked={$settings.autolaunch} id="settings-autolaunch" />
			<Tooltip>
				{$t("settings.autolaunch.tooltip.1", { PRODUCT_NAME })}
				{#if buildInfo?.split("</summary>")[0]?.includes("linux")}
					<br />
					{$t("settings.autolaunch.tooltip.2", { PRODUCT_NAME })}
				{/if}
			</Tooltip>
		</div>

		<div class="flex flex-row items-center m-2 space-x-2">
			<label for="settings-updatecheck" class="text-neutral-400">{$t("settings.updatecheck")}</label>
			<input type="checkbox" bind:checked={$settings.updatecheck} id="settings-updatecheck" />
		</div>

		<div class="m-2 p-3 border border-neutral-600 rounded-lg">
			<div class="flex flex-row items-center space-x-3">
				<span class="font-semibold text-neutral-300">{$t("settings.updates.title")}</span>
				{#if currentVersion}<span class="text-sm text-neutral-400">{$t("settings.updates.current", { VERSION: currentVersion })}</span>{/if}
				<button
					class="px-2 py-1 text-sm text-neutral-300 bg-neutral-700 hover:bg-neutral-600 transition-colors border border-neutral-600 rounded-lg disabled:opacity-50"
					disabled={updateState == "checking" || updateState == "installing"}
					on:click={checkUpdates}
				>
					{updateState == "checking" ? $t("settings.updates.checking") : $t("settings.updates.check")}
				</button>
			</div>

			{#if installOffer}
				<div class="flex items-center gap-3 mt-2">
					<button
						class="px-3 h-8 rounded-lg text-sm font-semibold text-white disabled:opacity-50"
						style="background: var(--orvo-accent)"
						disabled={installing}
						title="Moves Orvo Studio to {installOffer.to} and adds it to your app menu"
						on:click={installApp}>{installing ? "Installing…" : "Install to app menu"}</button
					>
					<span class="text-xs text-neutral-400">Running from {installOffer.from}</span>
				</div>
			{/if}

			<label class="flex items-center gap-2 mt-2 text-sm text-neutral-400">
				<input type="checkbox" checked={testVersions} on:change={(e) => setTestVersions(e.currentTarget.checked)} />
				Show test versions (builds before 1.0)
			</label>

			{#if updateState == "installing"}
				{@const p = $updateProgress}
				<div class="mt-2 h-1.5 rounded-full bg-neutral-700 overflow-hidden">
					<div class="orvo-sheen h-full rounded-full transition-[width] duration-200" style={`width: ${p?.total ? Math.min(100, (p.done / p.total) * 100) : 0}%; background: var(--orvo-accent)`}></div>
				</div>
				<p class="mt-1 text-xs text-neutral-400 tabular-nums">{p ? (p.total && p.done >= p.total ? "Checking and installing…" : progressText(p)) : "Starting download…"}</p>
			{/if}

			{#if updateState == "error"}
				<p class="mt-2 text-sm text-red-400">{$t("settings.updates.error")}</p>
			{:else if releases}
				{#if releases.length == 0}
					<p class="mt-2 text-sm text-neutral-400">{$t("settings.updates.none")}</p>
				{:else}
					<p class="mt-2 text-sm {newest ? 'text-green-400' : 'text-neutral-400'}">
						{newest ? $t("settings.updates.available", { TAG: newest.tag }) : $t("settings.updates.latest")}
					</p>
					<div class="flex flex-row items-center mt-2 space-x-2">
						<label for="settings-version" class="text-neutral-400">{$t("settings.updates.choose")}</label>
						<div class="select-wrapper">
							<select bind:value={selectedTag} class="w-auto pr-10!" id="settings-version">
								{#each releases as r, i}
									<option value={r.tag}>
										{r.tag}{r.prerelease ? " · test" : ""}{r.date ? ` (${r.date})` : ""}{i == 0 ? ` · ${$t("settings.updates.newest")}` : ""}{r.current ? ` · ${$t("settings.updates.installed")}` : ""}
									</option>
								{/each}
							</select>
						</div>
						<button
							class="px-3 py-1 text-sm text-white bg-blue-600 hover:bg-blue-500 transition-colors rounded-lg disabled:opacity-50"
							disabled={updateState == "installing" || releases.find((r) => r.tag == selectedTag)?.current}
							on:click={installSelected}
						>
							{updateState == "installing" ? $t("settings.updates.installing") : $t("settings.updates.install")}
						</button>
					</div>
					{#if releases.find((r) => r.tag == selectedTag)?.notes}
						<pre class="mt-2 max-h-32 overflow-auto whitespace-pre-wrap text-xs text-neutral-400">{releases.find((r) => r.tag == selectedTag)?.notes}</pre>
					{/if}
				{/if}
			{/if}
		</div>

		{#if !buildInfo?.split("</summary>")[0]?.includes("windows")}
			<div class="flex flex-row items-center m-2 space-x-2">
				<label for="settings-separatewine" class="text-neutral-400">{$t("settings.separatewine")}</label>
				<input type="checkbox" bind:checked={$settings.separatewine} id="settings-separatewine" />
				<Tooltip>
					{$t("settings.separatewine.tooltip", { PRODUCT_NAME })}
				</Tooltip>
			</div>
		{/if}

		<div class="flex flex-row items-center m-2 space-x-2">
			<label for="settings-developer" class="text-neutral-400">{$t("settings.developer")}</label>
			<input type="checkbox" bind:checked={$settings.developer} id="settings-developer" />
			<Tooltip>
				{$t("settings.developer.tooltip")}
			</Tooltip>
		</div>

		<div class="flex flex-row items-center m-2 space-x-2">
			<label for="settings-disableelgato" class="text-neutral-400">{$t("settings.disableelgato")}</label>
			<input type="checkbox" bind:checked={$settings.disableelgato} id="settings-disableelgato" />
			<Tooltip>{$t("settings.disableelgato.tooltip")}</Tooltip>
		</div>
	{/if}

	<div class="ml-2">
		<div class="flex flex-row my-3 space-x-2">
			<button
				class="flex flex-row items-center px-2 py-1 text-sm text-neutral-300 bg-neutral-700 hover:bg-neutral-600 transition-colors border border-neutral-600 rounded-lg"
				on:click={() => backupConfig()}
			>
				<ClockCounterClockwise class="mr-1" />
				{$t("settings.backup_config.button")}
			</button>
			<button
				class="flex flex-row items-center px-2 py-1 text-sm text-neutral-300 bg-neutral-700 hover:bg-neutral-600 transition-colors border border-neutral-600 rounded-lg"
				on:click={() => restoreConfig()}
			>
				<ClockClockwise class="mr-1" />
				{$t("settings.restore_config.button")}
			</button>
			<button
				class="flex flex-row items-center px-2 py-1 text-sm text-neutral-300 bg-neutral-700 hover:bg-neutral-600 transition-colors border border-neutral-600 rounded-lg"
				on:click={() => invoke("open_config_directory")}
			>
				<Gear class="mr-1" />
				{$t("settings.open_config")}
			</button>
			<button
				class="flex flex-row items-center px-2 py-1 text-sm text-neutral-300 bg-neutral-700 hover:bg-neutral-600 transition-colors border border-neutral-600 rounded-lg"
				on:click={() => invoke("open_log_directory")}
			>
				<Scroll class="mr-1" />
				{$t("settings.open_logs")}
			</button>
		</div>

		<span class="text-xs text-neutral-400">
			{@html buildInfo}
		</span>
	</div>

	<svelte:fragment slot="footer">
		<div class="flex flex-row items-center mt-4 text-sm text-neutral-400">
			<span>
				{$t("settings.footer.1")}
				<button on:click={() => invoke("open_url", { url: "https://github.com/nekename/OpenDeck" })} class="underline">OpenDeck</button>
				{$t("settings.footer.3")}
				<button on:click={() => invoke("open_url", { url: "https://github.com/nekename" })} class="underline">nekename</button>
			</span>
		</div>
	</svelte:fragment>
</Popup>
