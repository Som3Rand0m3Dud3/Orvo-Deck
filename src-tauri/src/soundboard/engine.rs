//! Real-time part of the soundboard: one thread owns the audio streams.
//!
//! - Virtual mic output (VB-Cable's "CABLE Input"): your mic + the soundboard.
//! - Monitor output (your headphones): the soundboard only, so you hear what you play.
//!
//! Sounds are decoded once into 48 kHz stereo f32 and shared between both outputs.
//! Each output resamples on the fly (linear), so devices may run at any rate.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

#[cfg(not(target_os = "linux"))]
use cpal::SizedSample;
#[cfg(not(target_os = "linux"))]
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample};
use ringbuf::HeapRb;
use ringbuf::traits::{Consumer, Observer, Producer, Split};

use super::effects::{Chain, EffectSpec};
use super::fx::{FRAME, MicFx, Processor};

pub const CLIP_RATE: u32 = 48_000;

/// Interleaved stereo samples at CLIP_RATE.
pub type Clip = Arc<Vec<f32>>;

/// Which part of a clip plays (frames at CLIP_RATE) and how long its fade-out is.
#[derive(Clone, Copy)]
pub struct Span {
	pub start: usize,
	pub end: usize,
	pub fade: usize,
}

#[derive(Clone)]
pub enum VoiceCmd {
	Play {
		key: String,
		clip: Clip,
		gain: f32,
		looped: bool,
		span: Span,
		monitor_only: bool,
	},
	Stop(String),
	StopAll,
}

/// Levels that change without restarting the streams.
#[derive(Default)]
pub struct Levels {
	pub mic_on: AtomicBool,
	/// Hear your own (processed) voice in your headphones, for tuning.
	pub listen_self: AtomicBool,
	pub meter_level: AtomicU32,
	pub meter_out: AtomicU32,
	pub meter_gate: AtomicBool,
	pub meter_voice: AtomicU32,
	pub mic_gain: AtomicU32,
	pub sound_gain: AtomicU32,
	pub monitor_on: AtomicBool,
	pub monitor_gain: AtomicU32,
	/// Main soundboard volume: multiplies both what others hear and what you hear.
	pub master_gain: AtomicU32,
	/// The virtual mic's own fader (the whole mix) and mutes.
	pub out_gain: AtomicU32,
	pub sound_mute: AtomicBool,
	pub out_mute: AtomicBool,
	/// Effects on the voice, the soundboard and the output; bump `chains_ver` after changing.
	pub chains: Mutex<Chains>,
	pub chains_ver: std::sync::atomic::AtomicU64,
	/// Mixer meters (peak dBFS).
	pub meter_sound: AtomicU32,
	pub meter_mix: AtomicU32,
	/// PC audio (other apps) into the virtual mic: on/off, fader, and the queue it arrives in.
	pub pc_on: AtomicBool,
	pub pc_gain: AtomicU32,
	pub pc_in: Arc<Mutex<Option<StereoProd>>>,
}

#[derive(Clone, Default)]
pub struct Chains {
	pub voice: Vec<EffectSpec>,
	pub sound: Vec<EffectSpec>,
	pub out: Vec<EffectSpec>,
}

fn load(a: &AtomicU32) -> f32 {
	f32::from_bits(a.load(Ordering::Relaxed))
}
pub fn store(a: &AtomicU32, v: f32) {
	a.store(v.to_bits(), Ordering::Relaxed);
}

/// Which devices to open. `None` means the Windows default.
#[derive(Clone, Default, PartialEq)]
pub struct Routing {
	pub mic: Option<String>,
	pub monitor: Option<String>,
}

#[derive(Clone, Default, serde::Serialize)]
pub struct EngineStatus {
	pub running: bool,
	pub cable: bool,
	pub cable_name: Option<String>,
	pub mic_name: Option<String>,
	pub monitor_name: Option<String>,
	pub error: Option<String>,
}

enum Ctl {
	Start(Routing),
	Stop,
}

pub struct Engine {
	ctl: Sender<Ctl>,
	/// Voice cleanup settings, read by the mic thread every 10 ms.
	pub fx: Arc<Mutex<MicFx>>,
	voices: Arc<Mutex<Vec<Sender<VoiceCmd>>>>,
	pub levels: Arc<Levels>,
	pub status: Arc<Mutex<EngineStatus>>,
	/// key -> number of outputs still playing it (for the UI)
	pub playing: Arc<Mutex<HashMap<String, usize>>>,
	/// captures other apps' sound for the virtual mic
	pub pc: super::pcaudio::PcAudio,
}

/// An open audio stream: the sound server's on Linux, the audio library's elsewhere.
#[cfg(target_os = "linux")]
type OsStream = super::linux_audio::Stream;
#[cfg(not(target_os = "linux"))]
type OsStream = cpal::Stream;

/// The name other apps see for the virtual mic.
#[cfg(target_os = "linux")]
pub const VIRTUAL_MIC_LABEL: &str = super::linux_audio::MIC_LABEL;
#[cfg(not(target_os = "linux"))]
pub const VIRTUAL_MIC_LABEL: &str = "CABLE Output";

#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn is_cable_input(name: &str) -> bool {
	let n = name.to_lowercase();
	n.contains("cable input") || n.starts_with("cable in ")
}
pub fn is_cable(name: &str) -> bool {
	let n = name.to_lowercase();
	n.contains("cable input") || n.contains("cable output") || n.contains("vb-audio")
}

/// Whether the virtual mic can be used: VB-Cable is installed (Windows), or there is a
/// sound server to create the Orvo Mic on (Linux).
#[cfg(not(target_os = "linux"))]
pub fn virtual_mic_available(outputs: &[String]) -> bool {
	outputs.iter().any(|n| is_cable_input(n))
}
#[cfg(target_os = "linux")]
pub fn virtual_mic_available(_outputs: &[String]) -> bool {
	super::linux_audio::Server::shared().is_ok()
}

