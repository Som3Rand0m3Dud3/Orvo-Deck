//! Orvo Studio updates: list the releases published on GitHub and install any of them
//! (newer or older), so changing versions is one click from the settings page.

use super::Error;

use crate::built_info;

use serde::Serialize;
use tauri::{AppHandle, command};

pub const RELEASES_API: &str = "https://api.github.com/repos/Som3Rand0m3Dud3/Orvo-Deck/releases";
const USER_AGENT: &str = "OrvoStudio";

#[derive(Serialize, Clone)]
pub struct Release {
	pub tag: String,
	pub version: String,
	pub name: String,
	pub notes: String,
	pub date: String,
	pub page: String,
	/// Download link of the installer for this computer, if the release has one.
	pub installer: Option<String>,
	/// The installer's SHA-256 as published by GitHub ("sha256:…"), when it gives one.
	#[serde(skip)]
	pub installer_digest: Option<String>,
	pub newer: bool,
	pub current: bool,
	/// A test build (GitHub "pre-release"), shown only when test versions are allowed.
	pub prerelease: bool,
}

/// The download link (and published checksum) of the installer for this computer.
fn installer_for_this_os(assets: &[serde_json::Value]) -> Option<(String, Option<String>)> {
	let names_urls = assets.iter().filter_map(|a| {
		Some((
			a.get("name")?.as_str()?.to_lowercase(),
			(a.get("browser_download_url")?.as_str()?.to_owned(), a.get("digest").and_then(|d| d.as_str()).map(str::to_owned)),
		))
	});
	let pick = |ok: &dyn Fn(&str) -> bool| names_urls.clone().find(|(n, _)| ok(n)).map(|(_, u)| u);
	if cfg!(windows) {
		pick(&|n| n.ends_with("-setup.exe")).or_else(|| pick(&|n| n.ends_with(".msi")))
	} else if cfg!(target_os = "macos") {
		pick(&|n| n.ends_with(".dmg"))
	} else {
		pick(&|n| n.ends_with(".appimage")).or_else(|| pick(&|n| n.ends_with(".deb")))
	}
}

/// Test versions are included when asked for, which by default is while the app itself is a 0.x test version.
pub fn test_versions_default() -> bool {
	semver::Version::parse(built_info::PKG_VERSION).map(|v| v.major == 0).unwrap_or(false)
}

pub async fn fetch_releases(include_prerelease: bool) -> Result<Vec<Release>, anyhow::Error> {
	let res = reqwest::Client::new()
		.get(format!("{RELEASES_API}?per_page=50"))
		.header("Accept", "application/vnd.github+json")
		.header("User-Agent", USER_AGENT)
		.send()
		.await?
		.error_for_status()?
		.json::<Vec<serde_json::Value>>()
		.await?;

	let current = semver::Version::parse(built_info::PKG_VERSION)?;
	let mut releases = vec![];
	for r in res {
		if r.get("draft").and_then(|v| v.as_bool()).unwrap_or(false) {
			continue;
		}
		let prerelease = r.get("prerelease").and_then(|v| v.as_bool()).unwrap_or(false);
		if prerelease && !include_prerelease {
			continue;
		}
		let Some(tag) = r.get("tag_name").and_then(|v| v.as_str()) else { continue };
		let Ok(version) = semver::Version::parse(tag.trim_start_matches('v')) else { continue };
		let text = |k: &str| r.get(k).and_then(|v| v.as_str()).unwrap_or("").to_owned();
		let assets = r.get("assets").and_then(|v| v.as_array()).cloned().unwrap_or_default();
		let (installer, installer_digest) = match installer_for_this_os(&assets) {
			Some((url, digest)) => (Some(url), digest),
			None => (None, None),
		};
		releases.push(Release {
			tag: tag.to_owned(),
			version: version.to_string(),
			name: text("name"),
			notes: text("body").trim().to_owned(),
			date: text("published_at").chars().take(10).collect(),
			page: text("html_url"),
			installer,
			installer_digest,
			newer: version > current,
			current: version == current,
			prerelease,
		});
	}
	releases.sort_by(|a, b| semver::Version::parse(&b.version).unwrap().cmp(&semver::Version::parse(&a.version).unwrap()));
	Ok(releases)
}

