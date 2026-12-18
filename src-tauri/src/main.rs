// Prevents additional console window on Windows in release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod application_watcher;
mod device_sleep;
mod elgato;
mod encoder_layouts;
mod events;
mod plugins;
mod power_events;
mod shared;
mod soundboard;
mod store;
mod zip_extract;

mod built_info {
	include!(concat!(env!("OUT_DIR"), "/built.rs"));
}

use events::frontend;
use shared::PRODUCT_NAME;

use std::sync::OnceLock;
use std::time::Duration;

use tauri::{
	AppHandle, Builder, Manager, WindowEvent,
	menu::{IconMenuItemBuilder, MenuBuilder, MenuItemBuilder, PredefinedMenuItem},
	tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};
use tauri_plugin_log::{Target, TargetKind};

static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();
const SAVE_PROBE: Duration = Duration::from_secs(30);

fn show_window(app: &AppHandle) -> Result<(), tauri::Error> {
	#[cfg(target_os = "macos")]
	{
		use tauri::ActivationPolicy;
		let _ = app.set_activation_policy(ActivationPolicy::Regular);
	}

	restore_window_state(app);
	let window = app.get_webview_window("main").ok_or_else(|| tauri::Error::WebviewNotFound)?;
	window.show().and_then(|_| window.set_focus())
}

// Orvo: remember whether the window was full screen (or its size and place) when it is closed,
// hidden to the tray or the app quits, and open it the same way next time (full screen by default).
fn window_state_path(app: &AppHandle) -> Option<std::path::PathBuf> {
	app.path().app_config_dir().ok().map(|d| d.join("orvo-window.json"))
}

fn save_window_state(app: &AppHandle) {
	let Some(window) = app.get_webview_window("main") else { return };
	if !window.is_visible().unwrap_or(false) || window.is_minimized().unwrap_or(false) {
		return;
	}
	let max = window.is_maximized().unwrap_or(true);
	let mut state = serde_json::json!({ "max": max });
	if !max {
		if let (Ok(pos), Ok(size)) = (window.outer_position(), window.inner_size()) {
			state = serde_json::json!({ "max": false, "x": pos.x, "y": pos.y, "w": size.width, "h": size.height });
		}
	}
	if let Some(path) = window_state_path(app) {
		let _ = std::fs::create_dir_all(path.parent().unwrap());
		let _ = std::fs::write(path, state.to_string());
	}
}

static WINDOW_RESTORED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn restore_window_state(app: &AppHandle) {
	if WINDOW_RESTORED.swap(true, std::sync::atomic::Ordering::SeqCst) {
		return;
	}
	let Some(window) = app.get_webview_window("main") else { return };
	let state: serde_json::Value = window_state_path(app)
		.and_then(|p| std::fs::read(p).ok())
		.and_then(|b| serde_json::from_slice(&b).ok())
		.unwrap_or_else(|| serde_json::json!({ "max": true }));
	if state["max"].as_bool().unwrap_or(true) {
		let _ = window.maximize();
		return;
	}
	if let (Some(w), Some(h)) = (state["w"].as_u64(), state["h"].as_u64()) {
		let _ = window.set_size(tauri::PhysicalSize::new(w as u32, h as u32));
	}
	if let (Some(x), Some(y)) = (state["x"].as_i64(), state["y"].as_i64()) {
		// only if that spot is still on a screen (a monitor may have been unplugged)
		let on_screen = window.available_monitors().unwrap_or_default().iter().any(|m| {
			let (p, s) = (m.position(), m.size());
			x as i32 + 50 >= p.x && (x as i32) < p.x + s.width as i32 - 50 && y as i32 >= p.y && (y as i32) < p.y + s.height as i32 - 50
		});
		if on_screen {
			let _ = window.set_position(tauri::PhysicalPosition::new(x as i32, y as i32));
		}
	}
}