/// The mics and outputs the user can pick, as (inputs, outputs).
#[cfg(target_os = "linux")]
pub fn device_names() -> (Vec<String>, Vec<String>) {
	match super::linux_audio::Server::shared().and_then(|s| s.devices()) {
		Ok((inputs, outputs)) => (inputs.into_iter().map(|d| d.label).collect(), outputs.into_iter().map(|d| d.label).collect()),
		Err(e) => {
			log::warn!("soundboard: could not list audio devices: {e:#}");
			(Vec::new(), Vec::new())
		}
	}
}

/// Removes what the soundboard added to the system's audio (the Orvo Mic on Linux).
pub fn cleanup() {
	#[cfg(target_os = "linux")]
	if let Ok(server) = super::linux_audio::Server::shared() {
		server.remove_virtual_mic();
	}
}

#[cfg(not(target_os = "linux"))]
pub fn device_names() -> (Vec<String>, Vec<String>) {
	let host = cpal::default_host();
	#[allow(deprecated)]
	let inputs = host.input_devices().map(|d| d.filter_map(|d| d.name().ok()).collect()).unwrap_or_default();
	#[allow(deprecated)]
	let outputs = host.output_devices().map(|d| d.filter_map(|d| d.name().ok()).collect()).unwrap_or_default();
	(inputs, outputs)
}

impl Engine {
	pub fn new() -> Self {
		let (ctl, rx) = channel::<Ctl>();
		let levels = Arc::new(Levels::default());
		let status = Arc::new(Mutex::new(EngineStatus::default()));
		let voices = Arc::new(Mutex::new(Vec::new()));
		let playing = Arc::new(Mutex::new(HashMap::new()));
		let fx = Arc::new(Mutex::new(MicFx::default()));
		{
			let (levels, status, voices, playing, fx) = (levels.clone(), status.clone(), voices.clone(), playing.clone(), fx.clone());
			std::thread::Builder::new()
				.name("orvo-soundboard".into())
				.spawn(move || audio_thread(rx, levels, status, voices, playing, fx))
				.expect("soundboard thread");
		}
		let pc = super::pcaudio::PcAudio::new(levels.pc_in.clone());
		Engine {
			pc,
			ctl,
			fx,
			voices,
			levels,
			status,
			playing,
		}
	}

	pub fn start(&self, routing: Routing) {
		let _ = self.ctl.send(Ctl::Start(routing));
	}
	pub fn stop(&self) {
		let _ = self.ctl.send(Ctl::Stop);
	}
	pub fn send(&self, cmd: VoiceCmd) {
		if let VoiceCmd::Play { key, .. } = &cmd {
			let outputs = self.voices.lock().unwrap().len();
			if outputs > 0 {
				*self.playing.lock().unwrap().entry(key.clone()).or_default() += outputs;
			}
		}
		for tx in self.voices.lock().unwrap().iter() {
			let _ = tx.send(cmd.clone());
		}
	}
}

fn audio_thread(
	rx: Receiver<Ctl>,
	levels: Arc<Levels>,
	status: Arc<Mutex<EngineStatus>>,
	voices: Arc<Mutex<Vec<Sender<VoiceCmd>>>>,
	playing: Arc<Mutex<HashMap<String, usize>>>,
	fx: Arc<Mutex<MicFx>>,
) {
	let mut streams: Vec<OsStream> = Vec::new();
	while let Ok(ctl) = rx.recv() {
		// Always tear down first: device changes rebuild everything.
		streams.clear();
		*levels.pc_in.lock().unwrap() = None;
		voices.lock().unwrap().clear();
		playing.lock().unwrap().clear();
		match ctl {
			Ctl::Stop => {
				*status.lock().unwrap() = EngineStatus::default();
				// the Orvo Mic only exists while the soundboard is on
				cleanup();
			}
			Ctl::Start(routing) => {
				let mut st = EngineStatus::default();
				match open_all(&routing, &levels, &voices, &playing, &fx, &mut st) {
					Ok(s) => {
						streams = s;
						st.running = !streams.is_empty();
					}
					Err(e) => st.error = Some(e.to_string()),
				}
				*status.lock().unwrap() = st;
			}
		}
	}
	// the engine is gone: close everything and leave the system's audio as it was found
	drop(streams);
	cleanup();
}

#[cfg(not(target_os = "linux"))]
#[allow(deprecated)]
fn find(devices: impl Iterator<Item = cpal::Device>, pred: impl Fn(&str) -> bool) -> Option<cpal::Device> {
	devices.into_iter().find(|d| d.name().map(|n| pred(&n)).unwrap_or(false))
}

