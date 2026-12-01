//! Realtime audio output via cpal.
//!
//! The UI thread talks to the audio thread only through:
//! * a lock-free SPSC ring of `Command`s (UI -> audio),
//! * a lock-free ring returning old project snapshots (audio -> UI) so that
//!   freeing memory never happens on the audio thread,
//! * atomics in `Shared` for transport position, meters and CPU load.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, FromSample, SampleFormat, SizedSample, StreamConfig, SupportedBufferSize};
use serde::{Deserialize, Serialize};

use crate::engine::{Engine, PlayMode, Update};
use crate::midi::{MidiMsg, MidiRouter, Played};
use crate::project::Project;

pub const MAX_METER_TRACKS: usize = 64;
const CMD_QUEUE: usize = 1024;
const GARBAGE_QUEUE: usize = 64;
const MIDI_QUEUE: usize = 1024;
const SCRATCH: usize = 8192;
const PREFERRED_BUFFER: u32 = 256;

pub enum Command {
    /// Build with `AudioHandle::send_project` (prepares runtime state off-thread).
    SetProject(Box<Update>),
    Play,
    Pause,
    Stop,
    SetMode(PlayMode),
    Seek(f64),
    LiveNote { channel: u32, key: u8, vel: f32, on: bool },
    Panic,
    /// Short 440 Hz beep at -12 dBFS to check the output.
    TestTone,
}

/// User's audio device choice. `None` = system default. Persisted by the app.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    pub output_device: Option<String>,
    pub input_device: Option<String>,
    pub sample_rate: Option<u32>,
    pub buffer_size: Option<u32>,
    /// MIDI input ports the user switched off (by name). All others are used.
    pub midi_disabled: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    /// Stable id string (pass back in `AudioConfig`).
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub channels: u16,
    pub sample_rates: Vec<u32>,
    pub buffer_range: Option<(u32, u32)>,
}

const COMMON_RATES: [u32; 6] = [44100, 48000, 88200, 96000, 176400, 192000];

fn describe(dev: &cpal::Device, default_id: &Option<String>, input: bool) -> Option<DeviceInfo> {
    let id = dev.id().ok()?.to_string();
    let name = dev.description().map(|d| d.name().to_string()).unwrap_or_else(|_| id.clone());
    let ranges: Vec<cpal::SupportedStreamConfigRange> = if input {
        dev.supported_input_configs().ok()?.collect()
    } else {
        dev.supported_output_configs().ok()?.collect()
    };
    if ranges.is_empty() {
        return None;
    }
    let mut rates: Vec<u32> = COMMON_RATES.iter().copied().filter(|r| ranges.iter().any(|c| c.min_sample_rate() <= *r && *r <= c.max_sample_rate())).collect();
    rates.dedup();
    let channels = ranges.iter().map(|c| c.channels()).max().unwrap_or(2);
    let buffer_range = ranges.iter().find_map(|c| match c.buffer_size() {
        SupportedBufferSize::Range { min, max } => Some((*min, *max)),
        _ => None,
    });
    Some(DeviceInfo { is_default: default_id.as_deref() == Some(id.as_str()), id, name, channels, sample_rates: rates, buffer_range })
}

/// All output devices of the default host.
pub fn list_outputs() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    let def = host.default_output_device().and_then(|d| d.id().ok()).map(|i| i.to_string());
    host.output_devices().map(|ds| ds.filter_map(|d| describe(&d, &def, false)).collect()).unwrap_or_default()
}

/// All input devices (microphones, interfaces) of the default host.
pub fn list_inputs() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    let def = host.default_input_device().and_then(|d| d.id().ok()).map(|i| i.to_string());
    host.input_devices().map(|ds| ds.filter_map(|d| describe(&d, &def, true)).collect()).unwrap_or_default()
}

