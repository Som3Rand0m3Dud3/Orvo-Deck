//! Orvo: "PC audio" — sound other apps play, sent into the virtual mic.
//!
//! Uses Windows' per-process loopback capture (Windows 10 2004+): one capture per app, so the
//! user decides exactly which apps others hear. "Everything" mode captures every app that has
//! an audio session, except Orvo Studio itself and the excluded apps (voice-chat apps by
//! default, so friends never hear themselves echoed back).
//!
//! The capture thread mixes the apps into one 48 kHz stereo stream and pushes it into a ring
//! that the virtual-mic output reads (see `engine::Levels::pc_in`).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

/// Apps left out of "Everything" unless the user changes it: voice chat (it would echo).
pub const DEFAULT_EXCLUDED: [&str; 9] = [
	"discord.exe",
	"discordptb.exe",
	"discordcanary.exe",
	"ms-teams.exe",
	"teams.exe",
	"zoom.exe",
	"slack.exe",
	"skype.exe",
	"whatsapp.exe",
];

/// One app that has sound on this PC (for the picker).
#[derive(Clone, Serialize, Debug)]
pub struct AudioApp {
	/// lower-case exe name, the id used in settings ("spotify.exe")
	pub exe: String,
	/// what to show ("Spotify")
	pub name: String,
	/// playing sound right now
	pub active: bool,
}

/// What to capture.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize, Debug)]
pub struct Targets {
	pub on: bool,
	/// true: every app except `excluded`; false: only `apps`
	pub everything: bool,
	pub apps: Vec<String>,
	pub excluded: Vec<String>,
}

pub struct Shared {
	pub targets: Mutex<Targets>,
	/// where the mixed audio goes (set by the engine while the virtual mic is open)
	#[cfg_attr(not(windows), allow(dead_code))]
	pub out: Arc<Mutex<Option<ringbuf::HeapProd<f32>>>>,
	/// peak of what was captured, dBFS
	pub meter: AtomicU32,
	/// apps being captured right now (for the UI)
	pub capturing: Mutex<Vec<String>>,
	pub error: Mutex<Option<String>>,
	stop: AtomicBool,
}

pub struct PcAudio {
	pub shared: Arc<Shared>,
}

impl PcAudio {
	pub fn new(out: Arc<Mutex<Option<ringbuf::HeapProd<f32>>>>) -> Self {
		let shared = Arc::new(Shared {
			targets: Mutex::new(Targets::default()),
			out,
			meter: AtomicU32::new((-120f32).to_bits()),
			capturing: Mutex::new(Vec::new()),
			error: Mutex::new(None),
			stop: AtomicBool::new(false),
		});
		let s = shared.clone();
		let _ = std::thread::Builder::new().name("orvo-pc-audio".into()).spawn(move || imp::run(s));
		PcAudio { shared }
	}

	pub fn set_targets(&self, t: Targets) {
		*self.shared.targets.lock().unwrap() = t;
	}

	pub fn meter_db(&self) -> f32 {
		f32::from_bits(self.shared.meter.load(Ordering::Relaxed))
	}
}

impl Drop for PcAudio {
	fn drop(&mut self) {
		self.shared.stop.store(true, Ordering::Relaxed);
	}
}

