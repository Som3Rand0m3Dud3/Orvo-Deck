//! Real-time part of the soundboard: one thread owns the audio streams.
//!
//! - Virtual mic output (Windows: VB-Cable's "CABLE Input"; Linux: Orvo's own PipeWire virtual mic):
//!   your mic + the soundboard.
//! - Monitor output (your headphones): the soundboard only, so you hear what you play.
//!
//! Sounds are decoded once into 48 kHz stereo f32 and shared between both outputs.
//! Each output resamples on the fly (linear), so devices may run at any rate.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

#[cfg_attr(target_os = "linux", allow(unused_imports))]
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SizedSample};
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

/// An open stream (a cpal stream, or on Linux a PipeWire stream): dropping it closes it.
pub type Held = Box<dyn std::any::Any>;

/// Which devices to open. `None` means the system default.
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

#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn is_cable_input(name: &str) -> bool {
	let n = name.to_lowercase();
	n.contains("cable input") || n.starts_with("cable in ")
}
pub fn is_cable(name: &str) -> bool {
	let n = name.to_lowercase();
	n.contains("cable input") || n.contains("cable output") || n.contains("vb-audio") || n.starts_with("orvo virtual mic")
}

#[cfg(target_os = "linux")]
pub fn device_names() -> (Vec<String>, Vec<String>) {
	linux::device_names()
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
	let mut streams: Vec<Held> = Vec::new();
	while let Ok(ctl) = rx.recv() {
		// Always tear down first: device changes rebuild everything.
		streams.clear();
		*levels.pc_in.lock().unwrap() = None;
		voices.lock().unwrap().clear();
		playing.lock().unwrap().clear();
		match ctl {
			Ctl::Stop => {
				*status.lock().unwrap() = EngineStatus::default();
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
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
#[allow(deprecated)]
fn find(devices: impl Iterator<Item = cpal::Device>, pred: impl Fn(&str) -> bool) -> Option<cpal::Device> {
	devices.into_iter().find(|d| d.name().map(|n| pred(&n)).unwrap_or(false))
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
) -> anyhow::Result<Vec<Held>> {
	let host = cpal::default_host();
	let mut streams: Vec<Held> = Vec::new();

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
						streams.push(Box::new(stream));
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
		streams.push(Box::new(stream));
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
				streams.push(Box::new(stream));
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
#[cfg_attr(target_os = "linux", allow(dead_code))]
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

#[cfg_attr(target_os = "linux", allow(dead_code))]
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

#[cfg_attr(target_os = "linux", allow(dead_code))]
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

#[cfg_attr(target_os = "linux", allow(dead_code))]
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
			low: in_rate as usize * 2 / 50,   // 20 ms of stereo samples
			high: in_rate as usize * 2 / 10,  // 100 ms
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

// ------------------------------------------------------------------------------------------------ Linux

/// Linux: every stream goes straight to a PipeWire node through ALSA's "pipewire" device
/// ("pipewire:NODE=<node>"), which cpal cannot target. Orvo makes its own virtual mic in PipeWire:
/// a hidden-ish sink that Orvo plays into ("Orvo Virtual Mic input") and a source built from it
/// ("Orvo Virtual Mic") that Discord, OBS and games pick as their mic. Needs pipewire-pulse
/// (pactl) and pipewire-alsa, which every PipeWire desktop has.
#[cfg(target_os = "linux")]
pub mod linux {
	use super::*;
	use alsa::pcm::{Access, Format, HwParams, PCM};
	use alsa::{Direction, ValueOr};
	use std::process::Command;
	use std::thread::JoinHandle;

	pub const VMIC: &str = "orvo_virtual_mic";
	pub const VMIC_FEED: &str = "orvo_virtual_mic_feed";
	pub const VMIC_LABEL: &str = "Orvo Virtual Mic";
	const RATE: u32 = 48_000;
	/// 256 frames (5.3 ms) per write, 4 of them queued: about 21 ms from the mix to PipeWire.
	const PERIOD: usize = 256;

	fn pactl(args: &[&str]) -> anyhow::Result<String> {
		let out = Command::new("pactl").args(args).env("LC_ALL", "C").output().map_err(|e| anyhow::anyhow!("pactl isn't there ({e}): install pipewire-pulse"))?;
		if !out.status.success() {
			anyhow::bail!("pactl {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
		}
		Ok(String::from_utf8_lossy(&out.stdout).into_owned())
	}

	#[derive(serde::Deserialize)]
	struct Node {
		name: String,
		#[serde(default)]
		description: String,
		#[serde(default)]
		properties: HashMap<String, serde_json::Value>,
	}

	fn list(what: &str) -> Vec<Node> {
		pactl(&["-f", "json", "list", what]).ok().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
	}

	fn label(n: &Node) -> String {
		if n.description.is_empty() { n.name.clone() } else { n.description.clone() }
	}

	/// Real microphones (no monitors, not Orvo's own mic) and real outputs (not Orvo's feed).
	fn sources() -> Vec<Node> {
		list("sources")
			.into_iter()
			.filter(|n| n.name != VMIC && !n.name.ends_with(".monitor") && n.properties.get("device.class").and_then(|v| v.as_str()) != Some("monitor"))
			.collect()
	}
	fn sinks() -> Vec<Node> {
		list("sinks").into_iter().filter(|n| n.name != VMIC_FEED).collect()
	}

	pub fn device_names() -> (Vec<String>, Vec<String>) {
		(sources().iter().map(label).collect(), sinks().iter().map(label).collect())
	}

	fn node_for(label_or_name: &str, nodes: Vec<Node>) -> Option<String> {
		nodes.into_iter().find(|n| label(n) == label_or_name || n.name == label_or_name).map(|n| n.name)
	}

	/// PipeWire with its pulse and ALSA parts: the virtual mic can work.
	pub fn ready() -> bool {
		pactl(&["info"]).map(|i| i.contains("PipeWire")).unwrap_or(false) && PCM::new("pipewire", Direction::Playback, true).is_ok()
	}

	/// Makes the virtual mic if it isn't there (it stays until you log out, so apps keep it).
	pub fn ensure_vmic() -> anyhow::Result<()> {
		let short = pactl(&["list", "short", "sources"])?;
		if short.lines().any(|l| l.split_whitespace().nth(1) == Some(VMIC)) {
			return Ok(());
		}
		// a feed left over without its mic: start clean
		if let Ok(mods) = pactl(&["list", "short", "modules"]) {
			for l in mods.lines().filter(|l| l.contains(VMIC_FEED) || l.contains(&format!("source_name={VMIC} "))) {
				if let Some(id) = l.split_whitespace().next() {
					let _ = pactl(&["unload-module", id]);
				}
			}
		}
		pactl(&[
			"load-module",
			"module-null-sink",
			&format!("sink_name={VMIC_FEED}"),
			"channel_map=front-left,front-right",
			&format!("sink_properties=\"device.description='{VMIC_LABEL} input (Orvo Studio)'\""),
		])?;
		pactl(&[
			"load-module",
			"module-remap-source",
			&format!("master={VMIC_FEED}.monitor"),
			&format!("source_name={VMIC}"),
			"channel_map=front-left,front-right",
			&format!("source_properties=\"device.description='{VMIC_LABEL}'\""),
		])?;
		log::info!("soundboard: made the PipeWire virtual mic");
		Ok(())
	}

	fn open_pcm(node: Option<&str>, dir: Direction, channels: u32) -> anyhow::Result<(PCM, u32)> {
		let dev = match node {
			Some(n) => format!("pipewire:NODE={n}"),
			None => "pipewire".to_string(),
		};
		let pcm = PCM::new(&dev, dir, false).map_err(|e| anyhow::anyhow!("can't open {dev}: {e}"))?;
		let rate = {
			let hw = HwParams::any(&pcm)?;
			hw.set_access(Access::RWInterleaved)?;
			hw.set_format(Format::FloatLE)?;
			hw.set_channels(channels)?;
			let rate = hw.set_rate_near(RATE, ValueOr::Nearest)?;
			hw.set_period_size_near(PERIOD as alsa::pcm::Frames, ValueOr::Nearest)?;
			hw.set_buffer_size_near((PERIOD * 4) as alsa::pcm::Frames)?;
			pcm.hw_params(&hw)?;
			rate
		};
		Ok((pcm, rate))
	}

	/// A stream running on its own thread; dropping it stops it.
	pub struct Stream {
		stop: Arc<AtomicBool>,
		thread: Option<JoinHandle<()>>,
	}

	impl Drop for Stream {
		fn drop(&mut self) {
			self.stop.store(true, Ordering::Relaxed);
			if let Some(t) = self.thread.take() {
				let _ = t.join();
			}
		}
	}

	/// Starts a thread that opens the stream and runs `body` with it; returns once it is open.
	fn spawn(name: &str, node: Option<String>, dir: Direction, channels: u32, body: impl FnOnce(PCM, u32, Arc<AtomicBool>) + Send + 'static) -> anyhow::Result<Stream> {
		let stop = Arc::new(AtomicBool::new(false));
		let (tx, rx) = channel::<anyhow::Result<()>>();
		let s2 = stop.clone();
		let thread = std::thread::Builder::new().name(name.into()).spawn(move || match open_pcm(node.as_deref(), dir, channels) {
			Ok((pcm, rate)) => {
				let _ = tx.send(Ok(()));
				body(pcm, rate, s2);
			}
			Err(e) => {
				let _ = tx.send(Err(e));
			}
		})?;
		match rx.recv() {
			Ok(Ok(())) => Ok(Stream { stop, thread: Some(thread) }),
			Ok(Err(e)) => {
				let _ = thread.join();
				Err(e)
			}
			Err(_) => anyhow::bail!("the audio thread stopped"),
		}
	}

	/// Plays what `make_mixer` mixes (stereo, at the rate PipeWire settles on) into a node.
	pub fn playback(node: Option<String>, make_mixer: impl FnOnce(u32) -> Mixer + Send + 'static) -> anyhow::Result<Stream> {
		spawn("orvo-pw-out", node, Direction::Playback, 2, move |pcm, rate, stop| {
			let mut mixer = make_mixer(rate);
			let Ok(io) = pcm.io_f32() else { return };
			let mut buf = vec![0f32; PERIOD * 2];
			while !stop.load(Ordering::Relaxed) {
				mixer.fill(&mut buf[..]);
				let mut done = 0;
				while done < PERIOD && !stop.load(Ordering::Relaxed) {
					match io.writei(&buf[done * 2..]) {
						Ok(n) => done += n,
						Err(e) => {
							if pcm.try_recover(e, true).is_err() {
								log::warn!("soundboard: output stream lost: {e}");
								return;
							}
						}
					}
				}
			}
			let _ = pcm.drop();
		})
	}

	/// Records a mic (mono) into the voice chain.
	fn capture(node: Option<String>, make_chain: impl FnOnce(u32) -> VoiceChain + Send + 'static) -> anyhow::Result<Stream> {
		spawn("orvo-pw-mic", node, Direction::Capture, 1, move |pcm, rate, stop| {
			let mut chain = make_chain(rate);
			let Ok(io) = pcm.io_f32() else { return };
			let _ = pcm.start();
			let mut buf = vec![0f32; PERIOD];
			while !stop.load(Ordering::Relaxed) {
				match io.readi(&mut buf) {
					Ok(n) => buf[..n].iter().for_each(|s| chain.push(*s)),
					Err(e) => {
						if pcm.try_recover(e, true).is_err() {
							log::warn!("soundboard: mic stream lost: {e}");
							return;
						}
						let _ = pcm.start();
					}
				}
			}
			let _ = pcm.drop();
		})
	}

	pub(super) fn open_all(
		routing: &Routing,
		levels: &Arc<Levels>,
		voices: &Arc<Mutex<Vec<Sender<VoiceCmd>>>>,
		playing: &Arc<Mutex<HashMap<String, usize>>>,
		fx: &Arc<Mutex<MicFx>>,
		st: &mut EngineStatus,
	) -> anyhow::Result<Vec<Held>> {
		let mut streams: Vec<Held> = Vec::new();
		let vmic = ensure_vmic();
		st.cable = vmic.is_ok();
		match &vmic {
			Ok(()) => st.cable_name = Some(VMIC_LABEL.into()),
			Err(e) => st.error = Some(format!("Couldn't make the virtual mic: {e}")),
		}

		let mut monitor_mic = None;
		if vmic.is_ok() {
			// your real mic (the chosen one while it is there, else the default)
			let mic_node = routing.mic.as_deref().and_then(|m| node_for(m, sources()));
			st.mic_name = Some(routing.mic.clone().filter(|_| mic_node.is_some()).unwrap_or_else(|| "Default mic".into()));
			let (prod, cons) = HeapRb::<f32>::new(MIC_RATE as usize / 2).split();
			let (listen_prod, listen_cons) = HeapRb::<f32>::new(MIC_RATE as usize / 2).split();
			let (fx2, lv2) = (fx.clone(), levels.clone());
			let mic_ring = match capture(mic_node, move |rate| VoiceChain::new(rate, fx2, lv2, prod, listen_prod)) {
				Ok(s) => {
					streams.push(Box::new(s));
					monitor_mic = Some((listen_cons, MIC_RATE));
					Some((cons, MIC_RATE))
				}
				Err(e) => {
					log::warn!("soundboard: mic failed: {e:#}");
					st.error = Some(format!("Couldn't open your mic: {e}"));
					None
				}
			};
			let (pc_prod, pc_cons) = HeapRb::<f32>::new(PC_RATE as usize).split();
			*levels.pc_in.lock().unwrap() = Some(pc_prod);
			let (tx, rx) = channel();
			let (lv, pl) = (levels.clone(), playing.clone());
			let s = playback(Some(VMIC_FEED.into()), move |rate| {
				let mut m = Mixer::new(rate, 2, rx, mic_ring, lv, true, pl);
				m.pc = Some(StereoReader::new(pc_cons, PC_RATE, rate));
				m
			})?;
			streams.push(Box::new(s));
			voices.lock().unwrap().push(tx);
		}

		// your headphones: sounds only
		let mon_node = routing.monitor.as_deref().and_then(|m| node_for(m, sinks()));
		st.monitor_name = Some(routing.monitor.clone().filter(|_| mon_node.is_some()).unwrap_or_else(|| "Default output".into()));
		let (tx, rx) = channel();
		let (lv, pl) = (levels.clone(), playing.clone());
		match playback(mon_node, move |rate| Mixer::new(rate, 2, rx, monitor_mic, lv, false, pl)) {
			Ok(s) => {
				streams.push(Box::new(s));
				voices.lock().unwrap().push(tx);
			}
			Err(e) => log::warn!("soundboard: headphones failed: {e:#}"),
		}
		Ok(streams)
	}
}

/// The mic other apps pick on Linux.
#[cfg(target_os = "linux")]
pub fn linux_mic_label() -> &'static str {
	linux::VMIC_LABEL
}
#[cfg(not(target_os = "linux"))]
pub fn linux_mic_label() -> &'static str {
	"Orvo Virtual Mic"
}

#[cfg(target_os = "linux")]
fn open_all(
	routing: &Routing,
	levels: &Arc<Levels>,
	voices: &Arc<Mutex<Vec<Sender<VoiceCmd>>>>,
	playing: &Arc<Mutex<HashMap<String, usize>>>,
	fx: &Arc<Mutex<MicFx>>,
	st: &mut EngineStatus,
) -> anyhow::Result<Vec<Held>> {
	linux::open_all(routing, levels, voices, playing, fx, st)
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
	use super::*;

	/// Plays a tone through the mixer into the virtual mic and checks it comes out of "Orvo Virtual Mic".
	/// Needs a running PipeWire (with pipewire-pulse and pipewire-alsa).
	#[test]
	#[ignore]
	fn virtual_mic_carries_sound() {
		linux::ensure_vmic().expect("virtual mic");
		let levels = Arc::new(Levels::default());
		for g in [&levels.master_gain, &levels.sound_gain, &levels.out_gain, &levels.mic_gain] {
			store(g, 1.0);
		}
		let playing = Arc::new(Mutex::new(HashMap::new()));
		let (tx, rx) = channel();
		let (lv, pl) = (levels.clone(), playing.clone());
		let _s = linux::playback(Some(linux::VMIC_FEED.into()), move |rate| Mixer::new(rate, 2, rx, None, lv, true, pl)).expect("playback");
		let clip: Vec<f32> = (0..CLIP_RATE as usize * 3).flat_map(|i| { let v = (i as f32 * 0.05).sin() * 0.25; [v, v] }).collect();
		tx.send(VoiceCmd::Play { key: "t".into(), clip: Arc::new(clip), gain: 1.0, looped: false, span: Span { start: 0, end: CLIP_RATE as usize * 3, fade: 0 }, monitor_only: false }).unwrap();
		std::thread::sleep(std::time::Duration::from_millis(300));
		use std::io::Read;
		let mut rec = std::process::Command::new("parecord")
			.args(["-d", linux::VMIC, "--raw", "--format=s16le", "--channels=2", "--latency-msec=20"])
			.stdout(std::process::Stdio::piped())
			.spawn()
			.expect("parecord");
		let mut data = vec![0u8; 96_000];
		let mut got = 0;
		let mut out = rec.stdout.take().unwrap();
		let t0 = std::time::Instant::now();
		while got < data.len() && t0.elapsed() < std::time::Duration::from_secs(3) {
			match out.read(&mut data[got..]) {
				Ok(0) | Err(_) => break,
				Ok(n) => got += n,
			}
		}
		let _ = rec.kill();
		data.truncate(got);
		let peak = data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs()).max().unwrap_or(0);
		println!("recorded {} bytes, peak {peak}", data.len());
		assert!(peak > 3000, "the virtual mic stayed silent (peak {peak})");
		let (ins, outs) = linux::device_names();
		println!("mics {ins:?} outputs {outs:?}");
		assert!(!ins.iter().any(|n| n.starts_with("Orvo")) && !outs.iter().any(|n| n.starts_with("Orvo")));
	}
}
