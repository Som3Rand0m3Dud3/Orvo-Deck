//! Linux audio for the soundboard.
//!
//! Orvo Studio talks to the sound server (PipeWire through its pulse socket, or PulseAudio)
//! like any other app. It never opens a sound card or a microphone itself, so it cannot take
//! a device away from the rest of the system, and everything it plays or records shows up in
//! the system mixer as "Orvo Studio".
//!
//! The virtual mic ("Orvo Mic") is created here too, so nothing has to be installed: a silent
//! output that Orvo Studio plays into, plus a mic that carries whatever is played into it.
//! (A single device doing both jobs exists on PipeWire, but other apps cannot reliably pick
//! it as their mic, so it is not used.) Both are removed again when Orvo Studio closes.

use std::ffi::CString;
use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use futures::FutureExt;
use futures::executor::block_on;
use pulseaudio::AsPlaybackSource;
use pulseaudio::protocol;

/// The mic other apps choose.
pub const MIC_NAME: &str = "orvo_mic";
/// The silent output Orvo Studio plays into; what goes in comes out of the mic above.
pub const SINK_NAME: &str = "orvo_mic_sink";
pub const MIC_LABEL: &str = "Orvo Mic";
const SINK_LABEL: &str = "Orvo Mic feed (used by Orvo Studio)";
const APP_NAME: &str = "Orvo Studio";
const TIMEOUT: Duration = Duration::from_secs(3);

/// Everything runs at this rate; the sound server converts to whatever the hardware uses.
pub const RATE: u32 = 48_000;

/// The block size Orvo Studio asks the sound server to run at while it is playing or recording
/// (about 11 ms). A power of two that ordinary apps (voice chat, games) also ask for: small
/// enough that your voice is not noticeably late, and not so small that the whole system's
/// audio has to run in tiny blocks, which costs CPU and can make other apps crackle.
const BLOCK_FRAMES: u32 = 512;

/// One device as the user sees it.
#[derive(Clone, Debug)]
pub struct Dev {
	/// The sound server's own name for it (stable, not pretty).
	pub name: String,
	/// What the user sees in their system settings.
	pub label: String,
}

#[derive(Clone)]
pub struct Server {
	client: pulseaudio::Client,
}

/// One connection is kept and shared; it is replaced when the sound server went away
/// (restarted, for example).
static SHARED: Mutex<Option<Server>> = Mutex::new(None);

fn cstr(s: &str) -> CString {
	CString::new(s.replace('\0', "")).unwrap_or_default()
}
fn text(s: &Option<CString>) -> Option<String> {
	s.as_ref().map(|s| s.to_string_lossy().into_owned())
}

/// Runs something that talks to the sound server, giving up if the server does not answer.
fn bounded<T: Send + 'static>(what: &str, f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> anyhow::Result<T> {
	let (tx, rx) = mpsc::channel();
	std::thread::Builder::new().name("orvo-audio-call".into()).spawn(move || {
		let _ = tx.send(f());
	})?;
	match rx.recv_timeout(TIMEOUT) {
		Ok(r) => r,
		Err(_) => anyhow::bail!("the sound server did not answer ({what})"),
	}
}

fn our_device(name: &str) -> bool {
	name == MIC_NAME || name == SINK_NAME || name.starts_with("orvo_mic")
}

impl Server {
	/// Connects to the sound server of this desktop session. Fails (and the soundboard stays
	/// off) when there is none: there is no fallback to the hardware.
	pub fn connect() -> anyhow::Result<Server> {
		if pulseaudio::socket_path_from_env().is_none() {
			anyhow::bail!("No sound server found (PipeWire or PulseAudio)");
		}
		let client = bounded("connect", || Ok(pulseaudio::Client::from_env(cstr(APP_NAME))?))?;
		Ok(Server { client })
	}

