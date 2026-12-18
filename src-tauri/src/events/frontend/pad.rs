//! Orvo: NineDeck pad firmware status and one-click firmware updates.
//! The NineDeck plugin owns the serial port, so the app asks it to do the update
//! and the plugin reports progress back with an "orvoPadStatus" event.

use super::Error;

use tauri::{Emitter, Manager, command};

pub const NINEDECK_PLUGIN: &str = "com.ninedeck.device.sdPlugin";

pub async fn forward_status(payload: serde_json::Value) -> Result<(), anyhow::Error> {
	let app = crate::APP_HANDLE.get().unwrap();
	app.get_webview_window("main").unwrap().emit("pad_status", payload)?;
	Ok(())
}

pub async fn forward_slider(payload: serde_json::Value) -> Result<(), anyhow::Error> {
	let app = crate::APP_HANDLE.get().unwrap();
	app.get_webview_window("main").unwrap().emit("pad_slider", payload)?;
	Ok(())
}

#[command]
pub async fn request_pad_status() -> Result<(), Error> {
	crate::events::outbound::orvo_send_to_plugin(NINEDECK_PLUGIN, &serde_json::json!({ "event": "orvoPadStatusRequest" })).await?;
	Ok(())
}

#[command]
pub async fn update_pad_firmware(device: String) -> Result<(), Error> {
	crate::events::outbound::orvo_send_to_plugin(NINEDECK_PLUGIN, &serde_json::json!({ "event": "orvoUpdateFirmware", "device": device })).await?;
	Ok(())
}

/// A page (profile) of a device without selecting it, so the pad's pages can be drawn ahead of time.
#[command]
pub async fn orvo_get_profile(device: String, id: String) -> Result<crate::shared::Profile, Error> {
	let mut locks = crate::store::profiles::acquire_locks_mut().await;
	let Some(info) = crate::shared::DEVICES.get(&device).map(|d| d.clone()) else {
		return Err(anyhow::anyhow!("device {device} not found").into());
	};
	let store = locks.profile_stores.get_profile_store_mut(&info, &id).await?;
	Ok(store.value.clone())
}

/// Hands the NineDeck plugin the finished pictures of one page, so it can show that page instantly.
#[command]
pub async fn orvo_page_images(device: String, profile: String, images: Vec<Option<String>>) -> Result<(), Error> {
	crate::events::outbound::orvo_send_to_plugin(
		NINEDECK_PLUGIN,
		&serde_json::json!({ "event": "orvoPageImages", "device": device, "profile": profile, "images": images }),
	)
	.await?;
	Ok(())
}

/// Pad settings chosen in Settings: slide speed for page changes (ms, 0 = off); per slider
/// (`slider` 0 or 1) the pot type, direction and calibration; and on the M1 the dial direction,
/// screen rotation, brightness and whether the keys send F13-F24 while the app is closed.
#[command]
#[allow(clippy::too_many_arguments)]
pub async fn orvo_pad_settings(
	slide_ms: Option<u32>,
	taper: Option<u8>,
	recalibrate: Option<bool>,
	flip: Option<bool>,
	slider: Option<u8>,
	dial: Option<u8>,
	dial_flip: Option<bool>,
	rotate: Option<bool>,
	brightness: Option<u8>,
	fkeys: Option<bool>,
) -> Result<(), Error> {
	let mut msg = serde_json::json!({ "event": "orvoPadSettings" });
	if let Some(s) = slider {
		msg["slider"] = (s.min(1) as u32).into();
	}
	if let Some(f) = flip {
		msg["flip"] = (f as u32).into();
	}
	if let Some(ms) = slide_ms {
		msg["slideMs"] = ms.min(1000).into();
	}
	if let Some(t) = taper {
		msg["taper"] = (t.min(1) as u32).into();
	}
	if recalibrate.unwrap_or(false) {
		msg["recalibrate"] = true.into();
	}
	if let (Some(d), Some(f)) = (dial, dial_flip) {
		msg["dial"] = (d.min(1) as u32).into();
		msg["dialFlip"] = (f as u32).into();
	}
	if let Some(r) = rotate {
		msg["rotate"] = (r as u32).into();
	}
	if let Some(b) = brightness {
		msg["brightness"] = (b.clamp(5, 100) as u32).into();
	}
	if let Some(f) = fkeys {
		msg["fkeys"] = (f as u32).into();
	}
	crate::events::outbound::orvo_send_to_plugin(NINEDECK_PLUGIN, &msg).await?;
	Ok(())
}