#[command]
pub async fn list_releases(include_prerelease: Option<bool>) -> Result<Vec<Release>, Error> {
	Ok(fetch_releases(include_prerelease.unwrap_or_else(test_versions_default)).await?)
}

/// Downloads the installer of the chosen release, starts it, and closes Orvo Studio so it can be replaced.
#[command]
pub async fn install_release(app: AppHandle, tag: String) -> Result<(), Error> {
	install(&app, &tag).await.map_err(Into::into)
}

pub async fn install(app: &AppHandle, tag: &str) -> Result<(), anyhow::Error> {
	let releases = fetch_releases(true).await?;
	let Some(release) = releases.into_iter().find(|r| r.tag == tag) else {
		return Err(anyhow::anyhow!("Version {tag} was not found"));
	};

	// Linux: an AppImage replaces its own file and starts again. Installed from a package
	// (.deb, .rpm), the system owns the files, so the release page opens instead.
	#[cfg(target_os = "linux")]
	if let (Some(url), Some(current)) = (&release.installer, running_appimage())
		&& url.to_lowercase().ends_with(".appimage")
	{
		return install_appimage(app, url, release.installer_digest.as_deref(), &current, tag).await;
	}

	// No installer for this computer (or not Windows): open the release page instead.
	let Some(url) = release.installer.filter(|_| cfg!(windows)) else {
		open::that_detached(&release.page)?;
		return Ok(());
	};

	let file_name = url.rsplit('/').next().unwrap_or("OrvoStudio-setup.exe").to_owned();
	let installer = std::env::temp_dir().join(file_name);
	let downloaded = async {
		let (sha, _) = download_to(&url, &installer, Some(app)).await?;
		check_digest(&sha, release.installer_digest.as_deref())
	}
	.await;
	if let Err(error) = downloaded {
		let _ = tokio::fs::remove_file(&installer).await;
		return Err(error);
	}

	// Remember to update the pad too once the new version starts.
	let _ = std::fs::write(crate::shared::config_dir().join("orvo-update-pending"), tag);

	// One click: a hidden helper waits for Orvo Studio to close, runs the installer in passive
	// mode (progress bar only, no questions), deletes the installer and starts the new version.
	let exe = std::env::current_exe()?;
	let quote = |p: &std::path::Path| p.to_string_lossy().replace('\'', "''");
	let script = format!(
		"Start-Sleep -Milliseconds 800; Start-Process -FilePath '{installer}' -ArgumentList '/P' -Wait; Remove-Item -LiteralPath '{installer}' -Force -ErrorAction SilentlyContinue; Start-Process -FilePath '{exe}'",
		installer = quote(&installer),
		exe = quote(&exe),
	);
	let mut command = std::process::Command::new("powershell");
	command.args(["-NoProfile", "-WindowStyle", "Hidden", "-ExecutionPolicy", "Bypass", "-Command", &script]);
	#[cfg(windows)]
	{
		use std::os::windows::process::CommandExt;
		command.creation_flags(0x08000000); // CREATE_NO_WINDOW
	}
	command.spawn()?;
	app.exit(0);
	Ok(())
}

/// What the update card shows while a new version comes down.
#[derive(Clone, Serialize)]
struct DownloadProgress {
	done: u64,
	total: u64,
	/// bytes per second, averaged over the last moments
	speed: u64,
}

const CONNECTIONS: u64 = 8;

