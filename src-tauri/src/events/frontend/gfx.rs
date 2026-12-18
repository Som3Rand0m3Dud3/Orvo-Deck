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
		"full" => ON.store(true, Ordering::Relaxed),
		// ("on" is from 0.10.5, where it meant half of this: it gets asked again.)
		"trial" | "on" => {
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
	/// what the web engine was really started with (Linux): composing on the graphics card, and
	/// handing frames straight to the screen instead of copying them
	compositing: bool,
	direct: bool,
}

#[command]
pub fn orvo_gfx_state() -> GfxState {
	let linux = cfg!(target_os = "linux");
	let unset = |name: &str| std::env::var_os(name).is_none_or(|v| v != "1");
	GfxState {
		choice: linux,
		on: !linux || ON.load(Ordering::Relaxed),
		trial: TRIAL.load(Ordering::Relaxed),
		compositing: !linux || unset("WEBKIT_DISABLE_COMPOSITING_MODE"),
		direct: !linux || unset("WEBKIT_DISABLE_DMABUF_RENDERER"),
	}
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
	write("full")?;
	Ok(())
}

/// Saves the "is it smooth?" report from Settings into the Downloads folder and returns where.
#[command]
pub fn orvo_save_report(app: AppHandle, text: String) -> Result<String, Error> {
	use tauri::Manager;
	let dir = app.path().download_dir().or_else(|_| app.path().home_dir()).map_err(|e| anyhow::anyhow!(e))?;
	let path = dir.join("orvo-smoothness.txt");
	std::fs::write(&path, text)?;
	Ok(path.to_string_lossy().into_owned())
}
