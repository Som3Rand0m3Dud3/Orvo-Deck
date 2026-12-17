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
// profiles/<device>.orvo-slider.json. One lock covers all of a pad's sliders and dials.

use crate::shared::ActionInstance;
use std::collections::HashMap;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct SliderOverlay {
	locked: bool,
	/// One entry per slider / dial position.
	#[serde(default)]
	globals: Vec<Option<ActionInstance>>,
	#[serde(default)]
	stashes: HashMap<String, Vec<Option<ActionInstance>>>,
	/// Files written when a pad had a single slider: read once, then saved in the new form.
	#[serde(default, skip_serializing)]
	global: Option<ActionInstance>,
	#[serde(default, skip_serializing)]
	stash: HashMap<String, Option<ActionInstance>>,
}

impl Default for SliderOverlay {
	fn default() -> Self {
		Self {
			locked: true,
			globals: vec![],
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
		self
	}

	fn has_global(&self) -> bool {
		self.globals.iter().any(|g| g.is_some())
	}
}

static OVERLAYS: std::sync::LazyLock<tokio::sync::Mutex<HashMap<String, SliderOverlay>>> = std::sync::LazyLock::new(Default::default);

fn overlay_path(device: &str) -> std::path::PathBuf {
	crate::shared::config_dir().join("profiles").join(format!("{device}.orvo-slider.json"))
}

fn load_overlay(map: &mut HashMap<String, SliderOverlay>, device: &str) -> SliderOverlay {
	map.entry(device.to_owned())
		.or_insert_with(|| {
			std::fs::read(overlay_path(device))
				.ok()
				.and_then(|b| serde_json::from_slice::<SliderOverlay>(&b).ok())
				.unwrap_or_default()
				.migrate()
		})
		.clone()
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

fn same_slots(a: &[Option<ActionInstance>], b: &[Option<ActionInstance>]) -> bool {
	a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_instance(x, y))
}

/// Put the global actions (or, when unlocking, each page's own) into every page's slider / dial
/// slots. The page on the pad gets willDisappear / willAppear for what changed.
async fn apply_slider(device: &str, ov: &mut SliderOverlay, unlocking: bool) -> Result<(), anyhow::Error> {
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
			if n == 0 {
				continue;
			}
			let mut want: Vec<Option<ActionInstance>> = if unlocking {
				match ov.stashes.remove(&p) {
					Some(own) => own.iter().map(|i| for_profile(i, &p)).collect(),
					None => continue,
				}
			} else {
				ov.stashes.entry(p.clone()).or_insert_with(|| store.value.sliders.clone());
				ov.globals.iter().map(|i| for_profile(i, &p)).collect()
			};
			want.resize(n, None);
			let mut changed = false;
			for (pos, w) in want.into_iter().enumerate() {
				if same_instance(&store.value.sliders[pos], &w) {
					continue;
				}
				let old = std::mem::replace(&mut store.value.sliders[pos], w.clone());
				changed = true;
				if p == selected {
					gone.extend(old);
					came.extend(w);
				}
			}
			if changed {
				store.save()?;
			}
		}
	}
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
	let count = crate::shared::DEVICES.get(device).map(|d| d.encoders).unwrap_or(1);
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

#[command]
pub async fn orvo_slider_locked(device: String) -> Result<bool, Error> {
	let mut map = OVERLAYS.lock().await;
	Ok(load_overlay(&mut map, &device).locked)
}

/// Lock / unlock the sliders and dials. Locking brings back the last global actions (or, the first
/// time, uses this page's). Unlocking gives every page its own actions back.
#[command]
pub async fn orvo_slider_lock(device: String, profile: String, locked: bool) -> Result<(), Error> {
	let mut map = OVERLAYS.lock().await;
	let mut ov = load_overlay(&mut map, &device);
	if locked {
		if !ov.has_global() {
			ov.globals = slots_of(&device, &profile).await?;
		}
		ov.locked = true;
		apply_slider(&device, &mut ov, false).await?;
	} else if ov.locked {
		ov.locked = false;
		apply_slider(&device, &mut ov, true).await?;
		ov.stashes.clear();
	}
	save_overlay(&mut map, &device, ov);
	Ok(())
}

/// A slider or dial on `profile` changed (action placed, removed or its settings changed). While
/// locked, that becomes the global set for every page.
#[command]
pub async fn orvo_slider_changed(device: String, profile: String) -> Result<(), Error> {
	let mut map = OVERLAYS.lock().await;
	let mut ov = load_overlay(&mut map, &device);
	if !ov.locked {
		return Ok(());
	}
	let now = slots_of(&device, &profile).await?;
	let top: Vec<Option<ActionInstance>> = ov.globals.iter().map(|g| for_profile(g, &profile)).collect();
	if same_slots(&now, &top) && ov.stashes.contains_key(&profile) {
		return Ok(());
	}
	ov.globals = now;
	apply_slider(&device, &mut ov, false).await?;
	save_overlay(&mut map, &device, ov);
	Ok(())
}

/// A page was opened (maybe a new one): while locked, make sure it shows the global set.
#[command]
pub async fn orvo_slider_refresh(device: String) -> Result<(), Error> {
	let mut map = OVERLAYS.lock().await;
	let mut ov = load_overlay(&mut map, &device);
	if ov.locked {
		if !ov.has_global() && ov.stashes.is_empty() {
			// first time: the sliders and dials on the open page become the ones on top
			let selected = crate::store::profiles::acquire_locks_mut().await.device_stores.get_selected_profile(&device)?;
			ov.globals = slots_of(&device, &selected).await?;
		}
		apply_slider(&device, &mut ov, false).await?;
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