/// Downloads `url` into `path` and returns the file's SHA-256 and size. Big files come down
/// over several connections at once (GitHub's download servers hand out any part of a file on
/// request), which is several times faster on slow links; if the server won't do parts, or a
/// part fails, the file is fetched again the plain way. Progress goes to the window as
/// `orvo_update_progress` events when `app` is given.
async fn download_to(url: &str, path: &std::path::Path, app: Option<&AppHandle>) -> Result<(String, u64), anyhow::Error> {
	use sha2::{Digest, Sha256};
	use std::sync::Arc;
	use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
	use tauri::Emitter;
	use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

	let client = reqwest::Client::new();
	let done = Arc::new(AtomicU64::new(0));
	let total = Arc::new(AtomicU64::new(0));
	let finished = Arc::new(AtomicBool::new(false));

	// progress, four times a second
	let ticker = app.cloned().map(|app| {
		let (done, total, finished) = (done.clone(), total.clone(), finished.clone());
		tokio::spawn(async move {
			let mut last = 0u64;
			let mut speed = 0f64;
			loop {
				tokio::time::sleep(std::time::Duration::from_millis(250)).await;
				let now = done.load(Ordering::Relaxed);
				let rate = now.saturating_sub(last) as f64 * 4.0;
				speed = if speed == 0.0 { rate } else { speed * 0.7 + rate * 0.3 };
				last = now;
				let _ = app.emit("orvo_update_progress", DownloadProgress { done: now, total: total.load(Ordering::Relaxed), speed: speed as u64 });
				if finished.load(Ordering::Relaxed) {
					break;
				}
			}
		})
	});

	// Ask for the first byte only: the answer says how big the file is and whether parts work.
	let size = async {
		let probe = client.get(url).header("User-Agent", USER_AGENT).header("Range", "bytes=0-0").send().await.ok()?;
		if probe.status() != reqwest::StatusCode::PARTIAL_CONTENT {
			return None;
		}
		probe.headers().get("content-range")?.to_str().ok()?.rsplit('/').next()?.parse::<u64>().ok()
	}
	.await;

	let mut in_parts = false;
	if let Some(size) = size.filter(|s| *s >= 8 * 1024 * 1024) {
		total.store(size, Ordering::Relaxed);
		let result: Result<(), anyhow::Error> = async {
			tokio::fs::File::create(path).await?.set_len(size).await?;
			let part = size.div_ceil(CONNECTIONS);
			let jobs = (0..CONNECTIONS).map(|n| {
				let (client, done, url, path) = (client.clone(), done.clone(), url.to_owned(), path.to_owned());
				async move {
					let start = n * part;
					let end = ((n + 1) * part).min(size) - 1;
					if start > end {
						return Ok(());
					}
					let mut response = client.get(&url).header("User-Agent", USER_AGENT).header("Range", format!("bytes={start}-{end}")).send().await?.error_for_status()?;
					anyhow::ensure!(response.status() == reqwest::StatusCode::PARTIAL_CONTENT, "the server sent the whole file instead of a part");
					let mut file = tokio::fs::OpenOptions::new().write(true).open(&path).await?;
					file.seek(std::io::SeekFrom::Start(start)).await?;
					let mut got = 0u64;
					while let Some(chunk) = response.chunk().await? {
						got += chunk.len() as u64;
						anyhow::ensure!(got <= end - start + 1, "a part came back too long");
						file.write_all(&chunk).await?;
						done.fetch_add(chunk.len() as u64, Ordering::Relaxed);
					}
					anyhow::ensure!(got == end - start + 1, "a part came back short");
					file.flush().await?;
					Ok::<(), anyhow::Error>(())
				}
			});
			futures::future::try_join_all(jobs).await?;
			Ok(())
		}
		.await;
		match result {
			Ok(()) => in_parts = true,
			Err(error) => log::warn!("Download in parts failed ({error}); fetching the file in one piece"),
		}
	}

	let result: Result<(String, u64), anyhow::Error> = async {
		if !in_parts {
			done.store(0, Ordering::Relaxed);
			let mut response = client.get(url).header("User-Agent", USER_AGENT).send().await?.error_for_status()?;
			total.store(response.content_length().unwrap_or(0), Ordering::Relaxed);
			let mut file = tokio::fs::File::create(path).await?;
			while let Some(chunk) = response.chunk().await? {
				file.write_all(&chunk).await?;
				done.fetch_add(chunk.len() as u64, Ordering::Relaxed);
			}
			file.flush().await?;
		}
		// The checksum is taken from the finished file, whichever way it arrived.
		let mut file = tokio::fs::File::open(path).await?;
		let mut hasher = Sha256::new();
		let mut buffer = vec![0u8; 1 << 20];
		let mut size = 0u64;
		loop {
			let n = file.read(&mut buffer).await?;
			if n == 0 {
				break;
			}
			hasher.update(&buffer[..n]);
			size += n as u64;
		}
		file.sync_all().await.ok();
		Ok((hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>(), size))
	}
	.await;

	finished.store(true, Ordering::Relaxed);
	if let Some(ticker) = ticker {
		let _ = ticker.await;
	}
	result
}