/// Linux: everything goes through the sound server. The mic and the Orvo Mic are always opened
/// by name, never as "the default", so that choosing the Orvo Mic as the system's default mic
/// can never feed it back into itself.
#[cfg(target_os = "linux")]
fn open_all(
	routing: &Routing,
	levels: &Arc<Levels>,
	voices: &Arc<Mutex<Vec<Sender<VoiceCmd>>>>,
	playing: &Arc<Mutex<HashMap<String, usize>>>,
	fx: &Arc<Mutex<MicFx>>,
	st: &mut EngineStatus,
) -> anyhow::Result<Vec<OsStream>> {
	use super::linux_audio::{self as la, Dev, Server};

	let server = Server::shared()?;
	let (inputs, outputs) = server.devices()?;
	let (default_mic, default_out) = server.defaults();
	// the user's choice, else the system default if it is a real device, else the first real one
	let pick = |list: &[Dev], chosen: &Option<String>, default: &Option<String>| -> Option<Dev> {
		chosen
			.as_ref()
			.and_then(|label| list.iter().find(|d| &d.label == label))
			.or_else(|| default.as_ref().and_then(|name| list.iter().find(|d| &d.name == name)))
			.or_else(|| list.first())
			.cloned()
	};
	let mut streams = Vec::new();

	// Virtual mic (the Orvo Mic): mic + sounds.
	let mut monitor_mic = None;
	match server.ensure_virtual_mic() {
		Ok(()) => {
			st.cable = true;
			st.cable_name = Some(la::MIC_LABEL.to_owned());
			let mic_ring = match pick(&inputs, &routing.mic, &default_mic) {
				Some(mic) => {
					st.mic_name = Some(mic.label.clone());
					// Half a second of headroom; the readers keep the delay short.
					let (prod, cons) = HeapRb::<f32>::new(MIC_RATE as usize / 2).split();
					let (listen_prod, listen_cons) = HeapRb::<f32>::new(MIC_RATE as usize / 2).split();
					let mut chain = VoiceChain::new(la::RATE, fx.clone(), levels.clone(), prod, listen_prod);
					match server.open_input(Some(&mic.name), 1, "Your voice", move |data| {
						for &s in data {
							chain.push(s);
						}
					}) {
						Ok(stream) => {
							streams.push(stream);
							monitor_mic = Some((listen_cons, MIC_RATE));
							Some((cons, MIC_RATE))
						}
						Err(e) => {
							log::warn!("soundboard: mic failed: {e:#}");
							st.error = Some(format!("Couldn't open your mic: {e}"));
							None
						}
					}
				}
				None => None,
			};
			let (pc_prod, pc_cons) = HeapRb::<f32>::new(PC_RATE as usize).split();
			*levels.pc_in.lock().unwrap() = Some(pc_prod);
			let (tx, rx) = channel();
			let mut mixer = Mixer::new(la::RATE, 2, rx, mic_ring, levels.clone(), true, playing.clone());
			mixer.pc = Some(StereoReader::new(pc_cons, PC_RATE, la::RATE));
			let stream = server.open_output(Some(la::SINK_NAME), 2, "Voice and sounds for the Orvo Mic", move |data| mixer.fill(data))?;
			streams.push(stream);
			voices.lock().unwrap().push(tx);
		}
		Err(e) => {
			log::warn!("soundboard: no virtual mic: {e:#}");
			st.error = Some(format!("Couldn't create the Orvo Mic: {e}"));
		}
	}

	// Your headphones: sounds only. Without a chosen device this follows the system's default
	// output, unless that default is Orvo's own feed.
	let chosen = routing.monitor.as_ref().and_then(|label| outputs.iter().find(|d| &d.label == label)).cloned();
	let default_is_real = default_out.as_ref().map(|name| outputs.iter().any(|d| &d.name == name)).unwrap_or(false);
	let target = match &chosen {
		Some(dev) => Some(dev.clone()),
		None if default_is_real => None,
		None => outputs.first().cloned(),
	};
	if chosen.is_some() || default_is_real || target.is_some() {
		st.monitor_name = match &target {
			Some(dev) => Some(dev.label.clone()),
			None => pick(&outputs, &None, &default_out).map(|d| d.label),
		};
		let (tx, rx) = channel();
		let mut mixer = Mixer::new(la::RATE, 2, rx, monitor_mic, levels.clone(), false, playing.clone());
		match server.open_output(target.as_ref().map(|d| d.name.as_str()), 2, "Sounds", move |data| mixer.fill(data)) {
			Ok(stream) => {
				streams.push(stream);
				voices.lock().unwrap().push(tx);
			}
			Err(e) => log::warn!("soundboard: headphones failed: {e:#}"),
		}
	}
	Ok(streams)
}

#[cfg(not(target_os = "linux"))]
#[allow(deprecated)]
fn open_all(
	routing: &Routing,
	levels: &Arc<Levels>,
	voices: &Arc<Mutex<Vec<Sender<VoiceCmd>>>>,
	playing: &Arc<Mutex<HashMap<String, usize>>>,
	fx: &Arc<Mutex<MicFx>>,
	st: &mut EngineStatus,
) -> anyhow::Result<Vec<cpal::Stream>> {
	let host = cpal::default_host();
	let mut streams = Vec::new();

	// Virtual mic (VB-Cable): mic + sounds.
	let cable = find(host.output_devices()?, is_cable_input);
	st.cable = cable.is_some();
	st.cable_name = cable.as_ref().and_then(|d| d.name().ok());

	let mut monitor_mic = None;
	if let Some(cable) = cable {
		// Your real mic, never the cable itself (that would echo forever).
		let mic = match &routing.mic {
			Some(name) => find(host.input_devices()?, |n| n == name),
			None => host.default_input_device().filter(|d| !d.name().map(|n| is_cable(&n)).unwrap_or(true)),
		};
		let mic_ring = match mic {
			Some(mic) => {
				st.mic_name = mic.name().ok();
				match open_mic(&mic, fx.clone(), levels.clone()) {
					Ok((stream, cons, listen)) => {
						stream.play()?;
						streams.push(stream);
						monitor_mic = Some((listen, MIC_RATE));
						Some((cons, MIC_RATE))
					}
					Err(e) => {
						log::warn!("soundboard: mic failed: {e:#}");
						st.error = Some(format!("Couldn't open your mic: {e}"));
						None
					}
				}
			}
			None => None,
		};
		// PC audio: 48 kHz stereo from the capture thread, up to half a second queued
		let (pc_prod, pc_cons) = HeapRb::<f32>::new(PC_RATE as usize).split();
		*levels.pc_in.lock().unwrap() = Some(pc_prod);
		let (tx, rx) = channel();
		let stream = open_output(&cable, rx, mic_ring, Some(pc_cons), levels.clone(), true, playing.clone())?;
		stream.play()?;
		streams.push(stream);
		voices.lock().unwrap().push(tx);
	}

	// Your headphones: sounds only.
	let monitor = match &routing.monitor {
		Some(name) => find(host.output_devices()?, |n| n == name),
		None => host.default_output_device(),
	}
	.filter(|d| !d.name().map(|n| is_cable_input(&n)).unwrap_or(false));
	if let Some(monitor) = monitor {
		st.monitor_name = monitor.name().ok();
		let (tx, rx) = channel();
		match open_output(&monitor, rx, monitor_mic, None, levels.clone(), false, playing.clone()) {
			Ok(stream) => {
				stream.play()?;
				streams.push(stream);
				voices.lock().unwrap().push(tx);
			}
			Err(e) => log::warn!("soundboard: headphones failed: {e:#}"),
		}
	}
	Ok(streams)
}

