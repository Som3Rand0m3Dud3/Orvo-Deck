//! Orvo: whether the window is drawn with the graphics card.
//!
//! Windows and macOS always do. On Linux the web engine can leave the window blank on some
//! graphics drivers when it does, so there it is off until asked for. Turning it on is a trial:
//! the app restarts with it, asks "does everything look right?", and goes back by itself when
//! nobody says yes (a blank window can't be answered). The choice lives in a small file read
//! before the window exists.

use super::Error;

use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, command};

static ON: AtomicBool = AtomicBool::new(false);
static TRIAL: AtomicBool = AtomicBool::new(false);

fn file() -> Option<std::path::PathBuf> {
	let base = std::env::var_os("XDG_CONFIG_HOME")
		.map(std::path::PathBuf::from)
		.filter(|p| p.is_absolute())
		.or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))?;
	Some(base.join("com.orvo.studio").join("orvo-graphics"))
}

fn write(state: &str) -> std::io::Result<()> {
	let path = file().ok_or_else(|| std::io::Error::other("no home folder"))?;
	if let Some(dir) = path.parent() {
		std::fs::create_dir_all(dir)?;
	}
	std::fs::write(path, state)
}

/// Called once, before anything else: should this run draw with the graphics card?
pub fn start() -> bool {
	let state = file().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
	match state.trim() {
		"on" => ON.store(true, Ordering::Relaxed),
		"trial" => {
			// If this run can't draw, the next one must start the safe way without any help.
			let _ = write("off");
			ON.store(true, Ordering::Relaxed);
			TRIAL.store(true, Ordering::Relaxed);
		}
		_ => {}
	}
	ON.load(Ordering::Relaxed)
}

#[derive(serde::Serialize)]
pub struct GfxState {
	/// false where there is nothing to choose (Windows, macOS: always on)
	choice: bool,
	on: bool,
	/// this run is the trial: ask whether to keep it
	trial: bool,
}

#[command]
pub fn orvo_gfx_state() -> GfxState {
	let linux = cfg!(target_os = "linux");
	GfxState { choice: linux, on: !linux || ON.load(Ordering::Relaxed), trial: TRIAL.load(Ordering::Relaxed) }
}

/// Turns graphics-card drawing on (as a trial) or off, and restarts to apply it.
#[command]
pub async fn orvo_gfx_request(app: AppHandle, on: bool) -> Result<(), Error> {
	write(if on { "trial" } else { "off" })?;
	crate::shared::restart(&app)
}

/// "Yes, it looks right": keep it on from now on.
#[command]
pub fn orvo_gfx_keep() -> Result<(), Error> {
	TRIAL.store(false, Ordering::Relaxed);
	write("on")?;
	Ok(())
}