fn check_digest(got: &str, digest: Option<&str>) -> Result<(), anyhow::Error> {
	if let Some(expected) = digest.and_then(|d| d.strip_prefix("sha256:")) {
		anyhow::ensure!(got.eq_ignore_ascii_case(expected), "the download does not match the published checksum");
	}
	Ok(())
}

/// The AppImage file Orvo Studio is running from, if it is one and can be replaced.
#[cfg(target_os = "linux")]
fn running_appimage() -> Option<std::path::PathBuf> {
	use std::os::unix::fs::PermissionsExt;
	let path = std::path::PathBuf::from(std::env::var_os("APPIMAGE")?);
	let folder = path.parent()?;
	let writable = |p: &std::path::Path| std::fs::metadata(p).map(|m| m.permissions().mode() & 0o200 != 0).unwrap_or(false);
	(path.is_file() && writable(&path) && writable(folder)).then_some(path)
}

/// Downloads the new AppImage next to the running one, checks it, swaps it in and restarts.
///
/// The running program keeps using the old file until it exits (Linux keeps a replaced file
/// alive for whoever has it open), so nothing is pulled out from under it, and the file keeps
/// its place and name, so shortcuts to it keep working.
#[cfg(target_os = "linux")]
async fn install_appimage(app: &AppHandle, url: &str, digest: Option<&str>, current: &std::path::Path, tag: &str) -> Result<(), anyhow::Error> {
	replace_appimage(Some(app), url, digest, current).await?;

	// Remember to update the pad too once the new version starts.
	let _ = std::fs::write(crate::shared::config_dir().join("orvo-update-pending"), tag);

	relaunch_command(current).spawn()?;
	app.exit(0);
	Ok(())
}

/// Starts the new version once this one has closed. The helper gets a plain environment: the
/// paths this AppImage set up for itself stop existing when it exits.
#[cfg(target_os = "linux")]
fn relaunch_command(current: &std::path::Path) -> std::process::Command {
	let mut command = std::process::Command::new("sh");
	command.args(["-c", "sleep 1.5; exec \"$0\"", &current.to_string_lossy()]);
	for key in [
		"APPIMAGE",
		"APPDIR",
		"OWD",
		"ARGV0",
		"LD_LIBRARY_PATH",
		"GDK_PIXBUF_MODULE_FILE",
		"GIO_EXTRA_MODULES",
		"GTK_PATH",
		"GTK_EXE_PREFIX",
		"GTK_DATA_PREFIX",
		"GSETTINGS_SCHEMA_DIR",
	] {
		command.env_remove(key);
	}
	command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
	command
}