type MicCons = ringbuf::HeapCons<f32>;
pub type StereoProd = ringbuf::HeapProd<f32>;
type MicProd = ringbuf::HeapProd<f32>;

/// The mic is cleaned up at 48 kHz (what RNNoise needs) whatever rate the mic runs at.
pub const MIC_RATE: u32 = 48_000;

/// Opens the mic. Returns its stream and two queues of cleaned-up 48 kHz voice:
/// one for the virtual mic, one for "hear myself".
#[cfg(not(target_os = "linux"))]
fn open_mic(device: &cpal::Device, fx: Arc<Mutex<MicFx>>, levels: Arc<Levels>) -> anyhow::Result<(cpal::Stream, MicCons, MicCons)> {
	let config = device.default_input_config()?;
	let rate = config.sample_rate().0;
	let channels = config.channels() as usize;
	// Half a second of headroom; the readers keep the delay short.
	let (prod, cons) = HeapRb::<f32>::new(MIC_RATE as usize / 2).split();
	let (listen_prod, listen_cons) = HeapRb::<f32>::new(MIC_RATE as usize / 2).split();
	let chain = VoiceChain::new(rate, fx, levels, prod, listen_prod);
	let stream = match config.sample_format() {
		cpal::SampleFormat::F32 => build_input::<f32>(device, &config.into(), channels, chain)?,
		cpal::SampleFormat::I16 => build_input::<i16>(device, &config.into(), channels, chain)?,
		cpal::SampleFormat::I32 => build_input::<i32>(device, &config.into(), channels, chain)?,
		cpal::SampleFormat::U16 => build_input::<u16>(device, &config.into(), channels, chain)?,
		other => anyhow::bail!("unsupported mic format {other:?}"),
	};
	Ok((stream, cons, listen_cons))
}

/// Mic thread side: mono → 48 kHz → 10 ms frames → voice cleanup → queues.
pub struct VoiceChain {
	step: f64,
	pos: f64,
	prev: f32,
	frame: [f32; FRAME],
	filled: usize,
	proc: Processor,
	fx: Arc<Mutex<MicFx>>,
	levels: Arc<Levels>,
	prod: MicProd,
	listen: MicProd,
	effects: Chain,
	effects_ver: u64,
}

impl VoiceChain {
	fn new(rate: u32, fx: Arc<Mutex<MicFx>>, levels: Arc<Levels>, prod: MicProd, listen: MicProd) -> Self {
		let start = *fx.lock().unwrap();
		VoiceChain {
			step: rate as f64 / MIC_RATE as f64,
			pos: 0.0,
			prev: 0.0,
			frame: [0.0; FRAME],
			filled: 0,
			proc: Processor::new(start),
			fx,
			levels,
			prod,
			listen,
			effects: Chain::new(MIC_RATE as f32, 1),
			effects_ver: u64::MAX,
		}
	}

	fn push(&mut self, s: f32) {
		// linear resampling to 48 kHz
		while self.pos <= 1.0 {
			let v = self.prev + (s - self.prev) * self.pos as f32;
			self.frame[self.filled] = v;
			self.filled += 1;
			if self.filled == FRAME {
				self.flush();
			}
			self.pos += self.step;
		}
		self.pos -= 1.0;
		self.prev = s;
	}

	fn flush(&mut self) {
		self.filled = 0;
		if let Ok(fx) = self.fx.try_lock() {
			let fx = *fx;
			self.proc.set(fx);
		}
		self.proc.process(&mut self.frame);
		// voice changer / voice effects, after the cleanup
		let ver = self.levels.chains_ver.load(Ordering::Relaxed);
		if ver != self.effects_ver
			&& let Ok(c) = self.levels.chains.try_lock()
		{
			self.effects.update(&c.voice);
			self.effects_ver = ver;
		}
		if !self.effects.is_empty() {
			self.effects.process(&mut self.frame);
		}
		// AI voice: swaps the voice for the converted one (a block later)
		if super::ai::ACTIVE.load(Ordering::Relaxed) {
			super::ai::exchange(&mut self.frame);
		}
		let m = self.proc.meter;
		store(&self.levels.meter_level, m.level_db);
		store(&self.levels.meter_out, m.out_db);
		store(&self.levels.meter_voice, m.voice);
		self.levels.meter_gate.store(m.gate_open, Ordering::Relaxed);
		let listening = self.levels.listen_self.load(Ordering::Relaxed);
		for &v in self.frame.iter() {
			let _ = self.prod.try_push(v);
			if listening {
				let _ = self.listen.try_push(v);
			}
		}
	}
}