	/// The shared connection, reconnecting if the old one stopped answering.
	pub fn shared() -> anyhow::Result<Server> {
		let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
		if let Some(server) = shared.as_ref()
			&& server.alive()
		{
			return Ok(server.clone());
		}
		let server = Server::connect()?;
		*shared = Some(server.clone());
		Ok(server)
	}

	fn alive(&self) -> bool {
		let c = self.client.clone();
		bounded("server info", move || Ok(block_on(c.server_info())?)).is_ok()
	}

	/// The current default (mic, output), by server name.
	pub fn defaults(&self) -> (Option<String>, Option<String>) {
		let c = self.client.clone();
		match bounded("server info", move || Ok(block_on(c.server_info())?)) {
			Ok(i) => (text(&i.default_source_name), text(&i.default_sink_name)),
			Err(_) => (None, None),
		}
	}

	/// Every (mic, output) the user could pick: real devices only, never Orvo's own virtual
	/// mic and never the "monitor of ..." loopbacks of outputs.
	pub fn devices(&self) -> anyhow::Result<(Vec<Dev>, Vec<Dev>)> {
		let c = self.client.clone();
		let (sources, sinks) = bounded("list devices", move || Ok((block_on(c.list_sources())?, block_on(c.list_sinks())?)))?;
		let inputs = sources
			.into_iter()
			.filter(|s| s.monitor_of_sink_index.is_none())
			.map(|s| {
				let name = s.name.to_string_lossy().into_owned();
				Dev {
					label: text(&s.description).unwrap_or_else(|| name.clone()),
					name,
				}
			})
			.filter(|d| !our_device(&d.name) && !d.name.ends_with(".monitor"))
			.collect();
		let outputs = sinks
			.into_iter()
			.map(|s| {
				let name = s.name.to_string_lossy().into_owned();
				Dev {
					label: text(&s.description).unwrap_or_else(|| name.clone()),
					name,
				}
			})
			.filter(|d| !our_device(&d.name))
			.collect();
		Ok((inputs, outputs))
	}

	/// Whether the Orvo Mic and the output that feeds it both exist.
	pub fn virtual_mic_ready(&self) -> bool {
		let c = self.client.clone();
		let Ok((sources, sinks)) = bounded("list devices", move || Ok((block_on(c.list_sources())?, block_on(c.list_sinks())?))) else {
			return false;
		};
		sinks.iter().any(|s| s.name.to_bytes() == SINK_NAME.as_bytes()) && sources.iter().any(|s| s.name.to_bytes() == MIC_NAME.as_bytes())
	}

	/// Makes sure the Orvo Mic exists. Orvo Studio then plays into [`SINK_NAME`].
	///
	/// A new device must never become the system's default: if the sound server switched the
	/// default output or mic to ours, it is switched straight back.
	pub fn ensure_virtual_mic(&self) -> anyhow::Result<()> {
		if self.virtual_mic_ready() {
			self.keep_defaults(None, None);
			return Ok(());
		}
		let (mic_before, out_before) = self.defaults();
		// Left over from a run that did not close cleanly (half of the pair, for example).
		self.remove_virtual_mic();

		let quote = |s: &str| s.replace(' ', "\\ ");
		let sink = format!(
			"sink_name={SINK_NAME} channel_map=front-left,front-right rate={RATE} sink_properties=device.description=\"{}\"",
			quote(SINK_LABEL)
		);
		load_module("module-null-sink", &sink).map_err(|e| e.context("could not create the Orvo Mic"))?;
		let mic = format!(
			"master={SINK_NAME}.monitor source_name={MIC_NAME} channel_map=front-left,front-right source_properties=device.description=\"{}\"",
			quote(MIC_LABEL)
		);
		if let Err(e) = load_module("module-remap-source", &mic) {
			self.remove_virtual_mic();
			return Err(e.context("could not create the Orvo Mic"));
		}

		// Give the session manager a moment to react, then undo any change of defaults.
		let mut ready = false;
		for _ in 0..40 {
			std::thread::sleep(Duration::from_millis(50));
			ready = self.virtual_mic_ready();
			if ready {
				break;
			}
		}
		std::thread::sleep(Duration::from_millis(200));
		self.keep_defaults(mic_before, out_before);
		anyhow::ensure!(ready, "the Orvo Mic was created but did not appear");
		Ok(())
	}

