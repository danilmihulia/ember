//! The audio engine: sequencer + instruments + mixer.
//!
//! `Engine::render` is called from the audio thread (or offline). It does not
//! lock or do I/O. It allocates only in `set_project` when the project's
//! *structure* changes (channel/effect added or its type changed); parameter
//! edits are allocation-free.

use ember_dsp::effects::{EffectKind, EffectRt, FxContext};
use ember_dsp::instruments::{bass808::Bass808, chop::Chopper, drum::Drum, synth::Synth, wave::WaveSynth};
use ember_dsp::util::{db_to_gain, pan_gains};

use crate::project::{Instrument, InstrumentKind, Project, STEP_TICKS};

pub const MAX_BLOCK: usize = 1024;
const MAX_EVENTS: usize = 2048;
const MAX_PENDING_OFFS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayMode {
    /// Loop one pattern (by id).
    Pattern(u32),
    /// Play the playlist arrangement.
    Song,
}

enum InstRt {
    Synth(Synth),
    Bass(Bass808),
    Drum(Drum),
    Wave(Box<WaveSynth>),
    Chop(Box<Chopper>),
}

impl InstRt {
    fn new(kind: InstrumentKind, sr: f32) -> Self {
        match kind {
            InstrumentKind::Synth => InstRt::Synth(Synth::new(sr)),
            InstrumentKind::Bass808 => InstRt::Bass(Bass808::new(sr)),
            InstrumentKind::Drum => InstRt::Drum(Drum::new(sr)),
            InstrumentKind::Wave => InstRt::Wave(Box::new(WaveSynth::new(sr))),
            InstrumentKind::Chop => InstRt::Chop(Box::new(Chopper::new(sr))),
        }
    }

    fn kind(&self) -> InstrumentKind {
        match self {
            InstRt::Synth(_) => InstrumentKind::Synth,
            InstRt::Bass(_) => InstrumentKind::Bass808,
            InstRt::Drum(_) => InstrumentKind::Drum,
            InstRt::Wave(_) => InstrumentKind::Wave,
            InstRt::Chop(_) => InstrumentKind::Chop,
        }
    }

    fn note_on(&mut self, inst: &Instrument, key: u8, vel: f32, slide: bool) {
        match (self, inst) {
            (InstRt::Synth(s), Instrument::Synth(p)) => s.note_on(p, key, vel, slide),
            (InstRt::Bass(b), Instrument::Bass808(p)) => b.note_on(p, key, vel, slide),
            (InstRt::Wave(w), Instrument::Wave(p)) => w.note_on(p, key, vel, slide),
            (InstRt::Chop(c), Instrument::Chop(ci)) => {
                if let Some(data) = &ci.data {
                    c.note_on(&ci.params, data, key, vel)
                }
            }
            (InstRt::Drum(d), Instrument::Drum(di)) => {
                if let Some(data) = &di.data {
                    d.note_on(&di.params, data, key, vel)
                }
            }
            _ => {}
        }
    }

    fn note_off(&mut self, inst: &Instrument, key: u8) {
        match (self, inst) {
            (InstRt::Synth(s), Instrument::Synth(p)) => s.note_off(p, key),
            (InstRt::Bass(b), _) => b.note_off(key),
            (InstRt::Wave(w), Instrument::Wave(p)) => w.note_off(p, key),
            (InstRt::Chop(c), Instrument::Chop(ci)) => c.note_off(&ci.params, key),
            _ => {} // drums are one-shots
        }
    }

    fn all_off(&mut self) {
        match self {
            InstRt::Synth(s) => s.all_off(),
            InstRt::Bass(b) => b.all_off(),
            InstRt::Wave(w) => w.all_off(),
            InstRt::Chop(c) => c.all_off(),
            InstRt::Drum(_) => {}
        }
    }

    fn panic(&mut self) {
        match self {
            InstRt::Synth(s) => s.panic(),
            InstRt::Bass(b) => b.panic(),
            InstRt::Drum(d) => d.panic(),
            InstRt::Wave(w) => w.panic(),
            InstRt::Chop(c) => c.panic(),
        }
    }

    fn process(&mut self, inst: &Instrument, bpm: f32, l: &mut [f32], r: &mut [f32]) {
        match (self, inst) {
            (InstRt::Synth(s), Instrument::Synth(p)) => s.process(p, l, r),
            (InstRt::Wave(w), Instrument::Wave(p)) => {
                w.set_tempo(bpm);
                w.process(p, l, r)
            }
            (InstRt::Chop(c), Instrument::Chop(ci)) => {
                if let Some(data) = &ci.data {
                    c.process(&ci.params, data, l, r)
                }
            }
            (InstRt::Bass(b), Instrument::Bass808(p)) => b.process(p, l, r),
            (InstRt::Drum(d), Instrument::Drum(di)) => {
                if let Some(data) = &di.data {
                    d.process(&di.params, data, l, r)
                }
            }
            _ => {}
        }
    }
}

const MAX_FX_PER_TRACK: usize = 16;
const MAX_CHANNELS: usize = 512;
const MAX_TRACKS: usize = 256;

struct ChanRt {
    id: u32,
    inst: InstRt,
    l: Vec<f32>,
    r: Vec<f32>,
    gain: (f32, f32),
}

impl ChanRt {
    fn new(ch: &crate::project::Channel, sr: f32) -> Self {
        ChanRt { id: ch.id, inst: InstRt::new(ch.instrument.kind(), sr), l: vec![0.0; MAX_BLOCK], r: vec![0.0; MAX_BLOCK], gain: fader(ch.volume_db, ch.pan, !ch.mute) }
    }
}

struct FxRt {
    id: u32,
    fx: EffectRt,
}

