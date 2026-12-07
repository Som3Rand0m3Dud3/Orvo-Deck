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
pub const DEFAULT_EXCLUDED: &[&str] = &[
	"discord.exe",
	"discordptb.exe",
	"discordcanary.exe",
	"ms-teams.exe",
	"teams.exe",
	"zoom.exe",
	"slack.exe",
	"skype.exe",
	"whatsapp.exe",
	// Linux names (Windows names also match there, without ".exe")
	"vesktop",
	"webcord",
	"teams-for-linux",
	"skypeforlinux",
	"signal-desktop",
	"element-desktop",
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
	#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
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

#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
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

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
	use super::*;
	pub fn run(shared: Arc<Shared>) {
		*shared.error.lock().unwrap() = Some("PC audio needs Windows or Linux".into());
	}
	pub fn list_apps() -> Vec<AudioApp> {
		Vec::new()
	}
}

/// Linux (PipeWire): each chosen app's output is linked, as well as to your speakers, into a sink of
/// Orvo's own ("Orvo PC audio"); PipeWire mixes the apps there. Orvo records that mix through a
/// source made from it and sends it on to the virtual mic. Apps that start later are linked within
/// half a second. Uses pw-dump / pw-link (PipeWire's own tools) and pactl.
#[cfg(target_os = "linux")]
mod imp {
	use super::*;
	use std::collections::{HashMap, HashSet};
	use std::process::Command;
	use std::time::{Duration, Instant};

	use alsa::pcm::{Access, Format, HwParams, PCM};
	use alsa::{Direction, ValueOr};
	use ringbuf::traits::Producer;

	const SINK: &str = "orvo_pc_audio";
	const SRC: &str = "orvo_pc_audio_src";
	const RATE: u32 = 48_000;
	const PERIOD: usize = 480;

	fn key(s: &str) -> String {
		let base = s.rsplit('/').next().unwrap_or(s).trim().to_lowercase();
		base.trim_end_matches(".exe").to_string()
	}

	fn run_cmd(cmd: &str, args: &[&str]) -> Option<String> {
		let out = Command::new(cmd).args(args).env("LC_ALL", "C").output().ok()?;
		out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
	}

	struct App {
		node: u32,
		key: String,
		name: String,
		active: bool,
	}

	#[derive(Default)]
	struct Graph {
		apps: Vec<App>,
		/// node -> its output ports (id, channel)
		outs: HashMap<u32, Vec<(u32, String)>>,
		/// our sink's input ports (id, channel)
		sink_ins: Vec<(u32, String)>,
		/// links into our sink: (link id, output node, output port, input port)
		links: Vec<(u32, u32, u32, u32)>,
	}

	fn graph() -> Option<Graph> {
		let dump: Vec<serde_json::Value> = serde_json::from_str(&run_cmd("pw-dump", &[])?).ok()?;
		let me = std::process::id().to_string();
		let mut g = Graph::default();
		let mut sink_node = None;
		let mut nodes: HashMap<u32, serde_json::Value> = HashMap::new();
		for o in &dump {
			let ty = o["type"].as_str().unwrap_or("");
			let id = o["id"].as_u64().unwrap_or(0) as u32;
			let props = &o["info"]["props"];
			if ty.ends_with(":Node") {
				if props["node.name"].as_str() == Some(SINK) {
					sink_node = Some(id);
				}
				nodes.insert(id, o.clone());
			}
		}
		for (id, o) in &nodes {
			let p = &o["info"]["props"];
			if p["media.class"].as_str() != Some("Stream/Output/Audio") {
				continue;
			}
			let pid = p["application.process.id"].as_str().map(String::from).or_else(|| p["application.process.id"].as_u64().map(|x| x.to_string()));
			let node_name = p["node.name"].as_str().unwrap_or("");
			if pid.as_deref() == Some(me.as_str()) || node_name.starts_with("orvo") {
				continue;
			}
			let raw = ["application.process.binary", "application.name", "node.name"].iter().find_map(|k| p[*k].as_str()).unwrap_or("");
			if raw.is_empty() {
				continue;
			}
			let k = key(raw);
			if k.contains("orvo") {
				continue;
			}
			let name = p["application.name"].as_str().map(String::from).unwrap_or_else(|| pretty_name(&k));
			g.apps.push(App { node: *id, key: k, name, active: o["info"]["state"].as_str() == Some("running") });
		}
		for o in &dump {
			let ty = o["type"].as_str().unwrap_or("");
			let id = o["id"].as_u64().unwrap_or(0) as u32;
			if ty.ends_with(":Port") {
				let p = &o["info"]["props"];
				let node = p["node.id"].as_u64().unwrap_or(0) as u32;
				let ch = p["audio.channel"].as_str().unwrap_or("MONO").to_string();
				let dir = o["info"]["direction"].as_str().or(p["port.direction"].as_str()).unwrap_or("");
				if Some(node) == sink_node && dir.starts_with("in") {
					g.sink_ins.push((id, ch));
				} else if dir.starts_with("out") && !p["port.monitor"].as_bool().unwrap_or(false) && p["port.monitor"].as_str() != Some("true") {
					g.outs.entry(node).or_default().push((id, ch));
				}
			} else if ty.ends_with(":Link") {
				let i = &o["info"];
				let in_node = i["input-node-id"].as_u64().unwrap_or(0) as u32;
				if Some(in_node) == sink_node {
					g.links.push((id, i["output-node-id"].as_u64().unwrap_or(0) as u32, i["output-port-id"].as_u64().unwrap_or(0) as u32, i["input-port-id"].as_u64().unwrap_or(0) as u32));
				}
			}
		}
		Some(g)
	}

