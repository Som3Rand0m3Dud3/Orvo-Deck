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

	let bytes = reqwest::Client::new().get(&url).header("User-Agent", USER_AGENT).send().await?.error_for_status()?.bytes().await?;
	let file_name = url.rsplit('/').next().unwrap_or("OrvoStudio-setup.exe").to_owned();
	let installer = std::env::temp_dir().join(file_name);
	tokio::fs::write(&installer, &bytes).await?;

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
	replace_appimage(url, digest, current).await?;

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
async fn replace_appimage(url: &str, digest: Option<&str>, current: &std::path::Path) -> Result<(), anyhow::Error> {
	use sha2::{Digest, Sha256};
	use std::os::unix::fs::PermissionsExt;
	use tokio::io::AsyncWriteExt;

	let name = current.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "orvo-studio.AppImage".to_owned());
	let partial = current.with_file_name(format!(".{name}.update"));
	let result: Result<(), anyhow::Error> = async {
		let mut response = reqwest::Client::new().get(url).header("User-Agent", USER_AGENT).send().await?.error_for_status()?;
		let mut file = tokio::fs::File::create(&partial).await?;
		let mut hasher = Sha256::new();
		let mut head: Vec<u8> = Vec::new();
		let mut size = 0u64;
		while let Some(chunk) = response.chunk().await? {
			if head.len() < 4 {
				head.extend(chunk.iter().take(4 - head.len()));
			}
			hasher.update(&chunk);
			size += chunk.len() as u64;
			file.write_all(&chunk).await?;
		}
		file.flush().await?;
		file.sync_all().await?;
		drop(file);

		// Never swap in something that is not the published program.
		anyhow::ensure!(size > 1_000_000 && head == [0x7f, b'E', b'L', b'F'], "the download is not an Orvo Studio program file");
		if let Some(expected) = digest.and_then(|d| d.strip_prefix("sha256:")) {
			let got = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>();
			anyhow::ensure!(got.eq_ignore_ascii_case(expected), "the download does not match the published checksum");
		}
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
		assert!(super::replace_appimage(&url, Some(&wrong), &current).await.is_err());
		assert_eq!(std::fs::read(&current).unwrap(), b"old version");
		assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "a partial download was left behind");

		// a missing file leaves the old file alone too
		assert!(super::replace_appimage(&format!("{url}.missing"), None, &current).await.is_err());
		assert_eq!(std::fs::read(&current).unwrap(), b"old version");

		// the right one is swapped in and can be run
		super::replace_appimage(&url, Some(&format!("sha256:{sha}")), &current).await.unwrap();
		let meta = std::fs::metadata(&current).unwrap();
		assert!(meta.len() > 1_000_000);
		assert_eq!(meta.permissions().mode() & 0o111, 0o111, "the new file is not runnable");
		assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
		let _ = std::fs::remove_dir_all(&dir);
	}
}