	/// Puts the default mic and output back if they point at Orvo's virtual devices: to what
	/// they were before, or else to the first real device.
	fn keep_defaults(&self, mic_before: Option<String>, out_before: Option<String>) {
		let (mic_now, out_now) = self.defaults();
		let stolen = |now: &Option<String>| now.as_deref().map(our_device).unwrap_or(false);
		if !stolen(&mic_now) && !stolen(&out_now) {
			return;
		}
		let (inputs, outputs) = self.devices().unwrap_or_default();
		let real = |before: Option<String>, list: &[Dev]| before.filter(|b| !our_device(b)).or_else(|| list.first().map(|d| d.name.clone()));
		if stolen(&out_now)
			&& let Some(name) = real(out_before, &outputs)
		{
			let (c, n) = (self.client.clone(), cstr(&name));
			let _ = bounded("restore default output", move || Ok(block_on(c.set_default_sink(n))?));
			log::info!("soundboard: default output put back to {name}");
		}
		if stolen(&mic_now)
			&& let Some(name) = real(mic_before, &inputs)
		{
			let (c, n) = (self.client.clone(), cstr(&name));
			let _ = bounded("restore default mic", move || Ok(block_on(c.set_default_source(n))?));
			log::info!("soundboard: default mic put back to {name}");
		}
	}

	/// Removes the Orvo Mic and the output that feeds it. Safe to call when there is none.
	pub fn remove_virtual_mic(&self) {
		let c = self.client.clone();
		let Ok(modules) = bounded("list modules", move || Ok(block_on(c.list_modules())?)) else { return };
		// newest first, so a mic is removed before the output it listens to
		let mut ours: Vec<u32> = modules
			.iter()
			.filter(|m| {
				let name = m.name.to_string_lossy();
				let args = text(&m.argument).unwrap_or_default();
				(name == "module-null-sink" && args.contains(&format!("sink_name={SINK_NAME} "))) || (name == "module-remap-source" && args.contains(&format!("source_name={MIC_NAME} ")))
			})
			.map(|m| m.index)
			.collect();
		ours.sort_unstable_by(|a, b| b.cmp(a));
		for index in ours {
			if let Err(e) = unload_module(index) {
				log::warn!("soundboard: could not remove virtual mic part {index}: {e:#}");
			}
		}
	}