	#[cfg(test)]
	pub fn graph_links() -> usize {
		graph().map(|g| g.links.len()).unwrap_or(0)
	}

	pub fn list_apps() -> Vec<AudioApp> {
		let Some(g) = graph() else { return Vec::new() };
		let mut seen: HashMap<String, AudioApp> = HashMap::new();
		for a in g.apps {
			let e = seen.entry(a.key.clone()).or_insert(AudioApp { exe: a.key.clone(), name: a.name.clone(), active: false });
			e.active |= a.active;
		}
		let mut v: Vec<AudioApp> = seen.into_values().collect();
		v.sort_by(|a, b| b.active.cmp(&a.active).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
		v
	}

	/// The sink the apps are linked into and the source Orvo records the mix from.
	fn ensure_nodes() -> anyhow::Result<()> {
		let short = run_cmd("pactl", &["list", "short", "sources"]).ok_or_else(|| anyhow::anyhow!("pactl isn't there: install pipewire-pulse"))?;
		if short.lines().any(|l| l.split_whitespace().nth(1) == Some(SRC)) {
			return Ok(());
		}
		let ok = |args: &[&str]| run_cmd("pactl", args).ok_or_else(|| anyhow::anyhow!("pactl {} failed", args.join(" ")));
		ok(&["load-module", "module-null-sink", &format!("sink_name={SINK}"), "channel_map=front-left,front-right", "sink_properties=\"device.description='Orvo PC audio (Orvo Studio)'\""])?;
		ok(&[
			"load-module",
			"module-remap-source",
			&format!("master={SINK}.monitor"),
			&format!("source_name={SRC}"),
			"channel_map=front-left,front-right",
			"source_properties=\"device.description='Orvo PC audio mix (Orvo Studio)'\"",
		])?;
		Ok(())
	}

	fn wanted(t: &Targets, k: &str) -> bool {
		let in_list = |l: &Vec<String>| l.iter().any(|x| key(x) == k);
		if t.everything { !in_list(&t.excluded) } else { in_list(&t.apps) }
	}

	/// Links the wanted apps into our sink and unlinks the rest. Returns the names captured.
	fn sync_links(g: &Graph, t: &Targets) -> Vec<String> {
		let mut names = Vec::new();
		let mut keep: HashSet<(u32, u32)> = HashSet::new();
		let target_in = |ch: &str| -> Vec<u32> {
			let pick = |want: &str| g.sink_ins.iter().filter(|(_, c)| c == want).map(|(id, _)| *id).collect::<Vec<_>>();
			match ch {
				"FL" | "FR" => pick(ch),
				"MONO" => g.sink_ins.iter().map(|(id, _)| *id).collect(),
				_ => pick(if ch.ends_with('R') { "FR" } else { "FL" }),
			}
		};
		for a in g.apps.iter().filter(|a| t.on && wanted(t, &a.key)) {
			if !names.contains(&a.name) {
				names.push(a.name.clone());
			}
			for (port, ch) in g.outs.get(&a.node).into_iter().flatten() {
				for inp in target_in(ch) {
					keep.insert((*port, inp));
					if !g.links.iter().any(|l| l.2 == *port && l.3 == inp) {
						let _ = run_cmd("pw-link", &[&port.to_string(), &inp.to_string()]);
					}
				}
			}
		}
		for (link, _, out_port, in_port) in &g.links {
			if !keep.contains(&(*out_port, *in_port)) {
				let _ = run_cmd("pw-link", &["-d", &link.to_string()]);
			}
		}
		names
	}

	/// Records the mix and hands it to the virtual mic; returns when told to stop or the stream breaks.
	fn record(shared: &Arc<Shared>, stop: &AtomicBool) -> anyhow::Result<()> {
		let pcm = PCM::new(&format!("pipewire:NODE={SRC}"), Direction::Capture, false)?;
		{
			let hw = HwParams::any(&pcm)?;
			hw.set_access(Access::RWInterleaved)?;
			hw.set_format(Format::FloatLE)?;
			hw.set_channels(2)?;
			hw.set_rate(RATE, ValueOr::Nearest)?;
			hw.set_period_size_near(PERIOD as alsa::pcm::Frames, ValueOr::Nearest)?;
			hw.set_buffer_size_near((PERIOD * 4) as alsa::pcm::Frames)?;
			pcm.hw_params(&hw)?;
		}
		let io = pcm.io_f32()?;
		pcm.start()?;
		let mut buf = vec![0f32; PERIOD * 2];
		while !stop.load(Ordering::Relaxed) && !shared.stop.load(Ordering::Relaxed) && shared.targets.lock().unwrap().on {
			match io.readi(&mut buf) {
				Ok(n) => {
					let data = &buf[..n * 2];
					let peak = data.iter().fold(0f32, |a, s| a.max(s.abs()));
					let db = if peak > 0.0 { 20.0 * peak.log10() } else { -120.0 };
					shared.meter.store(db.max(-120.0).to_bits(), Ordering::Relaxed);
					if let Some(prod) = shared.out.lock().unwrap().as_mut() {
						prod.push_slice(data);
					}
				}
				Err(e) => {
					pcm.try_recover(e, true)?;
					let _ = pcm.start();
				}
			}
		}
		Ok(())
	}

	pub fn run(shared: Arc<Shared>) {
		let stop_rec = Arc::new(AtomicBool::new(false));
		let mut recorder: Option<std::thread::JoinHandle<()>> = None;
		let mut last_err = Instant::now() - Duration::from_secs(60);
		while !shared.stop.load(Ordering::Relaxed) {
			let t = shared.targets.lock().unwrap().clone();
			if !t.on {
				if let Some(g) = graph() {
					sync_links(&g, &t); // unlink everything
				}
				if let Some(h) = recorder.take() {
					stop_rec.store(true, Ordering::Relaxed);
					let _ = h.join();
				}
				shared.capturing.lock().unwrap().clear();
				shared.meter.store((-120f32).to_bits(), Ordering::Relaxed);
				std::thread::sleep(Duration::from_millis(500));
				continue;
			}
			if let Err(e) = ensure_nodes() {
				if last_err.elapsed() > Duration::from_secs(30) {
					log::warn!("pc audio: {e:#}");
					last_err = Instant::now();
				}
				*shared.error.lock().unwrap() = Some(format!("{e}"));
				std::thread::sleep(Duration::from_secs(2));
				continue;
			}
			if recorder.as_ref().map(|h| h.is_finished()).unwrap_or(true) {
				stop_rec.store(false, Ordering::Relaxed);
				let (s, st) = (shared.clone(), stop_rec.clone());
				recorder = std::thread::Builder::new()
					.name("orvo-pc-record".into())
					.spawn(move || {
						if let Err(e) = record(&s, &st) {
							log::warn!("pc audio: recording stopped: {e:#}");
							*s.error.lock().unwrap() = Some(format!("Couldn't record PC audio: {e}"));
						}
					})
					.ok();
			}
			match graph() {
				Some(g) => {
					*shared.capturing.lock().unwrap() = sync_links(&g, &t);
					*shared.error.lock().unwrap() = None;
				}
				None => *shared.error.lock().unwrap() = Some("pw-dump isn't there: install pipewire".into()),
			}
			std::thread::sleep(Duration::from_millis(500));
		}
		if let Some(g) = graph() {
			sync_links(&g, &Targets::default());
		}
		stop_rec.store(true, Ordering::Relaxed);
		if let Some(h) = recorder.take() {
			let _ = h.join();
		}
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

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
	use super::*;
	use ringbuf::HeapRb;
	use ringbuf::traits::{Consumer, Split};

	/// Plays a tone with pw-play (the "app") and checks it arrives in the PC-audio queue.
	/// Needs a running PipeWire (with pipewire-pulse and pipewire-alsa) and pw-play.
	#[test]
	#[ignore]
	fn app_sound_reaches_the_queue() {
		let (prod, mut cons) = HeapRb::<f32>::new(48_000 * 4).split();
		let out = Arc::new(Mutex::new(Some(prod)));
		let pc = PcAudio::new(out.clone());
		let mut app = std::process::Command::new("pw-play").arg("/tmp/sine.wav").spawn().expect("pw-play");
		std::thread::sleep(std::time::Duration::from_millis(500));
		println!("apps {:?}", list_apps());
		pc.set_targets(Targets { on: true, everything: true, apps: vec![], excluded: DEFAULT_EXCLUDED.iter().map(|s| s.to_string()).collect() });
		std::thread::sleep(std::time::Duration::from_millis(2000));
		let mut buf = vec![0f32; 48_000 * 4];
		let n = cons.pop_slice(&mut buf);
		let peak = buf[..n].iter().fold(0f32, |a, s| a.max(s.abs()));
		println!("capturing {:?}, {n} samples, peak {peak}, meter {} dB, error {:?}", pc.shared.capturing.lock().unwrap(), pc.meter_db(), pc.shared.error.lock().unwrap());
		pc.set_targets(Targets::default());
		std::thread::sleep(std::time::Duration::from_millis(1200));
		let left = imp::graph_links();
		let _ = app.kill();
		// the app's level is whatever its volume is (PipeWire remembers it per app), so just "clearly not silence"
		assert!(peak > 0.001, "no app sound arrived (peak {peak})");
		assert_eq!(left, 0, "links into the PC-audio sink were left after turning it off");
	}
}