fn find_device(host: &cpal::Host, id: &str, input: bool) -> Option<cpal::Device> {
    let parsed: cpal::DeviceId = id.parse().ok()?;
    let dev = host.device_by_id(&parsed)?;
    // Make sure it still supports the direction we need.
    let ok = if input { dev.supported_input_configs().map(|mut c| c.next().is_some()).unwrap_or(false) } else { dev.supported_output_configs().map(|mut c| c.next().is_some()).unwrap_or(false) };
    ok.then_some(dev)
}

#[derive(Default)]
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed)
    }
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
}

/// State the audio thread publishes for the UI.
pub struct Shared {
    pub playing: AtomicBool,
    pos_ticks: AtomicU64,
    /// [peak_l, peak_r, gain_reduction_db] per mixer track.
    pub meters: Vec<[AtomicF32; 3]>,
    /// Fraction of the buffer period spent rendering (0..1+).
    pub cpu_load: AtomicF32,
    pub callbacks: AtomicU64,
    pub stream_errors: AtomicU64,
    /// Set when the output device disappeared (unplugged); the app should restart audio.
    pub device_lost: AtomicBool,
    /// Channel id that MIDI keyboards play (`u32::MAX` = none).
    pub midi_target: AtomicU32,
}

impl Shared {
    fn new() -> Self {
        Self {
            playing: AtomicBool::new(false),
            pos_ticks: AtomicU64::new(0),
            meters: (0..MAX_METER_TRACKS).map(|_| Default::default()).collect(),
            cpu_load: AtomicF32::default(),
            callbacks: AtomicU64::new(0),
            stream_errors: AtomicU64::new(0),
            device_lost: AtomicBool::new(false),
            midi_target: AtomicU32::new(u32::MAX),
        }
    }

    pub fn position(&self) -> f64 {
        f64::from_bits(self.pos_ticks.load(Ordering::Relaxed))
    }

    pub fn meter(&self, track: usize) -> (f32, f32, f32) {
        self.meters.get(track).map(|m| (m[0].get(), m[1].get(), m[2].get())).unwrap_or_default()
    }
}

pub struct AudioHandle {
    _stream: cpal::Stream,
    tx: rtrb::Producer<Command>,
    garbage: rtrb::Consumer<Box<Update>>,
    shared: Arc<Shared>,
    midi_tx: Option<rtrb::Producer<MidiMsg>>,
    played: rtrb::Consumer<Played>,
    /// Snapshot the engine runs after all queued updates (to diff against).
    sent: Project,
    pub sample_rate: u32,
    pub buffer_size: Option<u32>,
    pub device_name: String,
    /// True when the requested device was missing and the default was used.
    pub fell_back: bool,
}

impl AudioHandle {
    /// Open the default output device and start the stream.
    pub fn start(project: Project) -> Result<Self, String> {
        Self::start_with(project, &AudioConfig::default())
    }

    /// Open the configured device (falls back to the system default if it is gone).
    pub fn start_with(project: Project, cfg: &AudioConfig) -> Result<Self, String> {
        let host = cpal::default_host();
        let wanted = cfg.output_device.as_deref().and_then(|id| find_device(&host, id, false));
        let fell_back = cfg.output_device.is_some() && wanted.is_none();
        let device = match wanted {
            Some(d) => d,
            None => host.default_output_device().ok_or("no audio output device")?,
        };
        let device_name = device.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "default".into());
        let mut supported = device.default_output_config().map_err(|e| e.to_string())?;
        if let Some(rate) = cfg.sample_rate {
            if let Ok(ranges) = device.supported_output_configs() {
                if let Some(r) = ranges
                    .filter(|r| r.sample_format() == supported.sample_format() && r.channels() == supported.channels())
                    .find(|r| r.min_sample_rate() <= rate && rate <= r.max_sample_rate())
                {
                    supported = r.with_sample_rate(rate);
                }
            }
        }
        let format = supported.sample_format();
        let base: StreamConfig = supported.into();
        let sample_rate = base.sample_rate;
        let preferred = cfg.buffer_size.unwrap_or(PREFERRED_BUFFER);