struct TrackRt {
    id: u32,
    fx: Vec<FxRt>,
    /// Second fx vector, swapped with `fx` when the chain changes (no allocation).
    fx_spare: Vec<FxRt>,
    in_l: Vec<f32>,
    in_r: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    gain: (f32, f32),
}

impl TrackRt {
    fn new(t: &crate::project::MixerTrack) -> Self {
        TrackRt {
            id: t.id,
            fx: Vec::with_capacity(MAX_FX_PER_TRACK),
            fx_spare: Vec::with_capacity(MAX_FX_PER_TRACK),
            in_l: vec![0.0; MAX_BLOCK],
            in_r: vec![0.0; MAX_BLOCK],
            out_l: vec![0.0; MAX_BLOCK],
            out_r: vec![0.0; MAX_BLOCK],
            gain: fader(t.volume_db, t.pan, !t.mute),
        }
    }
}

/// A project change prepared OFF the audio thread.
///
/// Holds the new snapshot plus pre-built runtime objects for every channel,
/// effect and mixer track that the engine does not have yet, and pre-sized
/// "trash" vectors that receive whatever the engine drops. The engine sends
/// the same box back, so all allocation and freeing happens on the caller's thread.
pub struct Update {
    project: Box<Project>,
    chans: Vec<ChanRt>,
    fx: Vec<FxRt>,
    tracks: Vec<TrackRt>,
    trash_chans: Vec<ChanRt>,
    trash_fx: Vec<FxRt>,
    trash_tracks: Vec<TrackRt>,
    /// Track processing order (senders before their targets).
    order: Vec<usize>,
}

impl Update {
    /// `prev` = the snapshot the engine currently runs (the last one sent).
    pub fn new(next: Project, prev: Option<&Project>, sample_rate: f32) -> Box<Update> {
        let has_chan = |id: u32, k: InstrumentKind| prev.is_some_and(|p| p.channels.iter().any(|c| c.id == id && c.instrument.kind() == k));
        let has_fx = |id: u32, k: EffectKind| prev.is_some_and(|p| p.mixer.iter().flat_map(|t| &t.effects).any(|f| f.id == id && f.params.kind() == k));
        let has_track = |id: u32| prev.is_some_and(|p| p.mixer.iter().any(|t| t.id == id));
        let chans: Vec<ChanRt> = next.channels.iter().filter(|c| !has_chan(c.id, c.instrument.kind())).map(|c| ChanRt::new(c, sample_rate)).collect();
        let fx: Vec<FxRt> = next
            .mixer
            .iter()
            .flat_map(|t| &t.effects)
            .filter(|f| !has_fx(f.id, f.params.kind()))
            .map(|f| FxRt { id: f.id, fx: EffectRt::new(f.params.kind(), sample_rate) })
            .collect();
        let tracks: Vec<TrackRt> = next.mixer.iter().filter(|t| !has_track(t.id)).map(TrackRt::new).collect();
        let prev_chans = prev.map(|p| p.channels.len()).unwrap_or(0);
        let prev_fx = prev.map(|p| p.mixer.iter().map(|t| t.effects.len()).sum()).unwrap_or(0);
        let prev_tracks = prev.map(|p| p.mixer.len()).unwrap_or(0);
        Box::new(Update {
            trash_chans: Vec::with_capacity(prev_chans + chans.len()),
            trash_fx: Vec::with_capacity(prev_fx + fx.len()),
            trash_tracks: Vec::with_capacity(prev_tracks + tracks.len()),
            order: next.mixer_order(),
            project: Box::new(next),
            chans,
            fx,
            tracks,
        })
    }

    /// Analyzers of the effects created by this update: (effect id, tap).
    pub fn spectrum_taps(&self) -> Vec<(u32, std::sync::Arc<ember_dsp::effects::SpectrumTap>)> {
        self.fx.iter().filter_map(|f| f.fx.spectrum().map(|t| (f.id, t))).collect()
    }

    /// After the engine applied it: the project that was replaced.
    pub fn old_project(&self) -> &Project {
        &self.project
    }
}

#[derive(Clone, Copy)]
enum EvKind {
    On { key: u8, vel: f32, slide: bool },
    Off { key: u8 },
}

#[derive(Clone, Copy)]
struct Ev {
    offset: usize,
    chan: usize,
    kind: EvKind,
}

#[derive(Clone, Copy)]
struct PendingOff {
    chan_id: u32,
    key: u8,
    /// In `elapsed` ticks.
    at: f64,
}

/// Per-track meter values, updated every block.
#[derive(Clone, Copy, Debug, Default)]
pub struct TrackMeter {
    pub peak_l: f32,
    pub peak_r: f32,
    pub gain_reduction_db: f32,
}

/// Sound-browser audition level (-6 dB: samples are often mastered loud).
const PREVIEW_GAIN: f32 = 0.5;

