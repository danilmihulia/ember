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
use cpal::{BufferSize, FromSample, SampleFormat, SizedSample, StreamConfig};

use crate::engine::{Engine, PlayMode, Update};
use crate::project::Project;

pub const MAX_METER_TRACKS: usize = 64;
const CMD_QUEUE: usize = 1024;
const GARBAGE_QUEUE: usize = 64;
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
    /// Snapshot the engine runs after all queued updates (to diff against).
    sent: Project,
    pub sample_rate: u32,
    pub buffer_size: Option<u32>,
    pub device_name: String,
}

impl AudioHandle {
    /// Open the default output device and start the stream.
    pub fn start(project: Project) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or("no audio output device")?;
        let device_name = device.id().map(|d| d.to_string()).unwrap_or_else(|_| "default".into());
        let supported = device.default_output_config().map_err(|e| e.to_string())?;
        let format = supported.sample_format();
        let base: StreamConfig = supported.into();
        let sample_rate = base.sample_rate;

        // Try a small fixed buffer for low latency; fall back to the device default.
        let mut last_err = String::new();
        for buffer in [BufferSize::Fixed(PREFERRED_BUFFER), BufferSize::Default] {
            let config = StreamConfig { buffer_size: buffer, ..base };
            let (tx, rx) = rtrb::RingBuffer::<Command>::new(CMD_QUEUE);
            let (gtx, grx) = rtrb::RingBuffer::<Box<Update>>::new(GARBAGE_QUEUE);
            let shared = Arc::new(Shared::new());
            let engine = Engine::new(project.clone(), sample_rate as f32);
            let built = match format {
                SampleFormat::F32 => build::<f32>(&device, &config, engine, rx, gtx, shared.clone()),
                SampleFormat::I16 => build::<i16>(&device, &config, engine, rx, gtx, shared.clone()),
                SampleFormat::I32 => build::<i32>(&device, &config, engine, rx, gtx, shared.clone()),
                SampleFormat::F64 => build::<f64>(&device, &config, engine, rx, gtx, shared.clone()),
                other => Err(format!("unsupported sample format {other}")),
            };
            match built {
                Ok(stream) => {
                    stream.play().map_err(|e| e.to_string())?;
                    let buffer_size = match buffer {
                        BufferSize::Fixed(n) => Some(n),
                        BufferSize::Default => None,
                    };
                    return Ok(Self { _stream: stream, tx, garbage: grx, shared, sent: project, sample_rate, buffer_size, device_name });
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

    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    /// Output latency of one buffer, ms (when the buffer size is known).
    pub fn latency_ms(&self) -> Option<f32> {
        self.buffer_size.map(|b| b as f32 * 1000.0 / self.sample_rate as f32)
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    mut engine: Engine,
    mut rx: rtrb::Consumer<Command>,
    mut garbage: rtrb::Producer<Box<Update>>,
    shared: Arc<Shared>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    let sr = config.sample_rate as f64;
    let mut l = vec![0.0f32; SCRATCH];
    let mut r = vec![0.0f32; SCRATCH];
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
                    }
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
            move |_err| {
                err_shared.stream_errors.fetch_add(1, Ordering::Relaxed);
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