/// True once after Orvo Studio updated itself, so the app can update the pad straight after.
#[command]
pub fn orvo_take_update_marker() -> bool {
	let marker = crate::shared::config_dir().join("orvo-update-pending");
	let present = marker.exists();
	let _ = std::fs::remove_file(marker);
	present
}

// ---------- Slider lock (overlay) ----------
// Locked: one "global" set of slider / dial actions sits on top of every page. Each page's own
// actions are kept underneath (the stash) and come back when unlocked. Saved per device in
// profiles/<device>.orvo-slider.json. Each slider and each dial's turning has its own lock.

use crate::shared::ActionInstance;
use std::collections::HashMap;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct SliderOverlay {
	/// True while any position is locked (kept for files and builds from before per-position locks).
	locked: bool,
	/// One lock per slider / dial position. Empty in older files: then `locked` covers them all.
	#[serde(default)]
	locks: Vec<bool>,
	/// One entry per slider / dial position: the action shown on every page while that position is locked.
	#[serde(default)]
	globals: Vec<Option<ActionInstance>>,
	/// Each page's own action for a position, kept while that position is locked (page -> position -> action).
	#[serde(default)]
	own: HashMap<String, HashMap<u8, Option<ActionInstance>>>,
	/// Older forms of `own`: read once, then saved in the new form.
	#[serde(default, skip_serializing)]
	stashes: HashMap<String, Vec<Option<ActionInstance>>>,
	#[serde(default, skip_serializing)]
	global: Option<ActionInstance>,
	#[serde(default, skip_serializing)]
	stash: HashMap<String, Option<ActionInstance>>,
}

impl Default for SliderOverlay {
	fn default() -> Self {
		Self {
			locked: true,
			locks: vec![],
			globals: vec![],
			own: HashMap::new(),
			stashes: HashMap::new(),
			global: None,
			stash: HashMap::new(),
		}
	}
}

impl SliderOverlay {
	fn migrate(mut self) -> Self {
		if self.globals.is_empty() && (self.global.is_some() || !self.stash.is_empty()) {
			self.globals = vec![self.global.take()];
			self.stashes = self.stash.drain().map(|(k, v)| (k, vec![v])).collect();
		}
		self.global = None;
		self.stash.clear();
		for (page, list) in self.stashes.drain() {
			let entry = self.own.entry(page).or_default();
			for (pos, inst) in list.into_iter().enumerate() {
				entry.entry(pos as u8).or_insert(inst);
			}
		}
		self
	}

	/// The lock of every position of a pad with `count` sliders and dials.
	fn locks_for(&self, count: usize) -> Vec<bool> {
		(0..count).map(|pos| self.locks.get(pos).copied().unwrap_or(if self.locks.is_empty() { self.locked } else { false })).collect()
	}

	fn fit(&mut self, count: usize) {
		self.locks = self.locks_for(count);
		self.globals.resize(count, None);
		self.locked = self.locks.iter().any(|l| *l);
	}
}

static OVERLAYS: std::sync::LazyLock<tokio::sync::Mutex<HashMap<String, SliderOverlay>>> = std::sync::LazyLock::new(Default::default);

fn overlay_path(device: &str) -> std::path::PathBuf {
	crate::shared::config_dir().join("profiles").join(format!("{device}.orvo-slider.json"))
}