fn hide_window(app: &AppHandle) -> Result<(), tauri::Error> {
	save_window_state(app);
	let window = app.get_webview_window("main").ok_or_else(|| tauri::Error::WebviewNotFound)?;
	window.hide()?;

	#[cfg(target_os = "macos")]
	{
		use tauri::ActivationPolicy;
		let _ = app.set_activation_policy(ActivationPolicy::Accessory);
	}

	Ok(())
}

#[tokio::main]
async fn main() {
	log_panics::init();
	let _ = fix_path_env::fix();

	#[cfg(target_os = "linux")]
	// SAFETY: std::env::set_var can cause race conditions in multithreaded contexts. We have not spawned any other threads at this point.
	unsafe {
		// Drawing with the graphics card and handing its frames straight to the screen is what
		// makes the app's motion smooth, but on some Linux graphics drivers it leaves the window
		// blank or crashes, so it is a choice (Settings > Smooth graphics): off until the person
		// has turned it on and confirmed the window still looks right. Off = the web engine
		// composes on the processor (no compositing) and copies frames instead of sharing them
		// (no DMABUF renderer). A restart hands this run the previous run's environment, so both
		// switches are set afresh every time; ORVO_KEEP_WEBKIT_ENV=1 leaves them to the person.
		if std::env::var_os("ORVO_KEEP_WEBKIT_ENV").is_none() {
			let on = frontend::gfx::start();
			for name in ["WEBKIT_DISABLE_DMABUF_RENDERER", "WEBKIT_DISABLE_COMPOSITING_MODE"] {
				if on {
					std::env::remove_var(name);
				} else {
					std::env::set_var(name, "1");
				}
			}
			std::env::remove_var("ORVO_SET_COMPOSITING");
		}
	}

	let app = match Builder::default()
		.invoke_handler(tauri::generate_handler![
			frontend::restart,
			frontend::get_devices,
			frontend::get_port_base,
			frontend::get_categories,
			frontend::get_localisations,
			frontend::get_applications,
			frontend::get_application_profiles,
			frontend::set_application_profiles,
			frontend::get_fonts,
			frontend::instances::create_instance,
			frontend::instances::move_instance,
			frontend::instances::remove_instance,
			frontend::instances::swap_instances,
			frontend::instances::orvo_stash_instance,
			frontend::instances::orvo_unstash_instance,
			frontend::instances::set_state,
			frontend::instances::set_child_delay,
			frontend::instances::update_image,
			frontend::instances::trigger_virtual_press,
			frontend::profiles::get_profiles,
			frontend::profiles::get_selected_profile,
			frontend::profiles::set_selected_profile,
			frontend::profiles::delete_profile,
			frontend::profiles::rename_profile,
			frontend::property_inspector::make_info,
			frontend::property_inspector::switch_property_inspector,
			frontend::property_inspector::open_url,
			frontend::plugins::list_plugins,
			frontend::plugins::install_plugin,
			frontend::marketplace::orvo_take_pending_installs,
			frontend::plugins::remove_plugin,
			frontend::plugins::reload_plugin,
			frontend::plugins::show_settings_interface,
			frontend::settings::get_settings,
			frontend::settings::set_settings,
			frontend::settings::open_config_directory,
			frontend::settings::open_log_directory,
			frontend::settings::get_build_info,
			frontend::settings::backup_config_directory,
			frontend::settings::restore_config_directory,
			frontend::updates::list_releases,
			frontend::updates::install_release,
			frontend::updates::orvo_install_offer,
			frontend::updates::orvo_install_dismiss,
			frontend::updates::orvo_install_appimage,
			frontend::pad::request_pad_status,
			frontend::pad::update_pad_firmware,
			frontend::pad::orvo_get_profile,
			frontend::pad::orvo_page_images,
			frontend::pad::orvo_pad_settings,
			frontend::pad::orvo_slider_locks,
			frontend::gfx::orvo_gfx_state,
			frontend::gfx::orvo_gfx_request,
			frontend::gfx::orvo_gfx_keep,
			frontend::gfx::orvo_save_report,
			frontend::pad::orvo_take_startup_notice,
			frontend::pad::orvo_slider_changed,
			frontend::pad::orvo_slider_refresh,
			frontend::pad::orvo_slider_lock,
			frontend::pad::orvo_take_update_marker,
			frontend::instances::orvo_set_instance_settings,
			soundboard::sb_state,
			soundboard::sb_add_files,
			soundboard::sb_add_bytes,
			soundboard::sb_update,
			soundboard::sb_reorder,
			soundboard::sb_remove,
			soundboard::sb_play,
			soundboard::sb_playing,
			soundboard::sb_stop_all,
			soundboard::sb_set_config,
			soundboard::sb_pc_apps,
			soundboard::sb_refresh,
			soundboard::sb_listen,
			soundboard::sb_preview,
			soundboard::sb_stop,
			soundboard::sb_waveform,
			soundboard::sb_set_voice,
			soundboard::sb_save_voice,
			soundboard::sb_delete_voice,
			soundboard::sb_set_tweak,
			soundboard::ai::sb_ai_install,
			soundboard::ai::sb_ai_add,
			soundboard::ai::sb_ai_add_bytes,
			soundboard::ai::sb_ai_update,
			soundboard::ai::sb_ai_remove,
			soundboard::ai::sb_ai_state,
			soundboard::online::sb_online_search,
			soundboard::online::sb_online_add,
			frontend::orvo_kv_get,
			frontend::orvo_kv_set,
			soundboard::sb_meter,
		])
		.setup(|app| {
			APP_HANDLE.set(app.handle().clone()).unwrap();
			// Orvo Soundboard: reopen the virtual mic if it was set up before.
			std::thread::spawn(soundboard::init);

			if !std::env::args().any(|v| v == "--hide") {
				restore_window_state(app.handle());
			}
			#[cfg(windows)]
			if !std::env::args().any(|v| v == "--hide") {
				let _ = app.get_webview_window("main").unwrap().show();
			}
			#[cfg(not(windows))]
			if std::env::args().any(|v| v == "--hide") {
				let _ = hide_window(app.handle());
			}

			let old = app.path().config_dir().unwrap().join("com.amansprojects.opendeck");
			if old.exists() {
				let _ = std::fs::rename(old, app.path().app_config_dir().unwrap());
			}

			// Orvo: on first launch, bring over an existing OpenDeck setup (profiles, plugins, settings)
			let orvo_dir = app.path().app_config_dir().unwrap();
			let opendeck_dir = app.path().config_dir().unwrap().join("opendeck");
			if !orvo_dir.exists() && opendeck_dir.exists() {
				if let Err(error) = shared::copy_dir(&opendeck_dir, &orvo_dir) {
					log::warn!("Failed to import OpenDeck settings: {error}");
				}
			}

			let mut settings = store::get_settings();
			let current_version = semver::Version::parse(built_info::PKG_VERSION)?;
			let settings_version = semver::Version::parse(&settings.value.version)?;
			// Any version change (upgrade or rollback) is allowed, so the version picker can go back and forth.
			let from_opendeck = settings_version.major >= 2;
			if current_version != settings_version {
				let first_run = settings.value.version == "0.0.0" || from_opendeck;
				settings.value.version = built_info::PKG_VERSION.to_owned();
				settings.value.statistics = false;
				settings.save()?;
				let (title, message) = if first_run {
					(
						format!("Welcome to {PRODUCT_NAME}"),
						format!(
							"Thanks for installing {PRODUCT_NAME} v{}!\nIf you used OpenDeck before, your profiles and plugins were brought over.",
							built_info::PKG_VERSION
						),
					)
				} else {
					(
						format!("{PRODUCT_NAME} updated"),
						format!("{PRODUCT_NAME} is now on v{} (was v{}).", built_info::PKG_VERSION, settings_version),
					)
				};
				// shown by the app itself (Orvo-styled pop-up), not as a Windows message box
				*frontend::pad::STARTUP_NOTICE.lock().unwrap() = Some((title, message));
			}

			use tauri_plugin_aptabase::{Builder, EventTracker, InitOptions};
			app.handle().plugin(
				Builder::new("") // usage statistics are off in Orvo Studio
					.with_options(InitOptions {
						host: Some("https://aptabase.amankhanna.me".to_owned()),
						flush_interval: None,
					})
					.build(),
			)?;
			let _ = app.track_event("app_started", None);

			tokio::spawn(async {
				loop {
					elgato::initialise_devices().await;
					tokio::time::sleep(std::time::Duration::from_secs(10)).await;
				}
			});

			tokio::spawn(async {
				loop {
					tokio::time::sleep(SAVE_PROBE).await;
					if let Err(error) = store::profiles::flush_stale_profiles().await {
						log::error!("Failed to flush stale profiles: {error}");
					}
				}
			});

			plugins::initialise_plugins();
			application_watcher::init_application_watcher();
			device_sleep::init_device_sleep();
			power_events::init_power_events();

			let label = IconMenuItemBuilder::with_id("label", PRODUCT_NAME)
				.icon(app.default_window_icon().unwrap().clone())
				.enabled(false)
				.build(app)?;
			let show = MenuItemBuilder::with_id("show", "Show").build(app)?;
			let hide = MenuItemBuilder::with_id("hide", "Hide").build(app)?;
			let restart = MenuItemBuilder::with_id("restart", "Restart").build(app)?;
			let quit = MenuItemBuilder::with_id("quit", "Quit").build(app)?;
			let separator = PredefinedMenuItem::separator(app)?;
			let menu = MenuBuilder::new(app).items(&[&label, &separator, &show, &hide, &separator, &restart, &quit]).build()?;
			let _tray = TrayIconBuilder::with_id("opendeck")
				.menu(&menu)
				.icon(app.default_window_icon().unwrap().clone())
				.show_menu_on_left_click(false)
				.on_tray_icon_event(move |icon, event| {
					if let TrayIconEvent::Click { button, button_state, .. } = event {
						if button != MouseButton::Left || button_state != MouseButtonState::Down {
							return;
						}

						let app_handle = icon.app_handle();
						let window = app_handle.get_webview_window("main").unwrap();
						let _ = if window.is_visible().unwrap_or(false) { hide_window(app_handle) } else { show_window(app_handle) };
					}
				})
				.on_menu_event(move |app, event| {
					let _ = match event.id().as_ref() {
						"show" => show_window(app),
						"hide" => hide_window(app),
						"restart" => shared::restart(app),
						"quit" => {
							save_window_state(app);
							app.exit(0);
							Ok(())
						}
						_ => Ok(()),
					};
				})
				.build(app)?;

			#[cfg(any(target_os = "linux", all(debug_assertions, windows)))]
			{
				use tauri_plugin_deep_link::DeepLinkExt;
				let _ = app.deep_link().register_all();
			}

			// (new versions are shown by the Orvo Studio card and a dot on Settings)

			// Orvo was started by opening a plugin file or a Marketplace link.
			let args: Vec<String> = std::env::args().collect();
			frontend::marketplace::handle_handoff(app.handle(), &args, false);

			Ok(())
		})
		.plugin(
			tauri_plugin_log::Builder::default()
				.targets([Target::new(TargetKind::LogDir { file_name: None }), Target::new(TargetKind::Stdout)])
				.level(log::LevelFilter::Info)
				.level_for("opendeck", log::LevelFilter::Debug)
				.build(),
		)
		.plugin(tauri_plugin_cors_fetch::init())
		.plugin(
			tauri_plugin_single_instance::Builder::new()
				.callback(|app, args, _| {
					if frontend::marketplace::handle_handoff(app, &args, true) {
						// a plugin file or a Marketplace link: installed by Orvo
					} else if let Some(pos) = args.iter().position(|x| x.starts_with("openaction://") || x.starts_with("streamdeck://"))
						&& let Ok(url) = reqwest::Url::parse(&args[pos])
						&& let Some(mut path) = url.path_segments()
					{
						if url.host_str() == Some("plugins")
							&& path.next() == Some("message")
							&& let Some(plugin_id) = path.next()
						{
							if !url.query_pairs().any(|(k, v)| k == url.scheme() && v == "hidden") {
								let _ = show_window(app);
							}

							let plugin_id = if url.scheme() == "streamdeck" { format!("{plugin_id}.sdPlugin") } else { plugin_id.to_owned() };
							let url = args[pos].clone();
							std::thread::spawn(move || {
								tauri::async_runtime::block_on(async move {
									if let Err(error) = events::outbound::deep_link::did_receive_deep_link(&plugin_id, url).await {
										log::error!("Failed to process deep link for plugin {plugin_id}: {error}");
									}
								});
							});
						}
					} else if let Some(pos) = args.iter().position(|x| x.to_lowercase().trim() == "--reload-plugin") {
						if args.len() > pos + 1 {
							let app = app.clone();
							let plugin_id = args[pos + 1].clone();
							std::thread::spawn(move || {
								tauri::async_runtime::block_on(frontend::plugins::reload_plugin(app, plugin_id));
							});
						}
					} else if let Some(pos) = args.iter().position(|x| x.to_lowercase().trim() == "--sleep-device") {
						if args.len() > pos + 1 {
							let device_id = args[pos + 1].clone();
							std::thread::spawn(move || {
								if let Err(error) = tauri::async_runtime::block_on(device_sleep::sleep_device(device_id)) {
									log::error!("Failed to sleep device: {error}");
								}
							});
						}
					} else if let Some(pos) = args.iter().position(|x| x.to_lowercase().trim() == "--wake-device") {
						if args.len() > pos + 1 {
							let device_id = args[pos + 1].clone();
							std::thread::spawn(move || {
								if let Err(error) = tauri::async_runtime::block_on(device_sleep::wake_device(&device_id)) {
									log::error!("Failed to wake device: {error}");
								}
							});
						}
					} else if let Some(pos) = args.iter().position(|x| x.to_lowercase().trim() == "--process-message") {
						if args.len() > pos + 1 {
							let message = args[pos + 1].clone();
							std::thread::spawn(move || {
								tauri::async_runtime::block_on(events::inbound::process_incoming_message(Ok(tokio_tungstenite::tungstenite::Message::Text(message.into())), "", true));
							});
						}
					} else {
						let _ = show_window(app);
					}
				})
				.dbus_id("me.amankhanna.opendeck")
				.build(),
		)
		.plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--hide"])))
		.plugin(tauri_plugin_dialog::init())
		.plugin(tauri_plugin_deep_link::init())
		.on_window_event(|window, event| {
			if window.label() != "main" {
				return;
			}
			if let WindowEvent::CloseRequested { api, .. } = event {
				save_window_state(window.app_handle());
				if store::get_settings().value.background {
					let _ = hide_window(window.app_handle());
					api.prevent_close();
				} else {
					window.app_handle().exit(0);
				}
			}
		})
		.build(tauri::generate_context!())
	{
		Ok(app) => app,
		Err(error) => panic!("failed to build Tauri application: {}", error),
	};

	app.run(|app, event| {
		if let tauri::RunEvent::Exit = event {
			// leave the system's audio as it was found
			soundboard::shutdown();
			futures::executor::block_on(async {
				let device_ids = shared::DEVICES.iter().filter(|entry| !entry.id.starts_with("sd-")).map(|entry| entry.id.clone()).collect::<Vec<_>>();
				for id in device_ids {
					let _ = events::outbound::devices::clear_screen(id).await;
				}
			});

			#[cfg(windows)]
			{
				std::thread::sleep(std::time::Duration::from_millis(750));
				futures::executor::block_on(plugins::deactivate_plugins());
			}

			let flush_future = store::profiles::flush_stale_profiles();
			match futures::executor::block_on(flush_future) {
				Ok(_) => log::info!("Successfully flushed all stale profiles on exit"),
				Err(error) => log::error!("Failed to flush stale profiles on exit: {error}"),
			}

			tokio::spawn(elgato::reset_devices());
			use tauri_plugin_aptabase::EventTracker;
			app.flush_events_blocking();
		}
	});
}