        // Try the requested fixed buffer for low latency; fall back to the device default.
        let mut last_err = String::new();
        for buffer in [BufferSize::Fixed(preferred), BufferSize::Default] {
            let config = StreamConfig { buffer_size: buffer, ..base };
            let (tx, rx) = rtrb::RingBuffer::<Command>::new(CMD_QUEUE);
            let (gtx, grx) = rtrb::RingBuffer::<Box<Update>>::new(GARBAGE_QUEUE);
            let (mtx, mrx) = rtrb::RingBuffer::<MidiMsg>::new(MIDI_QUEUE);
            let (ptx, prx) = rtrb::RingBuffer::<Played>::new(MIDI_QUEUE);
            let shared = Arc::new(Shared::new());
            let engine = Engine::new(project.clone(), sample_rate as f32);
            let io = Io { rx, garbage: gtx, midi: mrx, played: ptx, shared: shared.clone() };
            let built = match format {
                SampleFormat::F32 => build::<f32>(&device, &config, engine, io),
                SampleFormat::I16 => build::<i16>(&device, &config, engine, io),
                SampleFormat::I32 => build::<i32>(&device, &config, engine, io),
                SampleFormat::F64 => build::<f64>(&device, &config, engine, io),
                other => Err(format!("unsupported sample format {other}")),
            };
            match built {
                Ok(stream) => {
                    stream.play().map_err(|e| e.to_string())?;
                    let buffer_size = match buffer {
                        BufferSize::Fixed(n) => Some(n),
                        BufferSize::Default => None,
                    };
                    return Ok(Self { _stream: stream, tx, garbage: grx, shared, midi_tx: Some(mtx), played: prx, sent: project, sample_rate, buffer_size, device_name, fell_back });
                }
                Err(e) => last_err = e,
            }
        }
        Err(last_err)
    }

    /// Queue a command. Returns false if the queue is full (command dropped).
    pub fn send(&mut self, cmd: Command) -> bool {
        self.tx.push(cmd).is_ok()
    }

    /// Send a new project snapshot. Runtime objects for new channels/effects are
    /// allocated here (UI thread), never on the audio thread.
    pub fn send_project(&mut self, project: Project) -> bool {
        let upd = Update::new(project.clone(), Some(&self.sent), self.sample_rate as f32);
        if self.tx.push(Command::SetProject(upd)).is_ok() {
            self.sent = project;
            true
        } else {
            false
        }
    }

    /// Free old project snapshots returned by the audio thread. Call once per UI frame.
    pub fn collect_garbage(&mut self) {
        while let Ok(old) = self.garbage.pop() {
            drop(old);
        }
    }

    /// The producer for MIDI input (hand it to `MidiHub::set_sink`). Once per stream.
    pub fn take_midi_input(&mut self) -> Option<rtrb::Producer<MidiMsg>> {
        self.midi_tx.take()
    }

    /// Notes played from MIDI since the last call (for recording / display).
    pub fn poll_played(&mut self, out: &mut Vec<Played>) {
        while let Ok(p) = self.played.pop() {
            out.push(p);
        }
    }

    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    /// Output latency of one buffer, ms (when the buffer size is known).
    pub fn latency_ms(&self) -> Option<f32> {
        self.buffer_size.map(|b| b as f32 * 1000.0 / self.sample_rate as f32)
    }
}

/// Everything the audio callback owns besides the engine.
struct Io {
    rx: rtrb::Consumer<Command>,
    garbage: rtrb::Producer<Box<Update>>,
    midi: rtrb::Consumer<MidiMsg>,
    played: rtrb::Producer<Played>,
    shared: Arc<Shared>,
}