fn encoder_count(device: &str) -> usize {
	crate::shared::DEVICES.get(device).map(|d| d.encoders as usize).unwrap_or(1)
}

fn load_overlay(map: &mut HashMap<String, SliderOverlay>, device: &str) -> SliderOverlay {
	let mut ov = map
		.entry(device.to_owned())
		.or_insert_with(|| {
			std::fs::read(overlay_path(device))
				.ok()
				.and_then(|b| serde_json::from_slice::<SliderOverlay>(&b).ok())
				.unwrap_or_default()
				.migrate()
		})
		.clone();
	ov.fit(encoder_count(device));
	ov
}

fn save_overlay(map: &mut HashMap<String, SliderOverlay>, device: &str, ov: SliderOverlay) {
	if let Ok(b) = serde_json::to_vec_pretty(&ov) {
		let _ = std::fs::write(overlay_path(device), b);
	}
	map.insert(device.to_owned(), ov);
}

fn for_profile(inst: &Option<ActionInstance>, profile: &str) -> Option<ActionInstance> {
	inst.clone().map(|mut i| {
		i.context.profile = profile.to_owned();
		if let Some(children) = &mut i.children {
			for c in children.iter_mut() {
				c.context.profile = profile.to_owned();
			}
		}
		i
	})
}

fn same_instance(a: &Option<ActionInstance>, b: &Option<ActionInstance>) -> bool {
	match (a, b) {
		(Some(a), Some(b)) => a.action.uuid == b.action.uuid && a.settings == b.settings && a.states.len() == b.states.len(),
		(None, None) => true,
		_ => false,
	}
}

/// Makes every page agree with the locks: a locked position shows the shared action on every
/// page (the page's own is kept underneath), an unlocked one gets each page's own back. The page
/// on the pad gets willDisappear / willAppear for what changed.
async fn apply_slider(device: &str, ov: &mut SliderOverlay) -> Result<(), anyhow::Error> {
	use crate::store::profiles::acquire_locks_mut;
	let profiles = crate::store::profiles::get_device_profiles(device)?;
	let Some(dev) = crate::shared::DEVICES.get(device).map(|d| d.clone()) else { return Ok(()) };
	let mut gone = vec![];
	let mut came = vec![];
	{
		let mut locks = acquire_locks_mut().await;
		let selected = locks.device_stores.get_selected_profile(device)?;
		for p in profiles {
			let store = locks.profile_stores.get_profile_store_mut(&dev, &p).await?;
			let n = store.value.sliders.len();
			let mut changed = false;
			for pos in 0..n {
				let want = if ov.locks.get(pos).copied().unwrap_or(false) {
					ov.own.entry(p.clone()).or_default().entry(pos as u8).or_insert_with(|| store.value.sliders[pos].clone());
					for_profile(ov.globals.get(pos).unwrap_or(&None), &p)
				} else {
					match ov.own.get_mut(&p).and_then(|m| m.remove(&(pos as u8))) {
						Some(own) => for_profile(&own, &p),
						None => continue,
					}
				};
				if same_instance(&store.value.sliders[pos], &want) {
					continue;
				}
				let old = std::mem::replace(&mut store.value.sliders[pos], want.clone());
				changed = true;
				if p == selected {
					gone.extend(old);
					came.extend(want);
				}
			}
			if changed {
				store.save()?;
			}
		}
	}
	ov.own.retain(|_, m| !m.is_empty());
	for i in &gone {
		let _ = crate::events::outbound::will_appear::will_disappear(i, true).await;
	}
	for i in &came {
		let _ = crate::events::outbound::will_appear::will_appear(i).await;
	}
	Ok(())
}