#[cfg(not(target_os = "linux"))]
fn build_input<T>(device: &cpal::Device, config: &cpal::StreamConfig, channels: usize, mut chain: VoiceChain) -> anyhow::Result<cpal::Stream>
where
	T: SizedSample,
	f32: FromSample<T>,
{
	Ok(device.build_input_stream(
		config,
		move |data: &[T], _| {
			for frame in data.chunks(channels) {
				let mono = frame.iter().map(|s| f32::from_sample(*s)).sum::<f32>() / channels as f32;
				chain.push(mono);
			}
		},
		|e| log::warn!("soundboard mic stream: {e}"),
		None,
	)?)
}

#[cfg(not(target_os = "linux"))]
fn open_output(
	device: &cpal::Device,
	rx: Receiver<VoiceCmd>,
	mic: Option<(MicCons, u32)>,
	pc: Option<MicCons>,
	levels: Arc<Levels>,
	is_virtual: bool,
	playing: Arc<Mutex<HashMap<String, usize>>>,
) -> anyhow::Result<cpal::Stream> {
	let config = device.default_output_config()?;
	let mut mixer = Mixer::new(config.sample_rate().0, config.channels() as usize, rx, mic, levels, is_virtual, playing);
	mixer.pc = pc.map(|c| StereoReader::new(c, PC_RATE, config.sample_rate().0));
	Ok(match config.sample_format() {
		cpal::SampleFormat::F32 => build_output::<f32>(device, &config.into(), mixer)?,
		cpal::SampleFormat::I16 => build_output::<i16>(device, &config.into(), mixer)?,
		cpal::SampleFormat::I32 => build_output::<i32>(device, &config.into(), mixer)?,
		cpal::SampleFormat::U16 => build_output::<u16>(device, &config.into(), mixer)?,
		other => anyhow::bail!("unsupported output format {other:?}"),
	})
}

#[cfg(not(target_os = "linux"))]
fn build_output<T>(device: &cpal::Device, config: &cpal::StreamConfig, mut mixer: Mixer) -> anyhow::Result<cpal::Stream>
where
	T: SizedSample + FromSample<f32>,
{
	Ok(device.build_output_stream(config, move |data: &mut [T], _| mixer.fill(data), |e| log::warn!("soundboard output stream: {e}"), None)?)
}

struct Voice {
	key: String,
	clip: Clip,
	pos: f64,
	gain: f32,
	looped: bool,
	span: Span,
}

pub struct Mixer {
	channels: usize,
	step: f64,
	rx: Receiver<VoiceCmd>,
	voices: Vec<Voice>,
	mic: Option<MicReader>,
	pc: Option<StereoReader>,
	levels: Arc<Levels>,
	is_virtual: bool,
	playing: Arc<Mutex<HashMap<String, usize>>>,
	finished: Vec<String>,
	sound_fx: Chain,
	out_fx: Chain,
	fx_ver: u64,
	sb: Vec<f32>,
}

impl Mixer {
	fn new(rate: u32, channels: usize, rx: Receiver<VoiceCmd>, mic: Option<(MicCons, u32)>, levels: Arc<Levels>, is_virtual: bool, playing: Arc<Mutex<HashMap<String, usize>>>) -> Self {
		Mixer {
			channels: channels.max(1),
			step: CLIP_RATE as f64 / rate as f64,
			rx,
			voices: Vec::new(),
			mic: mic.map(|(cons, mic_rate)| MicReader::new(cons, mic_rate, rate)),
			pc: None,
			levels,
			is_virtual,
			playing,
			finished: Vec::new(),
			sound_fx: Chain::new(rate as f32, 2),
			out_fx: Chain::new(rate as f32, 2),
			fx_ver: u64::MAX,
			sb: Vec::new(),
		}
	}

