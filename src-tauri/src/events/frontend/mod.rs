pub mod instances;
pub mod marketplace;
pub mod pad;
pub mod plugins;
pub mod profiles;
pub mod property_inspector;
pub mod settings;
pub mod gfx;
pub mod updates;

use crate::shared::{CATEGORIES, Category, DEVICES, DeviceInfo};

use std::collections::HashMap;

use font_loader::system_fonts;
use tauri::{Emitter, Manager, command};

#[derive(Debug, serde_with::SerializeDisplay, serde::Deserialize)]
pub struct Error {
	pub description: String,
}

impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{}", self.description)
	}
}
impl std::error::Error for Error {}

impl Error {
	fn new(description: String) -> Self {
		log::error!("{}", description);
		Self { description }
	}
}

impl From<serde_json::Error> for Error {
	fn from(error: serde_json::Error) -> Self {
		Self::new(error.to_string())
	}
}

impl From<std::io::Error> for Error {
	fn from(error: std::io::Error) -> Self {
		Self::new(error.to_string())
	}
}

impl From<anyhow::Error> for Error {
	fn from(error: anyhow::Error) -> Self {
		Self::new(error.to_string())
	}
}

#[command]
pub async fn restart(app: tauri::AppHandle) {
	crate::shared::restart(&app);
}

#[command]
pub async fn get_devices() -> dashmap::DashMap<String, DeviceInfo> {
	DEVICES.clone()
}

pub async fn update_devices() {
	let app = crate::APP_HANDLE.get().unwrap();
	let _ = app.get_webview_window("main").unwrap().emit("devices", DEVICES.clone());
}

#[command]
pub async fn get_port_base() -> u16 {
	*crate::plugins::PORT_BASE
}

#[command]
pub async fn get_categories() -> HashMap<String, Category> {
	CATEGORIES.read().await.clone()
}

#[command]
pub async fn get_localisations(locale: &str) -> Result<HashMap<String, serde_json::Value>, Error> {
	let mut localisations: HashMap<String, serde_json::Value> = HashMap::new();

	let mut entries = match tokio::fs::read_dir(&crate::shared::config_dir().join("plugins")).await {
		Ok(entries) => entries,
		Err(error) => return Err(anyhow::Error::from(error).into()),
	};

	while let Ok(Some(entry)) = entries.next_entry().await {
		let path = match entry.metadata().await.unwrap().is_symlink() {
			true => tokio::fs::read_link(entry.path()).await.unwrap(),
			false => entry.path(),
		};
		let metadata = tokio::fs::metadata(&path).await.unwrap();
		if metadata.is_dir() {
			let Ok(locale) = tokio::fs::read(path.join(format!("{locale}.json"))).await else { continue };
			let Ok(locale): Result<serde_json::Value, _> = serde_json::from_slice(&locale) else {
				continue;
			};
			localisations.insert(path.file_name().unwrap().to_str().unwrap().to_owned(), locale);
		}
	}

	Ok(localisations)
}

#[command]
pub async fn get_applications() -> Vec<String> {
	crate::application_watcher::APPLICATIONS.read().await.clone()
}

#[command]
pub async fn get_application_profiles() -> crate::application_watcher::ApplicationProfiles {
	crate::application_watcher::APPLICATION_PROFILES.read().await.value.clone()
}

#[command]
pub async fn set_application_profiles(value: crate::application_watcher::ApplicationProfiles) -> Result<(), Error> {
	let mut store = crate::application_watcher::APPLICATION_PROFILES.write().await;
	store.value = value;
	Ok(store.save()?)
}

#[command]
pub fn get_fonts() -> Vec<String> {
	system_fonts::query_all()
}

/// Orvo: small JSON values the app keeps (e.g. your edited action pictures and names).
fn kv_path(key: &str) -> Option<std::path::PathBuf> {
	if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
		return None;
	}
	Some(crate::shared::config_dir().join("orvo").join(format!("{key}.json")))
}

#[command]
pub fn orvo_kv_get(key: String) -> serde_json::Value {
	kv_path(&key)
		.and_then(|p| std::fs::read_to_string(p).ok())
		.and_then(|t| serde_json::from_str(&t).ok())
		.unwrap_or(serde_json::Value::Null)
}

#[command]
pub fn orvo_kv_set(key: String, value: serde_json::Value) -> Result<(), Error> {
	let path = kv_path(&key).ok_or_else(|| anyhow::anyhow!("bad key"))?;
	std::fs::create_dir_all(path.parent().unwrap()).map_err(anyhow::Error::from)?;
	let tmp = path.with_extension("json.temp");
	std::fs::write(&tmp, serde_json::to_vec(&value).map_err(anyhow::Error::from)?).map_err(anyhow::Error::from)?;
	std::fs::rename(&tmp, &path).map_err(anyhow::Error::from)?;
	Ok(())
}