/// Downloads the file at `url`, checks it and puts it in the place of `current`. On any
/// failure `current` is left exactly as it was.
#[cfg(target_os = "linux")]
async fn replace_appimage(app: Option<&AppHandle>, url: &str, digest: Option<&str>, current: &std::path::Path) -> Result<(), anyhow::Error> {
	use std::os::unix::fs::PermissionsExt;
	use tokio::io::AsyncReadExt;

	let name = current.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "orvo-studio.AppImage".to_owned());
	let partial = current.with_file_name(format!(".{name}.update"));
	let result: Result<(), anyhow::Error> = async {
		let (sha, size) = download_to(url, &partial, app).await?;
		let mut head = [0u8; 4];
		tokio::fs::File::open(&partial).await?.read_exact(&mut head).await?;

		// Never swap in something that is not the published program.
		anyhow::ensure!(size > 1_000_000 && head == [0x7f, b'E', b'L', b'F'], "the download is not an Orvo Studio program file");
		check_digest(&sha, digest)?;
		tokio::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o755)).await?;
		tokio::fs::rename(&partial, current).await?;
		Ok(())
	}
	.await;
	if let Err(error) = result {
		let _ = tokio::fs::remove_file(&partial).await;
		return Err(error);
	}

	Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
	/// Needs a web server handing out a test file:
	/// `ORVO_TEST_UPDATE_URL=http://127.0.0.1:8765/new.AppImage ORVO_TEST_UPDATE_SHA=<sha256> cargo test linux_update -- --ignored`
	#[tokio::test]
	#[ignore]
	async fn linux_update_swaps_the_file_only_when_it_checks_out() {
		use std::os::unix::fs::PermissionsExt;
		let url = std::env::var("ORVO_TEST_UPDATE_URL").expect("ORVO_TEST_UPDATE_URL");
		let sha = std::env::var("ORVO_TEST_UPDATE_SHA").expect("ORVO_TEST_UPDATE_SHA");
		let dir = std::env::temp_dir().join(format!("orvo-update-test-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let current = dir.join("Orvo Studio.AppImage");
		std::fs::write(&current, b"old version").unwrap();

		// a wrong checksum leaves the old file alone and no partial file behind
		let wrong = format!("sha256:{}", "0".repeat(64));
		assert!(super::replace_appimage(None, &url, Some(&wrong), &current).await.is_err());
		assert_eq!(std::fs::read(&current).unwrap(), b"old version");
		assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "a partial download was left behind");

		// a missing file leaves the old file alone too
		assert!(super::replace_appimage(None, &format!("{url}.missing"), None, &current).await.is_err());
		assert_eq!(std::fs::read(&current).unwrap(), b"old version");

		// the right one is swapped in and can be run
		super::replace_appimage(None, &url, Some(&format!("sha256:{sha}")), &current).await.unwrap();
		let meta = std::fs::metadata(&current).unwrap();
		assert!(meta.len() > 1_000_000);
		assert_eq!(meta.permissions().mode() & 0o111, 0o111, "the new file is not runnable");
		assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
		let _ = std::fs::remove_dir_all(&dir);
	}
}

// ---------- Linux: put the AppImage in place and in the app menu ----------
//
// An AppImage downloaded from GitHub runs from wherever it was saved (usually Downloads) and has
// no menu entry. On first start Orvo Studio offers to install itself: the file moves to
// ~/Applications/Orvo-Studio.AppImage and gets a menu entry with its icon. The updater then
// replaces that file in place, so the menu entry keeps working through every update.

#[derive(Serialize)]
pub struct InstallOffer {
	/// where the AppImage runs from now
	from: String,
	/// where it would go
	to: String,
}

#[cfg(target_os = "linux")]
mod linux_install {
	use std::path::{Path, PathBuf};

	pub const FILE_NAME: &str = "Orvo-Studio.AppImage";
	pub const DESKTOP_ID: &str = "com.orvo.studio.desktop";