	/// Opens an output. `fill` is called from an audio thread with interleaved samples to fill.
	/// `device` is a server name, or `None` for whatever the system's default output is (and
	/// then the stream follows the default when the user changes it).
	pub fn open_output(&self, device: Option<&str>, channels: u8, label: &str, mut fill: impl FnMut(&mut [f32]) + Send + 'static) -> anyhow::Result<Stream> {
		// The server works out its block size as (target - 2 x request) / 2, so these two ask for
		// BLOCK_FRAMES while keeping a few blocks queued. With less queued, one late block is an
		// underrun, and the server answers underruns by adding delay that never goes away.
		let block = BLOCK_FRAMES * 4 * channels as u32;
		let params = protocol::PlaybackStreamParams {
			sample_spec: protocol::SampleSpec {
				format: protocol::SampleFormat::Float32Le,
				sample_rate: RATE,
				channels,
			},
			channel_map: channel_map(channels),
			sink_name: device.map(cstr),
			buffer_attr: protocol::stream::BufferAttr {
				max_length: u32::MAX,
				target_length: block * 6,
				pre_buffering: u32::MAX,
				minimum_request_length: block * 2,
				..Default::default()
			},
			props: stream_props(label),
			flags: protocol::stream::StreamFlags {
				adjust_latency: true,
				..Default::default()
			},
			..Default::default()
		};

		let closed = Arc::new(AtomicBool::new(false));
		let mut samples: Vec<f32> = Vec::new();
		let callback = move |buf: &mut [u8]| {
			let n = buf.len() / 4;
			samples.clear();
			samples.resize(n, 0.0);
			fill(&mut samples);
			for (bytes, s) in buf.chunks_exact_mut(4).zip(samples.iter()) {
				bytes.copy_from_slice(&s.to_le_bytes());
			}
			// a short tail (never a whole sample) is left silent
			for b in &mut buf[n * 4..] {
				*b = 0;
			}
			buf.len()
		};
		let client = self.client.clone();
		let stream = bounded("open output", move || Ok(block_on(client.create_playback_stream(params, callback.as_playback_source()))?))?;

		// The stream only runs while something drives it.
		let (driver, flag) = (stream.clone(), closed.clone());
		let worker = std::thread::Builder::new().name("orvo-audio-out".into()).spawn(move || {
			if let Err(e) = block_on(driver.play_all())
				&& !flag.load(Ordering::Relaxed)
			{
				log::warn!("soundboard output stream ended: {e}");
			}
		})?;
		Ok(Stream {
			inner: Mutex::new(Some(Inner::Play(stream))),
			worker: Some(worker),
			closed,
		})
	}