	fn fill<T: Sample + FromSample<f32>>(&mut self, data: &mut [T]) {
		while let Ok(cmd) = self.rx.try_recv() {
			match cmd {
				VoiceCmd::Play {
					key,
					clip,
					gain,
					looped,
					span,
					monitor_only,
				} => {
					if monitor_only && self.is_virtual {
						self.finished.push(key); // a preview: only in your headphones
						continue;
					}
					let end = span.end.min(clip.len() / 2);
					let start = span.start.min(end);
					self.voices.push(Voice {
						key,
						clip,
						pos: start as f64,
						gain,
						looped,
						span: Span { start, end, fade: span.fade },
					})
				}
				VoiceCmd::Stop(key) => self.voices.retain(|v| {
					let keep = v.key != key;
					if !keep {
						self.finished.push(v.key.clone());
					}
					keep
				}),
				VoiceCmd::StopAll => {
					self.finished.extend(self.voices.drain(..).map(|v| v.key));
				}
			}
		}

		let master = load(&self.levels.master_gain);
		let (sound_gain, mic_gain, mic_on) = if self.is_virtual {
			(load(&self.levels.sound_gain), load(&self.levels.mic_gain), self.levels.mic_on.load(Ordering::Relaxed))
		} else {
			let on = self.levels.monitor_on.load(Ordering::Relaxed);
			(
				if on { load(&self.levels.monitor_gain) } else { 0.0 },
				load(&self.levels.mic_gain),
				self.levels.listen_self.load(Ordering::Relaxed),
			)
		};

		let sound_gain = if self.levels.sound_mute.load(Ordering::Relaxed) { 0.0 } else { sound_gain * master };
		let (out_gain, out_mute) = (load(&self.levels.out_gain), self.levels.out_mute.load(Ordering::Relaxed));
		let ver = self.levels.chains_ver.load(Ordering::Relaxed);
		if ver != self.fx_ver
			&& let Ok(c) = self.levels.chains.try_lock()
		{
			self.sound_fx.update(&c.sound);
			if self.is_virtual {
				self.out_fx.update(&c.out);
			}
			self.fx_ver = ver;
		}

		// 1. the sounds, as one stereo bus
		let frames = data.len() / self.channels;
		self.sb.clear();
		self.sb.resize(frames * 2, 0.0);
		const FADE_IN: f64 = (CLIP_RATE / 200) as f64; // 5 ms, so a trimmed start doesn't click
		for n in 0..frames {
			let (mut l, mut r) = (0.0f32, 0.0f32);
			for v in self.voices.iter_mut() {
				let Span { start, end, fade } = v.span;
				if end <= start {
					continue;
				}
				let mut i = v.pos as usize;
				if i >= end {
					if v.looped {
						v.pos -= (end - start) as f64;
						i = v.pos as usize;
					} else {
						continue;
					}
				}
				let t = (v.pos - i as f64) as f32;
				let j = if i + 1 < end {
					i + 1
				} else if v.looped {
					start
				} else {
					i
				};
				let mut g = v.gain;
				if !v.looped && fade > 0 && end - i < fade {
					g *= (end - i) as f32 / fade as f32;
				}
				if start > 0 && v.pos - (start as f64) < FADE_IN {
					g *= ((v.pos - start as f64) / FADE_IN).max(0.0) as f32;
				}
				l += (v.clip[i * 2] * (1.0 - t) + v.clip[j * 2] * t) * g;
				r += (v.clip[i * 2 + 1] * (1.0 - t) + v.clip[j * 2 + 1] * t) * g;
				v.pos += self.step;
			}
			self.sb[n * 2] = l;
			self.sb[n * 2 + 1] = r;
		}
		// 2. soundboard effects (also heard in your headphones)
		if !self.sound_fx.is_empty() {
			self.sound_fx.process(&mut self.sb);
		}
		let mut sound_peak = 0f32;
		for x in self.sb.iter_mut() {
			*x *= sound_gain;
			sound_peak = sound_peak.max(x.abs());
		}
		// 3. add your voice, then the output's own effects and fader
		if let Some(mic) = &mut self.mic {
			for n in 0..frames {
				let m = mic.next();
				if mic_on {
					self.sb[n * 2] += m * mic_gain;
					self.sb[n * 2 + 1] += m * mic_gain;
				}
			}
		}
		// 4. PC audio (other apps), virtual mic only: you already hear it on your PC
		if let Some(pc) = &mut self.pc {
			let on = self.levels.pc_on.load(Ordering::Relaxed);
			let g = load(&self.levels.pc_gain);
			for n in 0..frames {
				let (l, r) = pc.next();
				if on {
					self.sb[n * 2] += l * g;
					self.sb[n * 2 + 1] += r * g;
				}
			}
		}
		if self.is_virtual {
			if !self.out_fx.is_empty() {
				self.out_fx.process(&mut self.sb);
			}
			let g = if out_mute { 0.0 } else { out_gain };
			let mut mix_peak = 0f32;
			for x in self.sb.iter_mut() {
				*x *= g;
				mix_peak = mix_peak.max(x.abs());
			}
			store(&self.levels.meter_sound, 20.0 * sound_peak.max(1e-6).log10());
			store(&self.levels.meter_mix, 20.0 * mix_peak.max(1e-6).log10());
		}
		for (n, frame) in data.chunks_mut(self.channels).enumerate() {
			// soft limit so stacked sounds never clip harshly
			let (l, r) = (soft(self.sb[n * 2]), soft(self.sb[n * 2 + 1]));
			match frame.len() {
				1 => frame[0] = T::from_sample((l + r) * 0.5),
				_ => {
					frame[0] = T::from_sample(l);
					frame[1] = T::from_sample(r);
					for s in frame.iter_mut().skip(2) {
						*s = T::from_sample(0.0f32);
					}
				}
			}
		}

		let before = self.voices.len();
		let finished = &mut self.finished;
		self.voices.retain(|v| {
			let alive = v.looped || (v.pos as usize) < v.span.end;
			if !alive {
				finished.push(v.key.clone());
			}
			alive
		});
		if (before != self.voices.len() || !self.finished.is_empty())
			&& let Ok(mut p) = self.playing.try_lock()
		{
			for key in self.finished.drain(..) {
				if let Some(n) = p.get_mut(&key) {
					*n = n.saturating_sub(1);
					if *n == 0 {
						p.remove(&key);
					}
				}
			}
		}
	}
}

fn soft(x: f32) -> f32 {
	if x.abs() <= 0.9 { x } else { x.signum() * (0.9 + 0.1 * ((x.abs() - 0.9) / 0.1).tanh()) }
}

/// Reads the mic ring at the output's rate, keeping the delay short (about 10–60 ms).
struct MicReader {
	cons: MicCons,
	step: f64,
	frac: f64,
	a: f32,
	b: f32,
	priming: bool,
	low: usize,
	high: usize,
}

impl MicReader {
	fn new(cons: MicCons, mic_rate: u32, out_rate: u32) -> Self {
		MicReader {
			cons,
			step: mic_rate as f64 / out_rate as f64,
			frac: 0.0,
			a: 0.0,
			b: 0.0,
			priming: true,
			low: mic_rate as usize / 100,
			high: mic_rate as usize * 6 / 100,
		}
	}
	fn next(&mut self) -> f32 {
		let queued = self.cons.occupied_len();
		if self.priming {
			if queued < self.low * 2 {
				return 0.0;
			}
			self.priming = false;
		}
		// Too far behind (the clocks drift): skip ahead.
		if queued > self.high {
			let skip = queued - self.low * 2;
			self.cons.skip(skip);
		}
		self.frac += self.step;
		while self.frac >= 1.0 {
			match self.cons.try_pop() {
				Some(s) => {
					self.a = self.b;
					self.b = s;
				}
				None => {
					self.priming = true;
					self.frac = 0.0;
					return 0.0;
				}
			}
			self.frac -= 1.0;
		}
		self.a + (self.b - self.a) * self.frac as f32
	}
}