	pub fn home() -> Option<PathBuf> {
		std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute())
	}
	pub fn target() -> Option<PathBuf> {
		Some(home()?.join("Applications").join(FILE_NAME))
	}
	pub fn desktop_file() -> Option<PathBuf> {
		Some(home()?.join(".local/share/applications").join(DESKTOP_ID))
	}
	pub fn icon_file() -> Option<PathBuf> {
		Some(home()?.join(".local/share/icons/hicolor/512x512/apps/com.orvo.studio.png"))
	}
	pub fn dismissed_flag() -> PathBuf {
		crate::shared::config_dir().join("orvo-install-dismissed")
	}

	/// The menu entry already starts this very file.
	pub fn has_menu_entry(appimage: &Path) -> bool {
		let Some(file) = desktop_file() else { return false };
		std::fs::read_to_string(file).map(|text| text.contains(&*appimage.to_string_lossy())).unwrap_or(false)
	}

	/// A path written into a desktop file's Exec line (quoted, with the few characters the
	/// desktop entry spec treats specially escaped).
	pub fn exec_path(path: &Path) -> String {
		let raw = path.to_string_lossy();
		let mut out = String::from("\"");
		for c in raw.chars() {
			if matches!(c, '"' | '`' | '$' | '\\') {
				out.push('\\');
			}
			out.push(c);
		}
		out.push('"');
		out
	}

	pub fn write_menu_entry(appimage: &Path) -> std::io::Result<()> {
		use std::io::Write;
		let (Some(desktop), Some(icon)) = (desktop_file(), icon_file()) else {
			return Err(std::io::Error::other("no home folder"));
		};
		if let Some(dir) = icon.parent() {
			std::fs::create_dir_all(dir)?;
		}
		std::fs::write(&icon, include_bytes!("../../../icons/icon.png"))?;
		if let Some(dir) = desktop.parent() {
			std::fs::create_dir_all(dir)?;
		}
		let entry = format!(
			"[Desktop Entry]\nType=Application\nName=Orvo Studio\nComment=Set up your Orvo pad\nExec={} %u\nIcon={}\nTerminal=false\nCategories=Utility;AudioVideo;\nMimeType=x-scheme-handler/opendeck;\n",
			exec_path(appimage),
			icon.to_string_lossy()
		);
		let partial = desktop.with_extension("desktop.partial");
		let mut file = std::fs::File::create(&partial)?;
		file.write_all(entry.as_bytes())?;
		file.sync_all()?;
		std::fs::rename(&partial, &desktop)?;
		// Menus pick new entries up by themselves; this only makes it quicker where it exists.
		let _ = std::process::Command::new("update-desktop-database")
			.arg(desktop.parent().unwrap_or(Path::new(".")))
			.stdout(std::process::Stdio::null())
			.stderr(std::process::Stdio::null())
			.status();
		Ok(())
	}

	/// Start-with-the-computer entries that point at the old file are pointed at the new one.
	pub fn repoint_autostart(old: &Path, new: &Path) {
		let Some(dir) = home().map(|h| h.join(".config/autostart")) else { return };
		let (old, new) = (old.to_string_lossy().into_owned(), new.to_string_lossy().into_owned());
		let Ok(entries) = std::fs::read_dir(dir) else { return };
		for entry in entries.flatten() {
			let path = entry.path();
			if path.extension().is_some_and(|e| e == "desktop")
				&& let Ok(text) = std::fs::read_to_string(&path)
				&& text.contains(&old)
			{
				let _ = std::fs::write(&path, text.replace(&old, &new));
			}
		}
	}
}

/// Linux: whether to offer to install the running AppImage (None = nothing to offer).
#[command]
pub fn orvo_install_offer() -> Option<InstallOffer> {
	#[cfg(target_os = "linux")]
	{
		use linux_install::*;
		let current = running_appimage()?;
		let to = target()?;
		// already in the menu (wherever it lives), or the person said no
		if dismissed_flag().exists() || has_menu_entry(&current) {
			return None;
		}
		Some(InstallOffer { from: current.to_string_lossy().into_owned(), to: to.to_string_lossy().into_owned() })
	}
	#[cfg(not(target_os = "linux"))]
	None
}

/// Linux: "Not now / don't ask again" for the install offer.
#[command]
pub fn orvo_install_dismiss() {
	#[cfg(target_os = "linux")]
	let _ = std::fs::write(linux_install::dismissed_flag(), b"1");
}

/// Linux: moves the running AppImage to ~/Applications, adds the menu entry and restarts from there.
#[command]
pub async fn orvo_install_appimage(app: AppHandle) -> Result<(), Error> {
	#[cfg(target_os = "linux")]
	{
		use linux_install::*;
		use std::os::unix::fs::PermissionsExt;
		let Some(current) = running_appimage() else {
			return Err(anyhow::anyhow!("Orvo Studio isn't running from an AppImage it can move").into());
		};
		let Some(to) = target() else {
			return Err(anyhow::anyhow!("No home folder found").into());
		};
		if current != to {
			if let Some(dir) = to.parent() {
				tokio::fs::create_dir_all(dir).await?;
			}
			// copy next to the target, then swap it in: a half-copied file never takes its place
			let partial = to.with_file_name(format!(".{FILE_NAME}.install"));
			tokio::fs::copy(&current, &partial).await?;
			tokio::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o755)).await?;
			tokio::fs::rename(&partial, &to).await?;
		}
		write_menu_entry(&to)?;
		repoint_autostart(&current, &to);
		if current != to {
			// This copy keeps running from the old file until it exits; Linux keeps it alive.
			let _ = tokio::fs::remove_file(&current).await;
			relaunch_command(&to).spawn()?;
			app.exit(0);
		}
		Ok(())
	}
	#[cfg(not(target_os = "linux"))]
	{
		let _ = app;
		Err(anyhow::anyhow!("Only for Linux").into())
	}
}