	/// Opens a mic. `on` is called from an audio thread with interleaved samples.
	/// `device` is a server name, or `None` for the system's default mic.
	pub fn open_input(&self, device: Option<&str>, channels: u8, label: &str, mut on: impl FnMut(&[f32]) + Send + 'static) -> anyhow::Result<Stream> {
		let block = BLOCK_FRAMES * 4 * channels as u32;
		let params = protocol::RecordStreamParams {
			sample_spec: protocol::SampleSpec {
				format: protocol::SampleFormat::Float32Le,
				sample_rate: RATE,
				channels,
			},
			channel_map: channel_map(channels),
			source_name: device.map(cstr),
			buffer_attr: protocol::stream::BufferAttr {
				max_length: u32::MAX,
				fragment_size: block,
				..Default::default()
			},
			props: stream_props(label),
			flags: protocol::stream::StreamFlags {
				adjust_latency: true,
				..Default::default()
			},
			..Default::default()
		};
		let frame = 4 * channels as usize;
		let mut pending: Vec<u8> = Vec::new();
		let mut samples: Vec<f32> = Vec::new();
		let sink = move |data: &[u8]| {
			// data may arrive cut in the middle of a frame: keep the rest for next time
			let bytes: &[u8] = if pending.is_empty() {
				data
			} else {
				pending.extend_from_slice(data);
				&pending
			};
			let whole = bytes.len() / frame * frame;
			samples.clear();
			samples.extend(bytes[..whole].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
			let rest = bytes[whole..].to_vec();
			if !samples.is_empty() {
				on(&samples);
			}
			pending = rest;
		};
		let client = self.client.clone();
		let stream = bounded("open mic", move || Ok(block_on(client.create_record_stream(params, sink))?))?;
		Ok(Stream {
			inner: Mutex::new(Some(Inner::Rec(stream))),
			worker: None,
			closed: Arc::new(AtomicBool::new(false)),
		})
	}
}

fn channel_map(channels: u8) -> protocol::ChannelMap {
	match channels {
		1 => protocol::ChannelMap::mono(),
		_ => protocol::ChannelMap::stereo(),
	}
}

fn stream_props(label: &str) -> protocol::Props {
	let mut props = protocol::Props::new();
	props.set(protocol::Prop::MediaName, cstr(label));
	props.set(protocol::Prop::ApplicationName, cstr(APP_NAME));
	props.set(protocol::Prop::ApplicationIconName, cstr("orvo-studio"));
	props
}

enum Inner {
	Play(pulseaudio::PlaybackStream),
	Rec(pulseaudio::RecordStream),
}

/// An open stream. Dropping it closes it.
pub struct Stream {
	inner: Mutex<Option<Inner>>,
	worker: Option<JoinHandle<()>>,
	closed: Arc<AtomicBool>,
}

impl Drop for Stream {
	fn drop(&mut self) {
		self.closed.store(true, Ordering::Relaxed);
		match self.inner.lock().ok().and_then(|mut i| i.take()) {
			Some(Inner::Play(stream)) => {
				// queue the delete; the driver thread then finishes by itself
				let _ = stream.delete().now_or_never();
			}
			Some(Inner::Rec(stream)) => {
				let _ = stream.delete().now_or_never();
			}
			None => {}
		}
		if let Some(worker) = self.worker.take() {
			// never wait for ever on a hung server
			let (tx, rx) = mpsc::channel();
			let _ = std::thread::Builder::new().name("orvo-audio-join".into()).spawn(move || {
				let _ = worker.join();
				let _ = tx.send(());
			});
			let _ = rx.recv_timeout(Duration::from_millis(500));
		}
	}
}

// ---- loading and unloading server modules -------------------------------------------------
//
// The client library has no call for these, so they go over a short connection of their own,
// spoken with the library's protocol types.

struct Control {
	socket: BufReader<UnixStream>,
	version: u16,
	seq: u32,
}

impl Control {
	fn open() -> anyhow::Result<Control> {
		let path = pulseaudio::socket_path_from_env().ok_or_else(|| anyhow::anyhow!("no sound server"))?;
		let socket = UnixStream::connect(path)?;
		socket.set_read_timeout(Some(TIMEOUT))?;
		socket.set_write_timeout(Some(TIMEOUT))?;
		let mut control = Control {
			socket: BufReader::new(socket),
			version: protocol::MAX_VERSION,
			seq: 0,
		};
		let cookie = pulseaudio::cookie_path_from_env().and_then(|p| std::fs::read(p).ok()).unwrap_or_default();
		let auth: protocol::AuthReply = control.ask(protocol::Command::Auth(protocol::AuthParams {
			version: protocol::MAX_VERSION,
			supports_shm: false,
			supports_memfd: false,
			cookie,
		}))?;
		control.version = protocol::MAX_VERSION.min(auth.version);
		let mut props = protocol::Props::new();
		props.set(protocol::Prop::ApplicationName, cstr(APP_NAME));
		let _: protocol::SetClientNameReply = control.ask(protocol::Command::SetClientName(props))?;
		Ok(control)
	}

	fn send(&mut self, command: protocol::Command) -> anyhow::Result<u32> {
		let seq = self.seq;
		self.seq += 1;
		protocol::write_command_message(self.socket.get_mut(), seq, &command, self.version)?;
		Ok(seq)
	}

	fn ask<R: protocol::CommandReply>(&mut self, command: protocol::Command) -> anyhow::Result<R> {
		let seq = self.send(command)?;
		let (got, reply) = protocol::read_reply_message::<R>(&mut self.socket, self.version)?;
		anyhow::ensure!(got == seq, "sound server answered out of order");
		Ok(reply)
	}
}

fn load_module(name: &str, arguments: &str) -> anyhow::Result<u32> {
	let mut control = Control::open()?;
	let reply: protocol::LookupReply = control
		.ask(protocol::Command::LoadModule(protocol::LoadModuleParams {
			name: cstr(name),
			arguments: Some(cstr(arguments)),
		}))
		.map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
	Ok(reply.0)
}

fn unload_module(index: u32) -> anyhow::Result<()> {
	let mut control = Control::open()?;
	let seq = control.send(protocol::Command::UnloadModule(index))?;
	let got = protocol::read_ack_message(&mut control.socket)?;
	anyhow::ensure!(got == seq, "sound server answered out of order");
	Ok(())
}