pub struct Engine {
    sr: f32,
    project: Box<Project>,
    chans: Vec<ChanRt>,
    chans_spare: Vec<ChanRt>,
    tracks: Vec<TrackRt>,
    tracks_spare: Vec<TrackRt>,
    /// Insert-track processing order (from the last update).
    order: Vec<usize>,
    /// Stem export: only this track reaches the master (0 = sources routed
    /// straight to the master). Other tracks still run and feed their sends.
    stem: Option<usize>,
    /// Runtime objects that had to be allocated on the engine thread
    /// (should stay 0 when updates come through `Update::new`).
    rt_allocs: u64,
    // Transport
    playing: bool,
    mode: PlayMode,
    /// Position inside the loop, in ticks.
    pos: f64,
    /// Monotonic ticks since play started (for note-offs across loop wraps).
    elapsed: f64,
    pending: Vec<PendingOff>,
    events: Vec<Ev>,
    sc_l: Vec<f32>,
    sc_r: Vec<f32>,
    meters: Vec<TrackMeter>,
    master_peak: (f32, f32),
    /// Remaining samples / phase of the output test tone.
    tone_left: usize,
    /// Sound-browser audition: sample and read position (frames).
    preview: Option<(std::sync::Arc<ember_dsp::sample::SampleData>, f64)>,
    tone_phase: f32,
    // Metronome / count-in (heard live, never in exports).
    metronome: bool,
    count_in: f64,
    count_in_total: f64,
    click_at: [(usize, bool); 8],
    clicks: usize,
    click_left: usize,
    click_phase: f32,
    click_freq: f32,
    /// While recording, the song does not wrap at its end (no loop region).
    recording: bool,
    // Live audio input for this block (monitoring).
    inp_l: Vec<f32>,
    inp_r: Vec<f32>,
    inp_len: usize,
    /// Loudness of the master output (what you hear, before metronome/test tone).
    loud: ember_dsp::loudness::LoudnessMeter,
    loud_steps: usize,
    loud_integrated: f64,
}

const CLICK_SECS: f32 = 0.03;

impl Engine {
    pub fn new(project: Project, sample_rate: f32) -> Self {
        let mode = PlayMode::Pattern(project.patterns.first().map(|p| p.id).unwrap_or(0));
        let mut e = Engine {
            sr: sample_rate,
            project: Box::new(Project::empty()),
            chans: Vec::with_capacity(MAX_CHANNELS),
            chans_spare: Vec::with_capacity(MAX_CHANNELS),
            tracks: Vec::with_capacity(MAX_TRACKS),
            tracks_spare: Vec::with_capacity(MAX_TRACKS),
            order: Vec::new(),
            stem: None,
            rt_allocs: 0,
            playing: false,
            mode,
            pos: 0.0,
            elapsed: 0.0,
            pending: Vec::with_capacity(MAX_PENDING_OFFS),
            events: Vec::with_capacity(MAX_EVENTS),
            sc_l: vec![0.0; MAX_BLOCK],
            sc_r: vec![0.0; MAX_BLOCK],
            meters: Vec::with_capacity(MAX_TRACKS),
            master_peak: (0.0, 0.0),
            tone_left: 0,
            preview: None,
            tone_phase: 0.0,
            metronome: false,
            count_in: 0.0,
            count_in_total: 0.0,
            click_at: [(0, false); 8],
            clicks: 0,
            click_left: 0,
            click_phase: 0.0,
            click_freq: 1000.0,
            recording: false,
            inp_l: vec![0.0; MAX_BLOCK],
            inp_r: vec![0.0; MAX_BLOCK],
            inp_len: 0,
            loud: ember_dsp::loudness::LoudnessMeter::new(sample_rate),
            loud_steps: 0,
            loud_integrated: f64::NEG_INFINITY,
        };
        e.set_project(Box::new(project));
        e
    }