/// PC audio arrives at 48 kHz stereo.
pub const PC_RATE: u32 = 48_000;

/// Reads interleaved stereo at the output's rate; same idea as `MicReader`, with a bit more
/// slack because app audio arrives in 10 ms packets.
struct StereoReader {
	cons: MicCons,
	step: f64,
	frac: f64,
	a: (f32, f32),
	b: (f32, f32),
	priming: bool,
	low: usize,
	high: usize,
}

impl StereoReader {
	fn new(cons: MicCons, in_rate: u32, out_rate: u32) -> Self {
		StereoReader {
			cons,
			step: in_rate as f64 / out_rate as f64,
			frac: 0.0,
			a: (0.0, 0.0),
			b: (0.0, 0.0),
			priming: true,
			low: in_rate as usize * 2 / 50,  // 20 ms of stereo samples
			high: in_rate as usize * 2 / 10, // 100 ms
		}
	}
	fn next(&mut self) -> (f32, f32) {
		let queued = self.cons.occupied_len();
		if self.priming {
			if queued < self.low {
				return (0.0, 0.0);
			}
			self.priming = false;
		}
		if queued > self.high {
			let skip = (queued - self.low) & !1;
			self.cons.skip(skip);
		}
		self.frac += self.step;
		while self.frac >= 1.0 {
			if self.cons.occupied_len() < 2 {
				self.priming = true;
				self.frac = 0.0;
				return (0.0, 0.0);
			}
			let l = self.cons.try_pop().unwrap_or(0.0);
			let r = self.cons.try_pop().unwrap_or(0.0);
			self.a = self.b;
			self.b = (l, r);
			self.frac -= 1.0;
		}
		let t = self.frac as f32;
		(self.a.0 + (self.b.0 - self.a.0) * t, self.a.1 + (self.b.1 - self.a.1) * t)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn mixes_sound_and_mic_then_finishes() {
		let levels = Arc::new(Levels::default());
		levels.mic_on.store(true, Ordering::Relaxed);
		store(&levels.mic_gain, 1.0);
		store(&levels.sound_gain, 1.0);
		store(&levels.master_gain, 1.0);
		store(&levels.out_gain, 1.0);
		let (mut prod, cons) = HeapRb::<f32>::new(48_000).split();
		for _ in 0..4_000 {
			let _ = prod.try_push(0.25);
		}
		let (tx, rx) = channel();
		let playing = Arc::new(Mutex::new(HashMap::new()));
		playing.lock().unwrap().insert("a".to_string(), 1);
		// output at 44.1 kHz, mic at 48 kHz: both get resampled
		let mut m = Mixer::new(44_100, 2, rx, Some((cons, 48_000)), levels, true, playing.clone());
		let clip: Clip = Arc::new(vec![0.5; 48_000 * 2 / 10]); // 0.1 s
		let span = Span { start: 0, end: 4_800, fade: 0 };
		tx.send(VoiceCmd::Play {
			key: "a".into(),
			clip,
			gain: 1.0,
			looped: false,
			span,
			monitor_only: false,
		})
		.unwrap();
		let mut buf = vec![0.0f32; 2 * 441]; // 10 ms
		m.fill(&mut buf);
		let last = buf[buf.len() - 2];
		assert!(last > 0.6 && last < 0.8, "sound + mic expected, got {last}");
		for _ in 0..20 {
			m.fill(&mut buf);
		}
		assert!(m.voices.is_empty(), "sound should have finished");
		assert!(playing.lock().unwrap().is_empty(), "playing list should be cleared");
	}

	#[test]
	fn trims_fades_and_keeps_previews_out_of_the_mic() {
		let levels = Arc::new(Levels::default());
		store(&levels.sound_gain, 1.0);
		store(&levels.master_gain, 0.5);
		store(&levels.out_gain, 1.0);
		let (tx, rx) = channel();
		let playing = Arc::new(Mutex::new(HashMap::new()));
		let mut m = Mixer::new(48_000, 2, rx, None, levels, true, playing);
		// clip: 0.1 s of silence then 0.1 s at 0.8
		let mut data = vec![0.0f32; 4_800 * 2];
		data.extend(vec![0.8f32; 4_800 * 2]);
		let clip: Clip = Arc::new(data);
		// a preview never reaches the virtual mic
		tx.send(VoiceCmd::Play {
			key: "p".into(),
			clip: clip.clone(),
			gain: 1.0,
			looped: false,
			span: Span { start: 4_800, end: 9_600, fade: 0 },
			monitor_only: true,
		})
		.unwrap();
		let mut buf = vec![0.0f32; 2 * 480];
		m.fill(&mut buf);
		assert!(buf.iter().all(|x| *x == 0.0), "preview leaked into the mic");
		// trimmed start: sound comes in at once (after the 5 ms fade-in), at master 50 %
		tx.send(VoiceCmd::Play {
			key: "a".into(),
			clip,
			gain: 1.0,
			looped: false,
			span: Span {
				start: 4_800,
				end: 7_200,
				fade: 1_200,
			},
			monitor_only: false,
		})
		.unwrap();
		m.fill(&mut buf);
		assert!((buf[2 * 400] - 0.4).abs() < 0.01, "expected 0.4 right after the trimmed start, got {}", buf[800]);
		// 2 400 frames long: done after 5 buffers of 480
		for _ in 0..5 {
			m.fill(&mut buf);
		}
		assert!(m.voices.is_empty(), "trimmed end should stop the sound");
	}
}

/// End-to-end checks against a real sound server. They need PipeWire (with its pulse socket)
/// or PulseAudio running, so they only run when asked for:
/// `cargo test linux_ -- --ignored --test-threads=1`
#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
	use super::super::linux_audio as la;
	use super::*;
	use std::time::Duration;