/// What sits on each slider / dial of `profile` right now.
async fn slots_of(device: &str, profile: &str) -> Result<Vec<Option<ActionInstance>>, anyhow::Error> {
	let count = encoder_count(device) as u8;
	let locks = crate::store::profiles::acquire_locks().await;
	let mut out = vec![];
	for position in 0..count {
		let ctx = crate::shared::Context {
			device: device.to_owned(),
			profile: profile.to_owned(),
			controller: "Encoder".into(),
			position,
		};
		out.push(crate::store::profiles::get_slot(&ctx, &locks).await?.clone());
	}
	Ok(out)
}

pub fn slider_locked(device: &str) -> bool {
	device.starts_with("nd-") && OVERLAYS.try_lock().map(|m| m.get(device).map(|o| o.locked).unwrap_or(true)).unwrap_or(true)
}

/// The lock of each slider / dial position (true = the same action on every page).
#[command]
pub async fn orvo_slider_locks(device: String) -> Result<Vec<bool>, Error> {
	let mut map = OVERLAYS.lock().await;
	Ok(load_overlay(&mut map, &device).locks)
}

/// Lock / unlock one slider or dial. Locking brings back that position's last shared action (or,
/// the first time, uses this page's). Unlocking gives every page its own action back.
#[command]
pub async fn orvo_slider_lock(device: String, profile: String, position: u8, locked: bool) -> Result<Vec<bool>, Error> {
	let mut map = OVERLAYS.lock().await;
	let mut ov = load_overlay(&mut map, &device);
	let pos = position as usize;
	if pos >= ov.locks.len() {
		return Ok(ov.locks);
	}
	if locked && !ov.locks[pos] && ov.globals[pos].is_none() {
		ov.globals[pos] = slots_of(&device, &profile).await?.into_iter().nth(pos).flatten();
	}
	ov.locks[pos] = locked;
	ov.locked = ov.locks.iter().any(|l| *l);
	apply_slider(&device, &mut ov).await?;
	let locks = ov.locks.clone();
	save_overlay(&mut map, &device, ov);
	Ok(locks)
}

/// A slider or dial on `profile` changed (action placed, removed or its settings changed). For a
/// locked position, that becomes the shared action on every page.
#[command]
pub async fn orvo_slider_changed(device: String, profile: String) -> Result<(), Error> {
	let mut map = OVERLAYS.lock().await;
	let mut ov = load_overlay(&mut map, &device);
	if !ov.locked {
		return Ok(());
	}
	let now = slots_of(&device, &profile).await?;
	let mut changed = !ov.own.contains_key(&profile);
	for (pos, slot) in now.into_iter().enumerate() {
		if ov.locks.get(pos).copied().unwrap_or(false) && !same_instance(&slot, &for_profile(&ov.globals[pos], &profile)) {
			ov.globals[pos] = slot;
			changed = true;
		}
	}
	if !changed {
		return Ok(());
	}
	apply_slider(&device, &mut ov).await?;
	save_overlay(&mut map, &device, ov);
	Ok(())
}

/// A page was opened (maybe a new one): make sure its locked positions show the shared actions.
#[command]
pub async fn orvo_slider_refresh(device: String) -> Result<(), Error> {
	let mut map = OVERLAYS.lock().await;
	let mut ov = load_overlay(&mut map, &device);
	if ov.locked {
		if ov.globals.iter().all(|g| g.is_none()) && ov.own.is_empty() {
			// first time: what is on the open page becomes the shared set
			let selected = crate::store::profiles::acquire_locks_mut().await.device_stores.get_selected_profile(&device)?;
			for (pos, slot) in slots_of(&device, &selected).await?.into_iter().enumerate() {
				if ov.locks.get(pos).copied().unwrap_or(false) {
					ov.globals[pos] = slot;
				}
			}
		}
		apply_slider(&device, &mut ov).await?;
		save_overlay(&mut map, &device, ov);
	}
	Ok(())
}

/// "Welcome" / "updated" note from startup, shown once by the app's own pop-up.
pub static STARTUP_NOTICE: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

#[command]
pub fn orvo_take_startup_notice() -> Option<(String, String)> {
	STARTUP_NOTICE.lock().unwrap().take()
}