    pub fn sample_rate(&self) -> f32 {
        self.sr
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    /// Convenience for offline use: prepares and applies an update here.
    pub fn set_project(&mut self, project: Box<Project>) -> Box<Project> {
        let prev = (*self.project).clone();
        let upd = Update::new(*project, Some(&prev), self.sr);
        let done = self.apply(upd);
        done.project
    }

    /// Analyzers of all running effects: (effect id, tap).
    pub fn spectrum_taps(&self) -> Vec<(u32, std::sync::Arc<ember_dsp::effects::SpectrumTap>)> {
        self.tracks.iter().flat_map(|t| t.fx.iter()).filter_map(|f| f.fx.spectrum().map(|t| (f.id, t))).collect()
    }

    /// Number of runtime objects the engine had to allocate itself.
    pub fn rt_allocs(&self) -> u64 {
        self.rt_allocs
    }

    /// Apply a prepared update. Allocation-free when `upd` was prepared against
    /// the engine's current snapshot. Returns the box (holding the old project
    /// and all dropped runtime state) so it can be freed off the audio thread.
    pub fn apply(&mut self, mut upd: Box<Update>) -> Box<Update> {
        let sr = self.sr;
        std::mem::swap(&mut self.project, &mut upd.project);
        let project = &*self.project;

        // Channels: reuse by id+kind, else take a prepared one, else allocate.
        let mut old = std::mem::take(&mut self.chans);
        let mut next = std::mem::take(&mut self.chans_spare);
        next.clear();
        for ch in &project.channels {
            let kind = ch.instrument.kind();
            let rt = if let Some(i) = old.iter().position(|c| c.id == ch.id && c.inst.kind() == kind) {
                old.swap_remove(i)
            } else if let Some(i) = upd.chans.iter().position(|c| c.id == ch.id && c.inst.kind() == kind) {
                upd.chans.swap_remove(i)
            } else {
                self.rt_allocs += 1;
                ChanRt::new(ch, sr)
            };
            next.push(rt);
        }
        upd.trash_chans.extend(old.drain(..));
        upd.trash_chans.extend(upd.chans.drain(..));
        self.chans = next;
        self.chans_spare = old;

        // Mixer tracks and their effect chains.
        let mut old_t = std::mem::take(&mut self.tracks);
        let mut next_t = std::mem::take(&mut self.tracks_spare);
        next_t.clear();
        for t in &project.mixer {
            let mut rt = if let Some(i) = old_t.iter().position(|x| x.id == t.id) {
                old_t.swap_remove(i)
            } else if let Some(i) = upd.tracks.iter().position(|x| x.id == t.id) {
                upd.tracks.swap_remove(i)
            } else {
                self.rt_allocs += 1;
                TrackRt::new(t)
            };
            let mut old_fx = std::mem::take(&mut rt.fx);
            let mut new_fx = std::mem::take(&mut rt.fx_spare);
            new_fx.clear();
            for slot in &t.effects {
                let kind: EffectKind = slot.params.kind();
                let fx = if let Some(i) = old_fx.iter().position(|f| f.id == slot.id && f.fx.kind() == kind) {
                    old_fx.swap_remove(i)
                } else if let Some(i) = upd.fx.iter().position(|f| f.id == slot.id && f.fx.kind() == kind) {
                    upd.fx.swap_remove(i)
                } else {
                    self.rt_allocs += 1;
                    FxRt { id: slot.id, fx: EffectRt::new(kind, sr) }
                };
                new_fx.push(fx);
            }
            upd.trash_fx.extend(old_fx.drain(..));
            rt.fx = new_fx;
            rt.fx_spare = old_fx;
            next_t.push(rt);
        }
        upd.trash_tracks.extend(old_t.drain(..));
        upd.trash_tracks.extend(upd.tracks.drain(..));
        upd.trash_fx.extend(upd.fx.drain(..));
        self.tracks = next_t;
        self.tracks_spare = old_t;
        self.meters.resize(project.mixer.len(), TrackMeter::default());
        // The old order goes back with the update (freed on the UI thread).
        std::mem::swap(&mut self.order, &mut upd.order);

        // Keep the play mode valid.
        if let PlayMode::Pattern(id) = self.mode {
            if project.pattern(id).is_none() {
                self.mode = PlayMode::Pattern(project.patterns.first().map(|p| p.id).unwrap_or(0));
            }
        }
        // Drop pending note-offs for channels that no longer exist.
        let chans = &self.project.channels;
        self.pending.retain(|p| chans.iter().any(|c| c.id == p.chan_id));
        upd
    }

    // ---- Transport -------------------------------------------------------

    pub fn play(&mut self) {
        if !self.playing {
            self.reset_loudness();
        }
        self.playing = true;
    }

    /// (momentary, short-term, integrated) LUFS and true peak dBTP of the master.
    pub fn loudness(&self) -> (f64, f64, f64, f32) {
        (self.loud.momentary, self.loud.short_term, self.loud_integrated, self.loud.true_peak_db())
    }

    pub fn reset_loudness(&mut self) {
        self.loud.reset(); // in place, no allocation
        self.loud_steps = 0;
        self.loud_integrated = f64::NEG_INFINITY;
    }

    /// Offline stem export: let only track `stem` reach the master.
    pub fn set_stem(&mut self, stem: Option<usize>) {
        self.stem = stem;
    }

    /// Start after `bars` bars of metronome clicks (count-in).
    pub fn play_with_count_in(&mut self, bars: u32) {
        if !self.playing {
            self.reset_loudness();
        }
        self.count_in_total = (bars * crate::project::BAR_TICKS) as f64;
        self.count_in = self.count_in_total;
        self.playing = true;
    }

    /// True during the count-in (transport not moving yet).
    pub fn counting_in(&self) -> bool {
        self.playing && self.count_in > 0.0
    }

    pub fn set_metronome(&mut self, on: bool) {
        self.metronome = on;
    }

    /// Recording: song mode keeps going past the last clip.
    pub fn set_recording(&mut self, on: bool) {
        self.recording = on;
    }

    pub fn stop(&mut self) {
        self.playing = false;
        self.count_in = 0.0;
        self.pos = match (self.mode, self.project.loop_region) {
            (PlayMode::Song, Some((s, e))) if e > s => s as f64,
            _ => 0.0,
        };
        self.release_all();
    }

    pub fn pause(&mut self) {
        self.playing = false;
        self.count_in = 0.0;
        self.release_all();
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn set_mode(&mut self, mode: PlayMode) {
        if mode != self.mode {
            self.mode = mode;
            self.pos = 0.0;
            self.release_all();
        }
    }

    pub fn mode(&self) -> PlayMode {
        self.mode
    }

    /// Position inside the current loop, in ticks.
    pub fn position(&self) -> f64 {
        self.pos
    }

    pub fn seek(&mut self, ticks: f64) {
        self.pos = ticks.max(0.0);
        self.release_all();
    }

    fn release_all(&mut self) {
        for c in self.chans.iter_mut() {
            c.inst.all_off();
        }
        self.pending.clear();
    }

    pub fn panic(&mut self) {
        for c in self.chans.iter_mut() {
            c.inst.panic();
        }
        self.pending.clear();
    }

    /// Live note (preview / MIDI keyboard). `chan_id` = channel id.
    pub fn live_note(&mut self, chan_id: u32, key: u8, vel: f32, on: bool) {
        if let Some(i) = self.project.channel_index(chan_id) {
            if on {
                self.trigger(i, key, vel, false);
            } else {
                let inst = &self.project.channels[i].instrument;
                self.chans[i].inst.note_off(inst, key);
            }
        }
    }

    /// Start (or stop with None) auditioning a sound file.
    pub fn preview(&mut self, s: Option<std::sync::Arc<ember_dsp::sample::SampleData>>) {
        self.preview = s.map(|d| (d, 0.0));
    }

    /// Half a second of 440 Hz at -12 dBFS on top of the mix (device check).
    pub fn test_tone(&mut self) {
        self.tone_left = (self.sr * 0.5) as usize;
    }

    pub fn meters(&self) -> &[TrackMeter] {
        &self.meters
    }

    pub fn master_peak(&self) -> (f32, f32) {
        self.master_peak
    }

    /// Loop (start, end) in ticks for the current mode.
    pub fn loop_bounds(&self) -> (f64, f64) {
        match self.mode {
            PlayMode::Pattern(id) => (0.0, self.project.pattern(id).map(|p| p.len_ticks()).unwrap_or(16 * STEP_TICKS) as f64),
            PlayMode::Song => match self.project.loop_region {
                Some((s, e)) if e > s => (s as f64, e as f64),
                _ if self.recording => (0.0, 1.0e12),
                _ => (0.0, self.project.song_len_ticks() as f64),
            },
        }
    }

    /// Queue clicks for beats in [a, b) (ticks); `first` = sample offset of `a`.
    fn queue_clicks(&mut self, a: f64, b: f64, first: usize, samples_per_tick: f64, n: usize) {
        let beat = crate::project::PPQ as f64;
        let mut k = (a / beat).ceil();
        while k * beat < b {
            if self.clicks < self.click_at.len() {
                let off = first + ((k * beat - a) * samples_per_tick) as usize;
                let accent = (k as i64).rem_euclid(4) == 0;
                self.click_at[self.clicks] = (off.min(n.saturating_sub(1)), accent);
                self.clicks += 1;
            }
            k += 1.0;
        }
    }

    fn mix_clicks(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let len = (self.sr * CLICK_SECS) as usize;
        let mut next = 0;
        for i in 0..out_l.len() {
            while next < self.clicks && self.click_at[next].0 == i {
                let accent = self.click_at[next].1;
                self.click_left = len;
                self.click_phase = 0.0;
                self.click_freq = if accent { 1600.0 } else { 1000.0 };
                next += 1;
            }
            if self.click_left > 0 {
                let env = self.click_left as f32 / len as f32;
                let v = (self.click_phase * std::f32::consts::TAU).sin() * 0.3 * env * env;
                self.click_phase = (self.click_phase + self.click_freq / self.sr).fract();
                self.click_left -= 1;
                out_l[i] += v;
                out_r[i] += v;
            }
        }
        self.clicks = 0;
    }

    fn trigger(&mut self, chan: usize, key: u8, vel: f32, slide: bool) {
        let ch = &self.project.channels[chan];
        // Choke groups across drum channels.
        if let Instrument::Drum(d) = &ch.instrument {
            let g = d.params.choke_group;
            if g != 0 {
                for (j, other) in self.project.channels.iter().enumerate() {
                    if j == chan {
                        continue;
                    }
                    if let Instrument::Drum(od) = &other.instrument {
                        if od.params.choke_group == g {
                            if let InstRt::Drum(dr) = &mut self.chans[j].inst {
                                dr.choke();
                            }
                        }
                    }
                }
            }
        }
        self.chans[chan].inst.note_on(&ch.instrument, key, vel, slide);
    }

    /// Collect note-ons whose (loop-local) time falls in [a, b).
    fn collect_range(&mut self, a: f64, b: f64, offset0: usize, samples_per_tick: f64, elapsed0: f64) {
        let project = &*self.project;
        let swing = project.swing;
        let push = |events: &mut Vec<Ev>, pending: &mut Vec<PendingOff>, t: f64, chan: usize, chan_id: u32, n: &crate::project::Note| {
            if t < a || t >= b {
                return;
            }
            if events.len() + 2 > MAX_EVENTS || pending.len() >= MAX_PENDING_OFFS {
                return; // overload: drop rather than allocate
            }
            let offset = offset0 + ((t - a) * samples_per_tick) as usize;
            events.push(Ev { offset, chan, kind: EvKind::On { key: n.key, vel: n.vel, slide: n.slide } });
            pending.push(PendingOff { chan_id, key: n.key, at: elapsed0 + (t - a) + n.len.max(1) as f64 });
        };
        match self.mode {
            PlayMode::Pattern(pid) => {
                let Some(pat) = project.pattern(pid) else { return };
                for (ci, ch) in project.channels.iter().enumerate() {
                    for n in pat.notes_for(ch.id) {
                        let t = swung(n.start, swing);
                        push(&mut self.events, &mut self.pending, t, ci, ch.id, n);
                    }
                }
            }
            PlayMode::Song => {
                for clip in &project.playlist {
                    let (cs, ce) = (clip.start as f64, (clip.start + clip.len) as f64);
                    if project.row_muted(clip.track) || ce <= a || cs >= b + STEP_TICKS as f64 {
                        continue;
                    }
                    let Some(pat) = project.pattern(clip.pattern) else { continue };
                    let plen = pat.len_ticks();
                    let reps = clip.len.div_ceil(plen);
                    for (ci, ch) in project.channels.iter().enumerate() {
                        for n in pat.notes_for(ch.id) {
                            for k in 0..reps {
                                let local = k * plen + n.start;
                                if local >= clip.len {
                                    break;
                                }
                                let t = cs + swung(local, swing);
                                push(&mut self.events, &mut self.pending, t, ci, ch.id, n);
                            }
                        }
                    }
                }
            }
        }
    }

    fn mix_audio_clips(&mut self, a: f64, ls: f64, le: f64, ticks_per_sample: f64, n: usize) {
        let tps = self.project.ticks_per_second();
        let bpm = self.project.bpm;
        let b = a + n as f64 * ticks_per_sample;
        for clip in &self.project.audio_clips {
            let Some(data) = &clip.data else { continue };
            if clip.mute || self.project.row_muted(clip.track) {
                continue;
            }
            let ti = clip.mixer_track.min(self.tracks.len().saturating_sub(1));
            // Delay compensation: a track whose effects delay the sound (Ember Tune)
            // gets its recorded audio that much earlier, so it stays on the beat.
            let lat_samples: usize = match self.project.mixer.get(ti) {
                Some(mt) => mt.effects.iter().zip(self.tracks[ti].fx.iter()).filter(|(s, _)| !s.bypass).map(|(_, f)| f.fx.latency()).sum(),
                None => 0,
            };
            let lat = lat_samples as f64 * ticks_per_sample;
            let (cs, ce) = (clip.start as f64 - lat, (clip.start + clip.len) as f64 - lat);
            // Skip clips outside this block (a wrapped block also covers [ls, ls + b - le)).
            let wraps = b > le;
            let hit = (ce > a && cs < b) || (wraps && cs < ls + (b - le) && ce > ls);
            if !hit {
                continue;
            }
            let Some(t) = self.tracks.get_mut(ti) else { continue };
            let base = db_to_gain(clip.gain_db);
            let clip_secs = clip.len as f64 / tps;
            let src_sr = data.sample_rate as f64;
            let src_end = data.frames() as f64;
            for i in 0..n {
                let mut tick = a + i as f64 * ticks_per_sample;
                if tick >= le {
                    tick = ls + (tick - le);
                }
                if tick < cs || tick >= ce {
                    continue;
                }
                let secs = (tick - cs) / tps;
                let pos = clip.data_pos(secs, bpm) * src_sr;
                if pos >= src_end {
                    continue;
                }
                let (l, r) = data.read(pos);
                let g = clip.gain_at(secs, clip_secs, base);
                t.in_l[i] += l * g;
                t.in_r[i] += r * g;
            }
        }
    }

    /// Render audio. Buffers may be any length.
    pub fn render(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        self.render_io(out_l, out_r, &[], &[]);
    }

    /// Render with live audio input (same length as the output, or empty).
    pub fn render_io(&mut self, out_l: &mut [f32], out_r: &mut [f32], in_l: &[f32], in_r: &[f32]) {
        let n = out_l.len().min(out_r.len());
        let mut done = 0;
        while done < n {
            let len = (n - done).min(MAX_BLOCK);
            let have = in_l.len().min(in_r.len()).saturating_sub(done).min(len);
            if have > 0 {
                self.inp_l[..have].copy_from_slice(&in_l[done..done + have]);
                self.inp_r[..have].copy_from_slice(&in_r[done..done + have]);
            }
            self.inp_l[have..len].fill(0.0);
            self.inp_r[have..len].fill(0.0);
            self.inp_len = if have > 0 { len } else { 0 };
            self.render_block(&mut out_l[done..done + len], &mut out_r[done..done + len]);
            done += len;
        }
    }

    fn render_block(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let n = out_l.len();
        let tps = self.project.ticks_per_second();
        let ticks_per_sample = tps / self.sr as f64;
        let samples_per_tick = 1.0 / ticks_per_sample;
        self.events.clear();

        // Where this block starts in song time (for audio clips).
        let mut clip_window: Option<(f64, f64, f64)> = None;
        // Transport position for tempo-locked effects (beats; None = stopped).
        let mut fx_pos: Option<(f64, (f64, f64))> = None;
        // 1. Sequencer: gather events for this block.
        self.clicks = 0;
        if self.playing && self.count_in > 0.0 {
            // Count-in: clicks only, the song waits.
            let block_ticks = n as f64 * ticks_per_sample;
            let e0 = self.count_in_total - self.count_in;
            let e1 = (e0 + block_ticks).min(self.count_in_total);
            self.queue_clicks(e0, e1, 0, samples_per_tick, n);
            self.count_in = (self.count_in - block_ticks).max(0.0);
        } else if self.playing {
            let (ls, le) = self.loop_bounds();
            let span = (le - ls).max(1.0);
            if self.pos >= le {
                self.pos = ls + (self.pos - le) % span;
            }
            let block_ticks = n as f64 * ticks_per_sample;
            let a = self.pos;
            let b = a + block_ticks;
            let elapsed0 = self.elapsed;
            let ppq = crate::project::PPQ as f64;
            fx_pos = Some((a / ppq, (ls / ppq, le / ppq)));
            if self.mode == PlayMode::Song {
                clip_window = Some((a, ls, le));
            }
            if b <= le {
                self.collect_range(a, b, 0, samples_per_tick, elapsed0);
                if self.metronome {
                    self.queue_clicks(a, b, 0, samples_per_tick, n);
                }
            } else {
                // Loop wrap inside this block.
                self.collect_range(a, le, 0, samples_per_tick, elapsed0);
                let first = ((le - a) * samples_per_tick) as usize;
                self.collect_range(ls, ls + (b - le), first.min(n - 1), samples_per_tick, elapsed0 + (le - a));
                if self.metronome {
                    self.queue_clicks(a, le, 0, samples_per_tick, n);
                    self.queue_clicks(ls, ls + (b - le), first.min(n - 1), samples_per_tick, n);
                }
            }
            // Note-offs due in this block.
            let e1 = elapsed0 + block_ticks;
            let mut i = 0;
            while i < self.pending.len() {
                let p = self.pending[i];
                if p.at < e1 {
                    if let Some(ci) = self.project.channel_index(p.chan_id) {
                        if self.events.len() < MAX_EVENTS {
                            let off = (((p.at - elapsed0).max(0.0)) * samples_per_tick) as usize;
                            self.events.push(Ev { offset: off.min(n - 1), chan: ci, kind: EvKind::Off { key: p.key } });
                        }
                    }
                    self.pending.swap_remove(i);
                } else {
                    i += 1;
                }
            }
            self.pos = if b < le { b } else { ls + (b - le) % span };
            self.elapsed = e1;
        }
        // Offs before ons at the same offset, so retriggers work.
        self.events.sort_unstable_by_key(|e| (e.offset, matches!(e.kind, EvKind::On { .. }) as u8));

        // 2. Instruments, split at event boundaries for sample accuracy.
        for c in self.chans.iter_mut() {
            c.l[..n].fill(0.0);
            c.r[..n].fill(0.0);
        }
        let mut cursor = 0;
        let mut ei = 0;
        while cursor < n {
            while ei < self.events.len() && self.events[ei].offset <= cursor {
                let ev = self.events[ei];
                match ev.kind {
                    EvKind::On { key, vel, slide } => self.trigger(ev.chan, key, vel, slide),
                    EvKind::Off { key } => {
                        let inst = &self.project.channels[ev.chan].instrument;
                        self.chans[ev.chan].inst.note_off(inst, key);
                    }
                }
                ei += 1;
            }
            let next = if ei < self.events.len() { self.events[ei].offset.min(n) } else { n };
            let end = next.max(cursor + 1).min(n);
            let bpm = self.project.bpm;
            for (ci, c) in self.chans.iter_mut().enumerate() {
                let inst = &self.project.channels[ci].instrument;
                c.inst.process(inst, bpm, &mut c.l[cursor..end], &mut c.r[cursor..end]);
            }
            cursor = end;
        }

        // 3. Channel faders into mixer inputs.
        for t in self.tracks.iter_mut() {
            t.in_l[..n].fill(0.0);
            t.in_r[..n].fill(0.0);
        }
        let any_chan_solo = self.project.channels.iter().any(|c| c.solo);
        for (ci, c) in self.chans.iter_mut().enumerate() {
            let ch = &self.project.channels[ci];
            let audible = !ch.mute && (!any_chan_solo || ch.solo);
            let g = if audible { db_to_gain(ch.volume_db) } else { 0.0 };
            let (pl, pr) = pan_gains(ch.pan);
            let target = (g * pl, g * pr);
            let ti = ch.mixer_track.min(self.tracks.len().saturating_sub(1));
            let Some(t) = self.tracks.get_mut(ti) else { continue };
            ramp_add(&c.l[..n], &mut t.in_l[..n], c.gain.0, target.0);
            ramp_add(&c.r[..n], &mut t.in_r[..n], c.gain.1, target.1);
            c.gain = target;
        }

        // 3b. Audio clips (song mode) straight into their mixer inputs.
        if let Some((a, ls, le)) = clip_window {
            self.mix_audio_clips(a, ls, le, ticks_per_sample, n);
        }
        // 3c. Live input monitoring through the track's effects.
        if self.inp_len == n {
            for (ti, mt) in self.project.mixer.iter().enumerate() {
                if !mt.monitor || mt.input == crate::project::InputSel::None {
                    continue;
                }
                let Some(t) = self.tracks.get_mut(ti) else { continue };
                for i in 0..n {
                    let (l, r) = mt.input.pick(self.inp_l[i], self.inp_r[i]);
                    t.in_l[i] += l;
                    t.in_r[i] += r;
                }
            }
        }

        // 4. Insert tracks (1..): effects, fader, sum to master input.
        let bpm = self.project.bpm;
        if self.stem.is_some_and(|s| s != 0) {
            // Stem of an insert track: drop what went straight to the master.
            self.tracks[0].in_l[..n].fill(0.0);
            self.tracks[0].in_r[..n].fill(0.0);
        }
        let stem = self.stem;
        let any_track_solo = self.project.mixer.iter().skip(1).any(|t| t.solo);
        for oi in 0..self.order.len() {
            let ti = self.order[oi];
            if ti == 0 || ti >= self.tracks.len() || ti >= self.project.mixer.len() {
                continue;
            }
            let mt = &self.project.mixer[ti];
            {
                let t = &mut self.tracks[ti];
                t.out_l[..n].copy_from_slice(&t.in_l[..n]);
                t.out_r[..n].copy_from_slice(&t.in_r[..n]);
            }
            for (fi, slot) in mt.effects.iter().enumerate() {
                if slot.bypass {
                    continue;
                }
                // Sidechain key = another track's pre-fx input.
                let sc = slot.params.sidechain().filter(|&s| s < self.tracks.len() && s != ti);
                if let Some(s) = sc {
                    self.sc_l[..n].copy_from_slice(&self.tracks[s].in_l[..n]);
                    self.sc_r[..n].copy_from_slice(&self.tracks[s].in_r[..n]);
                }
                let ctx = FxContext { bpm, sidechain: sc.map(|_| (&self.sc_l[..n], &self.sc_r[..n])), pos_beats: fx_pos.map(|f| f.0), loop_beats: fx_pos.map(|f| f.1) };
                let t = &mut self.tracks[ti];
                if let Some(fx) = t.fx.get_mut(fi) {
                    fx.fx.process(&slot.params, &ctx, &mut t.out_l[..n], &mut t.out_r[..n]);
                }
            }
            // A bus fed by a soloed track stays audible (solo keeps its reverb).
            let fed_by_solo = || self.project.mixer.iter().any(|o| o.solo && o.sends.iter().any(|s| s.to == ti));
            let audible = !mt.mute && (!any_track_solo || mt.solo || fed_by_solo());
            let g = if audible { db_to_gain(mt.volume_db) } else { 0.0 };
            let (pl, pr) = pan_gains(mt.pan);
            let target = (g * pl, g * pr);
            let (head, tail) = self.tracks.split_at_mut(ti);
            let master = &mut head[0];
            let t = &mut tail[0];
            let start_gain = t.gain;
            apply_ramp(&mut t.out_l[..n], start_gain.0, target.0);
            apply_ramp(&mut t.out_r[..n], start_gain.1, target.1);
            t.gain = target;
            if stem.is_none_or(|s| s == ti) {
                for i in 0..n {
                    master.in_l[i] += t.out_l[i];
                    master.in_r[i] += t.out_r[i];
                }
            }
            let gr = t.fx.iter().map(|f| f.fx.gain_reduction_db()).fold(0.0, f32::max);
            self.meters[ti] = TrackMeter { peak_l: peak(&t.out_l[..n]), peak_r: peak(&t.out_r[..n]), gain_reduction_db: gr };
            // Post-fader sends into later-processed tracks.
            for s in &mt.sends {
                if s.to == 0 || s.to == ti || s.to >= self.tracks.len() {
                    continue;
                }
                let g = db_to_gain(s.level_db);
                let (src, dst) = if s.to > ti {
                    let (a, b) = self.tracks.split_at_mut(s.to);
                    (&a[ti], &mut b[0])
                } else {
                    let (a, b) = self.tracks.split_at_mut(ti);
                    (&b[0], &mut a[s.to])
                };
                for i in 0..n {
                    dst.in_l[i] += src.out_l[i] * g;
                    dst.in_r[i] += src.out_r[i] * g;
                }
            }
        }

        // 5. Master.
        if let Some(mt) = self.project.mixer.first() {
            let t = &mut self.tracks[0];
            out_l.copy_from_slice(&t.in_l[..n]);
            out_r.copy_from_slice(&t.in_r[..n]);
            let ctx = FxContext { bpm, sidechain: None, pos_beats: fx_pos.map(|f| f.0), loop_beats: fx_pos.map(|f| f.1) };
            for (fi, slot) in mt.effects.iter().enumerate() {
                if !slot.bypass {
                    if let Some(fx) = t.fx.get_mut(fi) {
                        fx.fx.process(&slot.params, &ctx, out_l, out_r);
                    }
                }
            }
            let g = if mt.mute { 0.0 } else { db_to_gain(mt.volume_db) };
            let (pl, pr) = pan_gains(mt.pan);
            let target = (g * pl, g * pr);
            apply_ramp(out_l, t.gain.0, target.0);
            apply_ramp(out_r, t.gain.1, target.1);
            t.gain = target;
            let gr = t.fx.iter().map(|f| f.fx.gain_reduction_db()).fold(0.0, f32::max);
            self.master_peak = (peak(out_l), peak(out_r));
            self.meters[0] = TrackMeter { peak_l: self.master_peak.0, peak_r: self.master_peak.1, gain_reduction_db: gr };
        } else {
            out_l.fill(0.0);
            out_r.fill(0.0);
        }
        if self.playing {
            self.loud.process(out_l, out_r);
            if self.loud.steps() != self.loud_steps {
                self.loud_steps = self.loud.steps();
                self.loud_integrated = self.loud.integrated();
            }
        }
        if self.clicks > 0 || self.click_left > 0 {
            self.mix_clicks(out_l, out_r);
        }
        if self.tone_left > 0 {
            let step = 440.0 / self.sr;
            for i in 0..n {
                if self.tone_left == 0 {
                    break;
                }
                let fade = (self.tone_left as f32 / (self.sr * 0.01)).min(1.0);
                let v = (self.tone_phase * std::f32::consts::TAU).sin() * 0.25 * fade;
                out_l[i] += v;
                out_r[i] += v;
                self.tone_phase = (self.tone_phase + step).fract();
                self.tone_left -= 1;
            }
        }
        if let Some((data, pos)) = &mut self.preview {
            let step = data.sample_rate as f64 / self.sr as f64;
            let frames = data.frames() as f64;
            for i in 0..n {
                let (l, r) = data.read(*pos);
                out_l[i] += l * PREVIEW_GAIN;
                out_r[i] += r * PREVIEW_GAIN;
                *pos += step;
            }
            if *pos >= frames {
                // The UI still holds the Arc, so this never frees memory here.
                self.preview = None;
            }
        }
        // Never hand NaN/inf to the sound card.
        for x in out_l.iter_mut().chain(out_r.iter_mut()) {
            if !x.is_finite() {
                *x = 0.0;
            }
        }
    }
}

/// Initial fader gains for freshly created runtime state (no fade-in from 0).
fn fader(volume_db: f32, pan: f32, on: bool) -> (f32, f32) {
    let g = if on { db_to_gain(volume_db) } else { 0.0 };
    let (l, r) = pan_gains(pan);
    (g * l, g * r)
}

/// Swing: every odd 1/16 step is pushed late by up to half a step.
fn swung(start: u32, swing: f32) -> f64 {
    let step = start / STEP_TICKS;
    if start % STEP_TICKS == 0 && step % 2 == 1 {
        start as f64 + swing.clamp(0.0, 1.0) as f64 * STEP_TICKS as f64 * 0.5
    } else {
        start as f64
    }
}

/// dst += src * gain, gain ramping linearly from `g0` to `g1` (no zipper noise).
fn ramp_add(src: &[f32], dst: &mut [f32], g0: f32, g1: f32) {
    let n = src.len().max(1) as f32;
    let step = (g1 - g0) / n;
    let mut g = g0;
    for (d, s) in dst.iter_mut().zip(src) {
        g += step;
        *d += s * g;
    }
}

fn apply_ramp(buf: &mut [f32], g0: f32, g1: f32) {
    let n = buf.len().max(1) as f32;
    let step = (g1 - g0) / n;
    let mut g = g0;
    for x in buf.iter_mut() {
        g += step;
        *x *= g;
    }
}

fn peak(buf: &[f32]) -> f32 {
    buf.iter().fold(0.0, |a, &b| a.max(b.abs()))
}