	fn peak_of_orvo_mic(server: &la::Server, during: impl FnOnce()) -> f32 {
		let peak = Arc::new(Mutex::new(0f32));
		let p = peak.clone();
		let recorder = server
			.open_input(Some(la::MIC_NAME), 1, "test recorder", move |data| {
				let m = data.iter().fold(0f32, |a, b| a.max(b.abs()));
				let mut p = p.lock().unwrap();
				if m > *p {
					*p = m;
				}
			})
			.expect("another app can record from the Orvo Mic");
		std::thread::sleep(Duration::from_millis(500));
		*peak.lock().unwrap() = 0.0;
		during();
		drop(recorder);
		let v = *peak.lock().unwrap();
		v
	}

	#[test]
	#[ignore]
	fn linux_soundboard_goes_through_the_sound_server_and_cleans_up() {
		let server = la::Server::shared().expect("a sound server");
		let defaults_before = server.defaults();
		let (inputs_before, outputs_before) = server.devices().unwrap();

		let engine = Engine::new();
		for gain in [
			&engine.levels.sound_gain,
			&engine.levels.master_gain,
			&engine.levels.out_gain,
			&engine.levels.mic_gain,
			&engine.levels.monitor_gain,
		] {
			store(gain, 1.0);
		}
		engine.levels.monitor_on.store(true, Ordering::Relaxed);
		engine.start(Routing::default());
		for _ in 0..100 {
			if engine.status.lock().unwrap().running {
				break;
			}
			std::thread::sleep(Duration::from_millis(100));
		}
		let status = engine.status.lock().unwrap().clone();
		assert!(status.running && status.cable, "engine did not start: {:?}", status.error);
		println!("mic: {:?}  headphones: {:?}  error: {:?}", status.mic_name, status.monitor_name, status.error);
		assert!(server.virtual_mic_ready());
		// the system's defaults and the user's device lists are untouched
		assert_eq!(server.defaults(), defaults_before, "defaults changed");
		let (inputs, outputs) = server.devices().unwrap();
		assert_eq!(inputs.len(), inputs_before.len());
		assert_eq!(outputs.len(), outputs_before.len());

		// a sound played on the soundboard comes out of the Orvo Mic
		let silent = peak_of_orvo_mic(&server, || std::thread::sleep(Duration::from_millis(700)));
		let with_sound = peak_of_orvo_mic(&server, || {
			let clip: Clip = Arc::new(
				(0..CLIP_RATE)
					.flat_map(|i| {
						let v = (i as f32 * 440.0 * std::f32::consts::TAU / CLIP_RATE as f32).sin() * 0.5;
						[v, v]
					})
					.collect(),
			);
			let span = Span {
				start: 0,
				end: CLIP_RATE as usize,
				fade: 0,
			};
			engine.send(VoiceCmd::Play {
				key: "t".into(),
				clip,
				gain: 1.0,
				looped: false,
				span,
				monitor_only: false,
			});
			std::thread::sleep(Duration::from_millis(1300));
		});
		println!("Orvo Mic peak: silent {silent:.3}, with a sound {with_sound:.3}");
		assert!(silent < 0.02, "the Orvo Mic should be silent, got {silent}");
		assert!(with_sound > 0.3, "the sound did not reach the Orvo Mic, got {with_sound}");

		// wait for the sound to end, then: nothing leaks into the Orvo Mic while the mic is silent
		for _ in 0..100 {
			if engine.playing.lock().unwrap().is_empty() {
				break;
			}
			std::thread::sleep(Duration::from_millis(100));
		}
		std::thread::sleep(Duration::from_millis(500));
		engine.levels.mic_on.store(true, Ordering::Relaxed);
		let quiet_mic = peak_of_orvo_mic(&server, || std::thread::sleep(Duration::from_millis(800)));
		println!("Orvo Mic peak with the mic on and nobody talking: {quiet_mic:.3}");
		assert!(quiet_mic < 0.02, "something leaks into the Orvo Mic: {quiet_mic}");

		// the user's voice comes out of the Orvo Mic when "send voice" is on.
		// ORVO_TEST_MIC_FEED names a test mic that `pw-play` can play a tone into.
		if let (Some(_), Ok(feed)) = (&status.mic_name, std::env::var("ORVO_TEST_MIC_FEED")) {
			// a plain tone is not a voice: switch the voice cleanup off so it is let through
			*engine.fx.lock().unwrap() = MicFx::OFF;
			let mut tone = std::process::Command::new("pw-play").args(["--target", &feed, "/tmp/tone.wav"]).spawn().expect("pw-play");
			let with_voice = peak_of_orvo_mic(&server, || std::thread::sleep(Duration::from_millis(1500)));
			let _ = tone.kill();
			let _ = tone.wait();
			println!("Orvo Mic peak while the mic hears a tone: {with_voice:.3}");
			assert!(with_voice > 0.05, "the voice did not reach the Orvo Mic, got {with_voice}");
		}

		// switching the soundboard off removes everything it added
		engine.stop();
		for _ in 0..50 {
			if !server.virtual_mic_ready() {
				break;
			}
			std::thread::sleep(Duration::from_millis(100));
		}
		assert!(!server.virtual_mic_ready(), "the Orvo Mic was left behind");
		assert_eq!(server.defaults(), defaults_before, "defaults changed after stopping");
	}
}