/// Apps with sound right now (playing first), without Orvo Studio itself.
pub fn list_apps() -> Vec<AudioApp> {
	imp::list_apps()
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn pretty_name(exe: &str) -> String {
	let stem = exe.trim_end_matches(".exe").trim_end_matches(".EXE");
	let known = [
		("msedge", "Microsoft Edge"),
		("chrome", "Google Chrome"),
		("firefox", "Firefox"),
		("brave", "Brave"),
		("opera", "Opera"),
		("spotify", "Spotify"),
		("vlc", "VLC"),
		("discord", "Discord"),
		("ms-teams", "Teams"),
		("steam", "Steam"),
		("obs64", "OBS"),
		("javaw", "Minecraft (Java)"),
		("wmplayer", "Media Player"),
		("microsoft.media.player", "Media Player"),
	];
	if let Some((_, n)) = known.iter().find(|(k, _)| stem.eq_ignore_ascii_case(k)) {
		return (*n).to_string();
	}
	let mut c = stem.chars();
	match c.next() {
		Some(f) => f.to_uppercase().chain(c).collect(),
		None => exe.to_string(),
	}
}

#[cfg(not(windows))]
mod imp {
	use super::*;
	pub fn run(shared: Arc<Shared>) {
		*shared.error.lock().unwrap() = Some("PC audio needs Windows".into());
	}
	pub fn list_apps() -> Vec<AudioApp> {
		Vec::new()
	}
}

#[cfg(windows)]
mod imp {
	use super::*;
	use std::collections::{HashMap, HashSet, VecDeque};
	use std::sync::mpsc;
	use std::time::{Duration, Instant};

	use ringbuf::traits::Producer;
	use windows::Win32::Foundation::{CloseHandle, HANDLE};
	use windows::Win32::Media::Audio::*;
	use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
	use windows::Win32::System::Com::{BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
	use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
	use windows::Win32::System::Threading::CreateEventW;
	use windows::Win32::System::Variant::VT_BLOB;
	use windows::core::{HRESULT, IUnknown, Interface, implement};

	const RATE: u32 = 48_000;

	struct Proc {
		parent: u32,
		exe: String,
	}

	/// pid -> (parent, lower-case exe) for every process.
	fn processes() -> HashMap<u32, Proc> {
		let mut out = HashMap::new();
		unsafe {
			let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
			let mut e = PROCESSENTRY32W {
				dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
				..Default::default()
			};
			if Process32FirstW(snap, &mut e).is_ok() {
				loop {
					let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
					let exe = String::from_utf16_lossy(&e.szExeFile[..len]).to_lowercase();
					out.insert(e.th32ProcessID, Proc { parent: e.th32ParentProcessID, exe });
					if Process32NextW(snap, &mut e).is_err() {
						break;
					}
				}
			}
			let _ = CloseHandle(snap);
		}
		out
	}

	/// (pid, playing now) for every app audio session on every active output.
	fn sessions() -> Vec<(u32, bool)> {
		let mut out = Vec::new();
		unsafe {
			let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return out };
			let Ok(devices) = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return out };
			let n = devices.GetCount().unwrap_or(0);
			for i in 0..n {
				let Ok(dev) = devices.Item(i) else { continue };
				let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
				let Ok(list) = mgr.GetSessionEnumerator() else { continue };
				let count = list.GetCount().unwrap_or(0);
				for j in 0..count {
					let Ok(ctl) = list.GetSession(j) else { continue };
					let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
					if ctl2.IsSystemSoundsSession() == HRESULT(0) {
						continue;
					}
					let Ok(pid) = ctl2.GetProcessId() else { continue };
					if pid == 0 {
						continue;
					}
					let active = ctl.GetState().map(|s| s == AudioSessionStateActive).unwrap_or(false);
					out.push((pid, active));
				}
			}
		}
		out
	}

	fn has_ancestor(pid: u32, ancestors: &HashSet<u32>, procs: &HashMap<u32, Proc>) -> bool {
		let mut cur = pid;
		for _ in 0..32 {
			let Some(p) = procs.get(&cur) else { return false };
			if p.parent == 0 || p.parent == cur {
				return false;
			}
			if ancestors.contains(&p.parent) {
				return true;
			}
			cur = p.parent;
		}
		false
	}

	pub fn list_apps() -> Vec<AudioApp> {
		unsafe {
			let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
		}
		let procs = processes();
		let me = std::process::id();
		let mine: HashSet<u32> = [me].into();
		let mut apps: HashMap<String, bool> = HashMap::new();
		for (pid, active) in sessions() {
			if pid == me || has_ancestor(pid, &mine, &procs) {
				continue;
			}
			let Some(p) = procs.get(&pid) else { continue };
			*apps.entry(p.exe.clone()).or_default() |= active;
		}
		let mut v: Vec<AudioApp> = apps
			.into_iter()
			.map(|(exe, active)| AudioApp {
				name: pretty_name(&exe),
				exe,
				active,
			})
			.collect();
		v.sort_by(|a, b| b.active.cmp(&a.active).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
		v
	}

	/// Which processes to capture now. A process whose parent is already captured is skipped
	/// (its tree is included with the parent's), so nothing is heard twice.
	fn wanted(t: &Targets) -> HashMap<u32, String> {
		let procs = processes();
		let me = std::process::id();
		let mine: HashSet<u32> = [me].into();
		let excluded: HashSet<String> = t.excluded.iter().map(|s| s.to_lowercase()).collect();
		let chosen: HashSet<String> = t.apps.iter().map(|s| s.to_lowercase()).collect();
		let mut pick: HashMap<u32, String> = HashMap::new();
		for (pid, _) in sessions() {
			if pid == me || has_ancestor(pid, &mine, &procs) {
				continue;
			}
			let Some(p) = procs.get(&pid) else { continue };
			let take = if t.everything { !excluded.contains(&p.exe) } else { chosen.contains(&p.exe) };
			if take {
				pick.insert(pid, p.exe.clone());
			}
		}
		let ids: HashSet<u32> = pick.keys().copied().collect();
		pick.retain(|pid, _| !has_ancestor(*pid, &ids, &procs));
		pick
	}

	#[implement(IActivateAudioInterfaceCompletionHandler)]
	struct Done(Mutex<Option<mpsc::Sender<windows::core::Result<IAudioClient>>>>);

	impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
		fn ActivateCompleted(&self, op: windows::core::Ref<'_, IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
			let res = (|| unsafe {
				let op = op.ok()?;
				let mut hr = HRESULT(0);
				let mut unk: Option<IUnknown> = None;
				op.GetActivateResult(&mut hr, &mut unk)?;
				hr.ok()?;
				unk.ok_or_else(|| windows::core::Error::from(HRESULT(-2147467259)))?.cast::<IAudioClient>()
			})();
			if let Some(tx) = self.0.lock().unwrap().take() {
				let _ = tx.send(res);
			}
			Ok(())
		}
	}

	/// One app being captured.
	struct Capture {
		exe: String,
		client: IAudioClient,
		cap: IAudioCaptureClient,
		_event: HANDLE,
		queue: VecDeque<f32>,
		last: Instant,
	}

	impl Drop for Capture {
		fn drop(&mut self) {
			unsafe {
				let _ = self.client.Stop();
				let _ = CloseHandle(self._event);
			}
		}
	}

	fn open(pid: u32, exe: &str) -> windows::core::Result<Capture> {
		unsafe {
			let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
				ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
				Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
					ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
						TargetProcessId: pid,
						ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
					},
				},
			};
			let mut pv = PROPVARIANT::default();
			{
				let inner = &mut *pv.Anonymous.Anonymous;
				inner.vt = VT_BLOB;
				inner.Anonymous.blob = BLOB {
					cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
					pBlobData: &mut params as *mut _ as *mut u8,
				};
			}
			let (tx, rx) = mpsc::channel();
			let handler: IActivateAudioInterfaceCompletionHandler = Done(Mutex::new(Some(tx))).into();
			let _op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&pv), &handler)?;
			let client = rx.recv_timeout(Duration::from_secs(3)).map_err(|_| windows::core::Error::from(HRESULT(-2147467259)))??;

			// 48 kHz stereo float; Windows converts from whatever the app plays
			let fmt = WAVEFORMATEX {
				wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
				nChannels: 2,
				nSamplesPerSec: RATE,
				nAvgBytesPerSec: RATE * 8,
				nBlockAlign: 8,
				wBitsPerSample: 32,
				cbSize: 0,
			};
			client.Initialize(
				AUDCLNT_SHAREMODE_SHARED,
				AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
				2_000_000, // 200 ms buffer
				0,
				&fmt,
				None,
			)?;
			let event = CreateEventW(None, false, false, None)?;
			client.SetEventHandle(event)?;
			let cap = client.GetService::<IAudioCaptureClient>()?;
			client.Start()?;
			Ok(Capture {
				exe: exe.to_string(),
				client,
				cap,
				_event: event,
				queue: VecDeque::new(),
				last: Instant::now(),
			})
		}
	}

	/// Pulls everything waiting from one capture into its queue.
	fn drain(c: &mut Capture) -> windows::core::Result<()> {
		unsafe {
			loop {
				let n = c.cap.GetNextPacketSize()?;
				if n == 0 {
					return Ok(());
				}
				let mut data = std::ptr::null_mut();
				let mut frames = 0u32;
				let mut flags = 0u32;
				c.cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
				let len = frames as usize * 2;
				if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
					c.queue.extend(std::iter::repeat_n(0.0, len));
				} else {
					let s = std::slice::from_raw_parts(data as *const f32, len);
					c.queue.extend(s.iter().copied());
				}
				c.cap.ReleaseBuffer(frames)?;
				c.last = Instant::now();
				// never hold more than half a second per app
				if c.queue.len() > RATE as usize {
					let extra = c.queue.len() - RATE as usize / 2;
					c.queue.drain(..extra);
				}
			}
		}
	}

	pub fn run(shared: Arc<Shared>) {
		unsafe {
			let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
		}
		let mut caps: HashMap<u32, Capture> = HashMap::new();
		let mut failed: HashMap<u32, Instant> = HashMap::new();
		let mut last_scan = Instant::now() - Duration::from_secs(10);
		let mut last_targets = Targets::default();
		let mut mix: Vec<f32> = Vec::new();
		let mut peak_decay = -120f32;

		while !shared.stop.load(Ordering::Relaxed) {
			let t = shared.targets.lock().unwrap().clone();
			let feeding = t.on && shared.out.lock().map(|o| o.is_some()).unwrap_or(false);
			if !feeding {
				if !caps.is_empty() {
					caps.clear();
					shared.capturing.lock().unwrap().clear();
				}
				shared.meter.store((-120f32).to_bits(), Ordering::Relaxed);
				last_targets = Targets::default();
				std::thread::sleep(Duration::from_millis(100));
				continue;
			}

			// rescan apps every second, or at once when the choice changed
			if t != last_targets || last_scan.elapsed() > Duration::from_secs(1) {
				let want = wanted(&t);
				caps.retain(|pid, _| want.contains_key(pid));
				failed.retain(|_, at| at.elapsed() < Duration::from_secs(10));
				for (pid, exe) in &want {
					if caps.contains_key(pid) || failed.contains_key(pid) {
						continue;
					}
					match open(*pid, exe) {
						Ok(c) => {
							caps.insert(*pid, c);
						}
						Err(e) => {
							log::warn!("pc audio: can't capture {exe} ({pid}): {e}");
							failed.insert(*pid, Instant::now());
						}
					}
				}
				let mut names: Vec<String> = caps.values().map(|c| c.exe.clone()).collect();
				names.sort();
				names.dedup();
				*shared.capturing.lock().unwrap() = names;
				*shared.error.lock().unwrap() = None;
				last_targets = t.clone();
				last_scan = Instant::now();
			}

			let mut dead = Vec::new();
			for (pid, c) in caps.iter_mut() {
				if drain(c).is_err() {
					dead.push(*pid); // the app closed
				}
			}
			for pid in dead {
				caps.remove(&pid);
			}

			// mix: as many frames as every app that is sending has ready
			let fresh = |c: &Capture| c.last.elapsed() < Duration::from_millis(60);
			let n = caps.values().filter(|c| fresh(c)).map(|c| c.queue.len()).min().unwrap_or(0) & !1;
			if n > 0 {
				mix.clear();
				mix.resize(n, 0.0);
				for c in caps.values_mut() {
					if fresh(c) {
						for (m, s) in mix.iter_mut().zip(c.queue.drain(..n)) {
							*m += s;
						}
					} else {
						c.queue.clear();
					}
				}
				let peak = mix.iter().fold(0f32, |p, s| p.max(s.abs()));
				let db = 20.0 * peak.max(1e-6).log10();
				peak_decay = db.max(peak_decay - 1.5);
				shared.meter.store(peak_decay.to_bits(), Ordering::Relaxed);
				if let Ok(mut out) = shared.out.lock()
					&& let Some(prod) = out.as_mut()
				{
					prod.push_slice(&mix);
				}
			} else if caps.values().all(|c| !fresh(c)) {
				peak_decay = (peak_decay - 1.5).max(-120.0);
				shared.meter.store(peak_decay.to_bits(), Ordering::Relaxed);
			}
			std::thread::sleep(Duration::from_millis(5));
		}
	}
}