fn build<T>(device: &cpal::Device, config: &StreamConfig, mut engine: Engine, io: Io) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    let sr = config.sample_rate as f64;
    let mut l = vec![0.0f32; SCRATCH];
    let mut r = vec![0.0f32; SCRATCH];
    let Io { mut rx, mut garbage, mut midi, mut played, shared } = io;
    let mut router = MidiRouter::default();
    let err_shared = shared.clone();
    let stream = device
        .build_output_stream(
            config.clone(),
            move |data: &mut [T], _info: &cpal::OutputCallbackInfo| {
                let t0 = Instant::now();
                while let Ok(cmd) = rx.pop() {
                    match cmd {
                        Command::SetProject(p) => {
                            let old = engine.apply(p);
                            // If the UI is not draining, leak rather than free here.
                            if let Err(rtrb::PushError::Full(old)) = garbage.push(old) {
                                std::mem::forget(old);
                            }
                        }
                        Command::Play => engine.play(),
                        Command::Pause => engine.pause(),
                        Command::Stop => engine.stop(),
                        Command::SetMode(m) => engine.set_mode(m),
                        Command::Seek(t) => engine.seek(t),
                        Command::LiveNote { channel, key, vel, on } => engine.live_note(channel, key, vel, on),
                        Command::Panic => engine.panic(),
                        Command::TestTone => engine.test_tone(),
                    }
                }
                let target = shared.midi_target.load(Ordering::Relaxed);
                while let Ok(msg) = midi.pop() {
                    let tick = engine.position();
                    router.route(msg, target, |channel, key, vel, on| {
                        engine.live_note(channel, key, vel, on);
                        let _ = played.push(Played { channel, key, vel, on, tick });
                    });
                }
                let frames = data.len() / channels.max(1);
                let mut done = 0;
                while done < frames {
                    let n = (frames - done).min(SCRATCH);
                    engine.render(&mut l[..n], &mut r[..n]);
                    for i in 0..n {
                        let frame = &mut data[(done + i) * channels..(done + i + 1) * channels];
                        for (c, s) in frame.iter_mut().enumerate() {
                            let v = match c {
                                0 => l[i],
                                1 => r[i],
                                _ => 0.0,
                            };
                            *s = T::from_sample(if channels == 1 { (l[i] + r[i]) * 0.5 } else { v });
                        }
                    }
                    done += n;
                }
                // Publish state.
                shared.playing.store(engine.is_playing(), Ordering::Relaxed);
                shared.pos_ticks.store(engine.position().to_bits(), Ordering::Relaxed);
                for (i, m) in engine.meters().iter().take(MAX_METER_TRACKS).enumerate() {
                    let slot = &shared.meters[i];
                    // Peak-hold with decay is done in the UI; publish the max since last read.
                    slot[0].set(slot[0].get().max(m.peak_l));
                    slot[1].set(slot[1].get().max(m.peak_r));
                    slot[2].set(m.gain_reduction_db);
                }
                let period = frames as f64 / sr;
                if period > 0.0 {
                    shared.cpu_load.set((t0.elapsed().as_secs_f64() / period) as f32);
                }
                shared.callbacks.fetch_add(1, Ordering::Relaxed);
            },
            move |err: cpal::Error| {
                err_shared.stream_errors.fetch_add(1, Ordering::Relaxed);
                if matches!(err.kind(), cpal::ErrorKind::DeviceNotAvailable) {
                    err_shared.device_lost.store(true, Ordering::Relaxed);
                }
            },
            None,
        )
        .map_err(|e| e.to_string())?;
    Ok(stream)
}

impl Shared {
    /// UI reads a meter and resets it, so the audio thread publishes a fresh max.
    pub fn take_meter(&self, track: usize) -> (f32, f32, f32) {
        match self.meters.get(track) {
            Some(m) => {
                let v = (m[0].get(), m[1].get(), m[2].get());
                m[0].set(0.0);
                m[1].set(0.0);
                v
            }
            None => (0.0, 0.0, 0.0),
        }
    }
}
