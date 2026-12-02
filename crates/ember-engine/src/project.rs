//! Project model: everything that is saved to disk.
//!
//! Time is measured in ticks: `PPQ` ticks per quarter note,
//! one sequencer step (1/16 note) = `STEP_TICKS`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use ember_dsp::effects::{EffectKind, EffectParams};
use ember_dsp::instruments::{bass808::Bass808Params, chop::ChopParams, drum::DrumParams, synth::SynthParams, wave::WaveParams};
use ember_dsp::sample::SampleData;
use serde::{Deserialize, Serialize};

pub const PPQ: u32 = 96;
pub const STEP_TICKS: u32 = PPQ / 4;
pub const BAR_TICKS: u32 = PPQ * 4;
pub const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum SampleRef {
    Builtin(String),
    File(PathBuf),
}

impl SampleRef {
    pub fn label(&self) -> String {
        match self {
            SampleRef::Builtin(n) => n.clone(),
            SampleRef::File(p) => p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DrumInstrument {
    pub sample: SampleRef,
    pub params: DrumParams,
    /// Decoded audio; filled by `Project::resolve_samples`, never saved.
    #[serde(skip)]
    pub data: Option<Arc<SampleData>>,
}

/// Ember Chop: a sample cut into slices, one key per slice.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChopInstrument {
    /// None until a sample is loaded.
    pub sample: Option<SampleRef>,
    pub params: ChopParams,
    #[serde(skip)]
    pub data: Option<Arc<SampleData>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Instrument {
    Synth(SynthParams),
    Bass808(Bass808Params),
    Drum(DrumInstrument),
    /// Ember Wave wavetable synth.
    Wave(Box<WaveParams>),
    Chop(ChopInstrument),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstrumentKind {
    Synth,
    Bass808,
    Drum,
    Wave,
    Chop,
}

impl Instrument {
    pub fn kind(&self) -> InstrumentKind {
        match self {
            Instrument::Synth(_) => InstrumentKind::Synth,
            Instrument::Bass808(_) => InstrumentKind::Bass808,
            Instrument::Drum(_) => InstrumentKind::Drum,
            Instrument::Wave(_) => InstrumentKind::Wave,
            Instrument::Chop(_) => InstrumentKind::Chop,
        }
    }

    pub fn drum(sample: &str) -> Self {
        Instrument::Drum(DrumInstrument {
            sample: SampleRef::Builtin(sample.to_string()),
            params: DrumParams::default(),
            data: None,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Channel {
    pub id: u32,
    pub name: String,
    pub instrument: Instrument,
    pub volume_db: f32,
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    /// Index into `Project::mixer` (0 = master).
    pub mixer_track: usize,
    /// Key used when toggling steps in the step sequencer.
    pub step_key: u8,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Note {
    /// Start in ticks, relative to the pattern start.
    pub start: u32,
    /// Length in ticks.
    pub len: u32,
    pub key: u8,
    /// 0..1
    pub vel: f32,
    /// 808/mono synth: glide into this note.
    pub slide: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pattern {
    pub id: u32,
    pub name: String,
    /// Length in 1/16 steps.
    pub steps: u32,
    /// Notes per channel id.
    pub notes: BTreeMap<u32, Vec<Note>>,
}

impl Pattern {
    pub fn len_ticks(&self) -> u32 {
        self.steps.max(1) * STEP_TICKS
    }

    pub fn notes_for(&self, channel: u32) -> &[Note] {
        self.notes.get(&channel).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// Step-sequencer toggle: adds a one-step note at `step` or removes notes starting there.
    pub fn toggle_step(&mut self, channel: u32, step: u32, key: u8) {
        let start = step * STEP_TICKS;
        let notes = self.notes.entry(channel).or_default();
        if let Some(i) = notes.iter().position(|n| n.start == start) {
            notes.retain(|n| n.start != start);
            let _ = i;
        } else {
            notes.push(Note { start, len: STEP_TICKS, key, vel: 0.8, slide: false });
            notes.sort_by_key(|n| n.start);
        }
    }

    pub fn has_step(&self, channel: u32, step: u32) -> bool {
        let start = step * STEP_TICKS;
        self.notes_for(channel).iter().any(|n| n.start == start)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Clip {
    pub pattern: u32,
    /// Playlist row.
    pub track: usize,
    /// Ticks from song start.
    pub start: u32,
    /// Ticks; pattern repeats if longer than the pattern.
    pub len: u32,
}

/// A playlist row: optional name and mute (silences every clip on it).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlaylistRow {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mute: bool,
}

/// Warp settings of an audio clip: follow the project tempo and/or transpose.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipWarp {
    /// Stretch the clip so it plays at the project tempo.
    pub on: bool,
    pub mode: ember_dsp::warp::WarpMode,
    /// Tempo of the audio as recorded (0 = unknown).
    pub source_bpm: f32,
    /// Pitch shift without changing the length.
    pub semitones: f32,
}

/// Tempo written in a file name: "Drums 90 BPM", "loop_140bpm", "keys-92-bpm".
pub fn bpm_from_name(name: &str) -> Option<f32> {
    let low = name.to_lowercase();
    let b = low.as_bytes();
    let mut i = 0;
    while let Some(k) = low[i..].find("bpm").map(|k| k + i) {
        // Digits right before "bpm" (skipping one separator).
        let mut end = k;
        while end > 0 && matches!(b[end - 1], b' ' | b'_' | b'-' | b'.') && k - end < 1 {
            end -= 1;
        }
        let mut start = end;
        while start > 0 && (b[start - 1].is_ascii_digit() || b[start - 1] == b'.') {
            start -= 1;
        }
        if let Ok(v) = low[start..end].trim_matches('.').parse::<f32>() {
            if (50.0..=220.0).contains(&v) {
                return Some(v);
            }
        }
        i = k + 3;
    }
    None
}

/// Warp settings for a freshly imported file: a loop (with a tempo in its name,
/// or a detected tempo and a length of whole bars) follows the project tempo.
/// One-shots and free audio get `None`.
pub fn guess_warp(name: &str, data: &SampleData) -> Option<ClipWarp> {
    let secs = data.frames() as f32 / data.sample_rate.max(1.0);
    if secs < 1.0 {
        return None;
    }
    let bpm = match bpm_from_name(name) {
        Some(b) => b,
        None => {
            if secs > 40.0 {
                return None; // a whole song or a vocal take: leave it alone
            }
            let b = ember_dsp::warp::detect_bpm(data)?;
            // A loop is cut to whole bars at its own tempo.
            let bars = secs * b / 240.0;
            let fits = |bars: f32| bars >= 0.9 && (bars - bars.round()).abs() < 0.03 * bars.round().max(1.0);
            if fits(bars) {
                b
            } else if fits(bars * 2.0) && b * 2.0 <= 220.0 {
                b * 2.0
            } else {
                return None;
            }
        }
    };
    let low = name.to_lowercase();
    let drums = ["drum", "beat", "perc", "break", "hat", "kick", "snare", "top", "groove", "clap"].iter().any(|w| low.contains(w));
    let mode = if drums { ember_dsp::warp::WarpMode::Beats } else { ember_dsp::warp::WarpMode::Tonal };
    Some(ClipWarp { on: true, mode, source_bpm: bpm, semitones: 0.0 })
}

impl Default for ClipWarp {
    fn default() -> Self {
        Self { on: false, mode: Default::default(), source_bpm: 0.0, semitones: 0.0 }
    }
}

fn one() -> f64 {
    1.0
}

/// A piece of a recorded / imported audio file on the playlist.
/// Position inside the source is `offset + (song_time - start) / stretch` in
/// seconds; `stretch` is 1 unless warp is on (see [`AudioClip::stretch`]).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AudioClip {
    pub id: u32,
    pub name: String,
    pub file: PathBuf,
    /// Playlist row.
    pub track: usize,
    /// Mixer insert the audio goes to.
    pub mixer_track: usize,
    /// Ticks from song start.
    pub start: u32,
    /// Visible length in ticks.
    pub len: u32,
    /// Seconds skipped at the start of the file (left trim).
    pub offset: f64,
    pub gain_db: f32,
    /// Seconds.
    pub fade_in: f32,
    pub fade_out: f32,
    pub mute: bool,
    /// Takes of one recording spot share a group (0 = not a take).
    #[serde(default)]
    pub group: u32,
    /// Which take inside the group (comping lane).
    #[serde(default)]
    pub lane: u32,
    /// Ember Pitch: detected notes with their edits (empty = never analysed).
    #[serde(default)]
    pub pitch_notes: Vec<ember_dsp::pitch_edit::PitchNote>,
    #[serde(default)]
    pub warp: ClipWarp,
    /// What the engine plays (the file, or its pitch-edited / warped render).
    #[serde(skip)]
    pub data: Option<Arc<SampleData>>,
    /// How much longer `data` is than the source (1 = not stretched).
    #[serde(skip, default = "one")]
    pub data_stretch: f64,
    /// The file as loaded (input for pitch editing).
    #[serde(skip)]
    pub source: Option<Arc<SampleData>>,
}

/// Fade length at comp boundaries (seconds): short enough to be inaudible, long enough to avoid clicks.
pub const COMP_XFADE: f32 = 0.006;

impl AudioClip {
    /// True when Ember Pitch edits change the sound.
    pub fn pitch_edited(&self) -> bool {
        self.pitch_notes.iter().any(|n| n.is_edited())
    }

    /// Source length in seconds (0 when not loaded).
    pub fn source_seconds(&self) -> f64 {
        match (&self.source, &self.data) {
            (Some(d), _) => d.frames() as f64 / d.sample_rate as f64,
            (None, Some(d)) => d.frames() as f64 / d.sample_rate as f64 / self.data_stretch,
            _ => 0.0,
        }
    }

    /// How much longer the clip plays than the source at project tempo `bpm`.
    pub fn stretch(&self, bpm: f32) -> f64 {
        if self.warp.on && self.warp.source_bpm > 0.0 {
            (self.warp.source_bpm as f64 / bpm.max(1.0) as f64).clamp(ember_dsp::warp::MIN_STRETCH, ember_dsp::warp::MAX_STRETCH)
        } else {
            1.0
        }
    }

    /// True when the played audio must be rendered from the source (pitch edits, warp, transpose).
    pub fn needs_render(&self, bpm: f32) -> bool {
        self.pitch_edited() || (self.stretch(bpm) - 1.0).abs() > 1e-6 || self.warp.semitones.abs() > 1e-3
    }

    /// Seconds into the source at `secs` after the clip start.
    #[inline]
    pub fn source_pos(&self, secs: f64, bpm: f32) -> f64 {
        self.offset + secs / self.stretch(bpm)
    }

    /// Seconds into `data` at `secs` after the clip start. While a warp render is
    /// still on its way this reads the old data faster/slower (tape-style preview).
    #[inline]
    pub fn data_pos(&self, secs: f64, bpm: f32) -> f64 {
        self.source_pos(secs, bpm) * self.data_stretch
    }

    /// Gain at `t` seconds from the clip start (fades included), `clip_secs` = visible length.
    #[inline]
    pub fn gain_at(&self, t: f64, clip_secs: f64, base: f32) -> f32 {
        let mut g = base;
        if self.fade_in > 0.0 && t < self.fade_in as f64 {
            g *= (t / self.fade_in as f64) as f32;
        }
        let left = clip_secs - t;
        if self.fade_out > 0.0 && left < self.fade_out as f64 {
            g *= (left.max(0.0) / self.fade_out as f64) as f32;
        }
        g
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FxSlot {
    pub id: u32,
    pub bypass: bool,
    pub params: EffectParams,
}

/// Which audio input channels feed a mixer track.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputSel {
    #[default]
    None,
    /// Input 1 (mono, centered).
    Left,
    /// Input 2 (mono, centered).
    Right,
    /// Inputs 1-2 as stereo.
    Stereo,
}

impl InputSel {
    pub const ALL: [InputSel; 4] = [InputSel::None, InputSel::Left, InputSel::Right, InputSel::Stereo];
    pub fn name(self) -> &'static str {
        match self {
            InputSel::None => "No input",
            InputSel::Left => "In 1 (mono)",
            InputSel::Right => "In 2 (mono)",
            InputSel::Stereo => "In 1-2 (stereo)",
        }
    }
    /// (left, right) of this selection from a stereo input frame.
    #[inline]
    pub fn pick(self, l: f32, r: f32) -> (f32, f32) {
        match self {
            InputSel::None => (0.0, 0.0),
            InputSel::Left => (l, l),
            InputSel::Right => (r, r),
            InputSel::Stereo => (l, r),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MixerTrack {
    pub id: u32,
    pub name: String,
    pub volume_db: f32,
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    pub effects: Vec<FxSlot>,
    /// Audio input routed into this track (for recording / monitoring).
    #[serde(default)]
    pub input: InputSel,
    /// Record-armed: records its input when the transport records.
    #[serde(default)]
    pub arm: bool,
    /// Hear the input through this track's effects while playing / recording.
    #[serde(default)]
    pub monitor: bool,
    /// Post-fader sends to other tracks (e.g. a shared reverb bus).
    #[serde(default)]
    pub sends: Vec<MixSend>,
}

/// Part of a track's output (after its fader) fed into another track.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MixSend {
    /// Target mixer track index (never 0: everything reaches the master anyway).
    pub to: usize,
    pub level_db: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    pub format_version: u32,
    pub name: String,
    pub bpm: f32,
    /// 0..1, delays every second 1/16 step by up to half a step.
    pub swing: f32,
    /// Song key (0 = C … 11 = B) and scale: the piano roll highlights it and
    /// builds chords from it. Chromatic = no key set.
    #[serde(default)]
    pub key: u8,
    #[serde(default)]
    pub scale: ember_dsp::effects::Scale,
    pub channels: Vec<Channel>,
    pub patterns: Vec<Pattern>,
    pub playlist: Vec<Clip>,
    pub playlist_rows: usize,
    /// Names and mute state of playlist rows (missing entries = default).
    #[serde(default)]
    pub rows: Vec<PlaylistRow>,
    #[serde(default)]
    pub audio_clips: Vec<AudioClip>,
    /// Song-mode loop (start, end) in ticks; `None` = whole song.
    #[serde(default)]
    pub loop_region: Option<(u32, u32)>,
    pub mixer: Vec<MixerTrack>,
    pub next_id: u32,
}

impl Default for Project {
    fn default() -> Self {
        Self::empty()
    }
}

impl Project {
    pub fn empty() -> Self {
        let mut p = Project {
            format_version: FORMAT_VERSION,
            name: "Untitled".into(),
            bpm: 140.0,
            swing: 0.0,
            key: 0,
            scale: ember_dsp::effects::Scale::Chromatic,
            channels: vec![],
            patterns: vec![],
            playlist: vec![],
            playlist_rows: 8,
            rows: vec![],
            audio_clips: vec![],
            loop_region: None,
            mixer: vec![],
            next_id: 1,
        };
        p.add_mixer_track("Master");
        for i in 1..=8 {
            p.add_mixer_track(&format!("Insert {i}"));
        }
        p.add_pattern("Pattern 1");
        p
    }

    /// True if playlist row `r` is muted.
    pub fn row_muted(&self, r: usize) -> bool {
        self.rows.get(r).is_some_and(|x| x.mute)
    }

    /// Display name of playlist row `r` ("Track 3" when unnamed).
    pub fn row_name(&self, r: usize) -> String {
        match self.rows.get(r) {
            Some(x) if !x.name.trim().is_empty() => x.name.clone(),
            _ => format!("Track {}", r + 1),
        }
    }

    /// Settings of row `r`, created on demand.
    pub fn row_mut(&mut self, r: usize) -> &mut PlaylistRow {
        if self.rows.len() <= r {
            self.rows.resize(r + 1, PlaylistRow::default());
        }
        &mut self.rows[r]
    }

    pub fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn add_mixer_track(&mut self, name: &str) -> usize {
        let id = self.alloc_id();
        self.mixer.push(MixerTrack {
            id,
            name: name.into(),
            volume_db: 0.0,
            pan: 0.0,
            mute: false,
            solo: false,
            effects: vec![],
            input: InputSel::None,
            arm: false,
            monitor: false,
            sends: vec![],
        });
        self.mixer.len() - 1
    }

    /// A bus track with a fully wet reverb, plus a send to it from `from`.
    /// Returns the bus index.
    pub fn add_reverb_bus(&mut self, from: Option<usize>) -> usize {
        let bus = self.add_mixer_track("Reverb bus");
        let id = self.alloc_id();
        let params = EffectParams::Reverb(ember_dsp::effects::ReverbParams { mix: 1.0, ..Default::default() });
        self.mixer[bus].effects.push(FxSlot { id, bypass: false, params });
        if let Some(f) = from {
            self.set_send(f, bus, -12.0);
        }
        bus
    }

    /// True if `from` may send to `to` (no feedback loops, not to the master).
    pub fn can_send(&self, from: usize, to: usize) -> bool {
        if from == 0 || to == 0 || from == to || to >= self.mixer.len() || from >= self.mixer.len() {
            return false;
        }
        // Refuse if `to` already reaches `from` through other sends.
        let mut stack = vec![to];
        let mut seen = vec![false; self.mixer.len()];
        while let Some(t) = stack.pop() {
            if t == from {
                return false;
            }
            if std::mem::replace(&mut seen[t], true) {
                continue;
            }
            stack.extend(self.mixer[t].sends.iter().map(|s| s.to).filter(|&x| x < self.mixer.len()));
        }
        true
    }

    /// Add or change a send; returns false if it would make a loop.
    pub fn set_send(&mut self, from: usize, to: usize, level_db: f32) -> bool {
        if let Some(s) = self.mixer.get_mut(from).and_then(|t| t.sends.iter_mut().find(|s| s.to == to)) {
            s.level_db = level_db;
            return true;
        }
        if !self.can_send(from, to) {
            return false;
        }
        self.mixer[from].sends.push(MixSend { to, level_db });
        true
    }

    pub fn remove_send(&mut self, from: usize, to: usize) {
        if let Some(t) = self.mixer.get_mut(from) {
            t.sends.retain(|s| s.to != to);
        }
    }

    /// Order to process insert tracks (1..) so every track runs before the
    /// tracks it sends to. Master (0) is not included.
    pub fn mixer_order(&self) -> Vec<usize> {
        let n = self.mixer.len();
        let mut incoming = vec![0usize; n];
        for t in self.mixer.iter().skip(1) {
            for s in &t.sends {
                if s.to > 0 && s.to < n {
                    incoming[s.to] += 1;
                }
            }
        }
        let mut order = Vec::with_capacity(n);
        let mut done = vec![false; n];
        while order.len() < n.saturating_sub(1) {
            // Lowest-index track with no pending senders (or any left, if a loop slipped in).
            let next = (1..n).find(|&i| !done[i] && incoming[i] == 0).or_else(|| (1..n).find(|&i| !done[i]));
            let Some(i) = next else { break };
            done[i] = true;
            order.push(i);
            for s in &self.mixer[i].sends {
                if s.to > 0 && s.to < n && incoming[s.to] > 0 {
                    incoming[s.to] -= 1;
                }
            }
        }
        order
    }

    /// Delete an insert track: its channels and clips go to the master,
    /// later tracks shift down by one, sends / sidechains to it disappear.
    pub fn remove_mixer_track(&mut self, ti: usize) {
        if ti == 0 || ti >= self.mixer.len() {
            return;
        }
        self.mixer.remove(ti);
        let fix = |x: usize| if x == ti { 0 } else if x > ti { x - 1 } else { x };
        for ch in self.channels.iter_mut() {
            ch.mixer_track = fix(ch.mixer_track);
        }
        for c in self.audio_clips.iter_mut() {
            c.mixer_track = fix(c.mixer_track);
        }
        for t in self.mixer.iter_mut() {
            t.sends.retain(|s| s.to != ti);
            for s in t.sends.iter_mut() {
                s.to = fix(s.to);
            }
            for f in t.effects.iter_mut() {
                if let EffectParams::Comp(c) = &mut f.params {
                    c.sidechain = match c.sidechain {
                        Some(x) if x == ti => None,
                        Some(x) => Some(fix(x)),
                        None => None,
                    };
                }
            }
        }
    }

    /// Place an audio file on the playlist at `start` ticks; length = the whole file.
    pub fn add_audio_clip(&mut self, file: PathBuf, data: Arc<SampleData>, track: usize, start: u32, mixer_track: usize) -> u32 {
        let id = self.alloc_id();
        let secs = data.frames() as f64 / data.sample_rate as f64;
        let len = ((secs * self.ticks_per_second()).round() as u32).max(1);
        let name = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Audio".into());
        self.audio_clips.push(AudioClip {
            id,
            name,
            file,
            track,
            mixer_track: mixer_track.min(self.mixer.len().saturating_sub(1)),
            start,
            len,
            offset: 0.0,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            mute: false,
            group: 0,
            lane: 0,
            pitch_notes: vec![],
            warp: ClipWarp::default(),
            source: Some(data.clone()),
            data: Some(data),
            data_stretch: 1.0,
        });
        id
    }

    /// Copy an audio clip to `start` (same row); the copy is not part of a take group.
    pub fn duplicate_audio_clip(&mut self, id: u32, start: u32) -> Option<u32> {
        let mut c = self.audio_clips.iter().find(|c| c.id == id)?.clone();
        c.id = self.alloc_id();
        c.start = start;
        c.group = 0;
        c.lane = 0;
        let new = c.id;
        self.audio_clips.push(c);
        Some(new)
    }

    /// Cut an audio clip at `tick` (song time). Returns the id of the right half.
    pub fn split_audio_clip(&mut self, id: u32, tick: u32) -> Option<u32> {
        let tps = self.ticks_per_second();
        let c = self.audio_clips.iter().find(|c| c.id == id)?.clone();
        if tick <= c.start || tick >= c.start + c.len {
            return None;
        }
        let new_id = self.alloc_id();
        let cut = tick - c.start;
        let mut right = c.clone();
        right.id = new_id;
        right.start = tick;
        right.len = c.len - cut;
        right.offset = c.offset + cut as f64 / tps / c.stretch(self.bpm);
        right.fade_in = 0.0;
        if let Some(l) = self.audio_clip_mut(id) {
            l.len = cut;
            l.fade_out = 0.0;
        }
        self.audio_clips.push(right);
        Some(new_id)
    }

    /// Comping: take `[from, to)` of a take group from `lane`; every other
    /// lane is silenced there. Clips are split at the edges and get short fades.
    pub fn comp_select(&mut self, group: u32, lane: u32, from: u32, to: u32) {
        if group == 0 || to <= from {
            return;
        }
        for edge in [from, to] {
            let ids: Vec<u32> = self.audio_clips.iter().filter(|c| c.group == group && c.start < edge && edge < c.start + c.len).map(|c| c.id).collect();
            for id in ids {
                self.split_audio_clip(id, edge);
            }
        }
        for c in self.audio_clips.iter_mut().filter(|c| c.group == group) {
            let (cs, ce) = (c.start, c.start + c.len);
            if cs >= from && ce <= to {
                c.mute = c.lane != lane;
            }
            if cs == from || cs == to {
                c.fade_in = COMP_XFADE;
            }
            if ce == from || ce == to {
                c.fade_out = COMP_XFADE;
            }
        }
    }

    /// Number of lanes (takes) in a group.
    pub fn group_lanes(&self, group: u32) -> u32 {
        self.audio_clips.iter().filter(|c| c.group == group && group != 0).map(|c| c.lane + 1).max().unwrap_or(0)
    }

    pub fn audio_clip_mut(&mut self, id: u32) -> Option<&mut AudioClip> {
        self.audio_clips.iter_mut().find(|c| c.id == id)
    }

    pub fn add_pattern(&mut self, name: &str) -> u32 {
        let id = self.alloc_id();
        self.patterns.push(Pattern { id, name: name.into(), steps: 16, notes: BTreeMap::new() });
        id
    }

    /// Copy of a pattern (all notes) right after it, named "<name> 2".
    pub fn duplicate_pattern(&mut self, id: u32) -> Option<u32> {
        let i = self.patterns.iter().position(|p| p.id == id)?;
        let mut copy = self.patterns[i].clone();
        copy.id = self.alloc_id();
        let base = copy.name.clone();
        copy.name = (2..).map(|k| format!("{base} {k}")).find(|n| !self.patterns.iter().any(|p| &p.name == n)).unwrap_or(base);
        let new_id = copy.id;
        self.patterns.insert(i + 1, copy);
        Some(new_id)
    }

    /// Delete a pattern and its playlist clips. The last pattern stays.
    /// Returns the pattern to select next.
    pub fn remove_pattern(&mut self, id: u32) -> Option<u32> {
        if self.patterns.len() <= 1 {
            return None;
        }
        let i = self.patterns.iter().position(|p| p.id == id)?;
        self.patterns.remove(i);
        self.playlist.retain(|c| c.pattern != id);
        Some(self.patterns[i.min(self.patterns.len() - 1)].id)
    }

    pub fn add_channel(&mut self, name: &str, instrument: Instrument, mixer_track: usize) -> u32 {
        let id = self.alloc_id();
        let step_key = match &instrument {
            Instrument::Bass808(_) => 36,
            Instrument::Chop(c) => c.params.base_key,
            _ => 60,
        };
        self.channels.push(Channel {
            id,
            name: name.into(),
            instrument,
            volume_db: -3.0,
            pan: 0.0,
            mute: false,
            solo: false,
            mixer_track,
            step_key,
        });
        id
    }

    pub fn add_effect(&mut self, track: usize, kind: EffectKind) -> u32 {
        let id = self.alloc_id();
        if let Some(t) = self.mixer.get_mut(track) {
            t.effects.push(FxSlot { id, bypass: false, params: kind.default_params() });
        }
        id
    }

    pub fn pattern(&self, id: u32) -> Option<&Pattern> {
        self.patterns.iter().find(|p| p.id == id)
    }

    pub fn pattern_mut(&mut self, id: u32) -> Option<&mut Pattern> {
        self.patterns.iter_mut().find(|p| p.id == id)
    }

    pub fn channel_index(&self, id: u32) -> Option<usize> {
        self.channels.iter().position(|c| c.id == id)
    }

    pub fn remove_channel(&mut self, id: u32) {
        self.channels.retain(|c| c.id != id);
        for p in self.patterns.iter_mut() {
            p.notes.remove(&id);
        }
    }

    /// Song length in ticks (end of last clip), at least one bar.
    pub fn song_len_ticks(&self) -> u32 {
        let p = self.playlist.iter().map(|c| c.start + c.len).max().unwrap_or(0);
        let a = self.audio_clips.iter().map(|c| c.start + c.len).max().unwrap_or(0);
        p.max(a).max(BAR_TICKS)
    }

    pub fn ticks_per_second(&self) -> f64 {
        self.bpm.max(1.0) as f64 * PPQ as f64 / 60.0
    }

    /// Load audio for every drum channel whose data is missing.
    /// Returns human-readable errors for samples that failed to load.
    pub fn resolve_samples(&mut self) -> Vec<String> {
        let mut errors = vec![];
        for ch in self.channels.iter_mut() {
            if let Instrument::Drum(d) = &mut ch.instrument {
                if d.data.is_some() {
                    continue;
                }
                match load_sample(&d.sample) {
                    Ok(s) => d.data = Some(Arc::new(s)),
                    Err(e) => errors.push(format!("{}: {e}", ch.name)),
                }
            }
            if let Instrument::Chop(c) = &mut ch.instrument {
                if let (None, Some(r)) = (&c.data, &c.sample) {
                    match load_sample(r) {
                        Ok(s) => c.data = Some(Arc::new(s)),
                        Err(e) => errors.push(format!("{}: {e}", ch.name)),
                    }
                }
            }
        }
        // Audio clips: each file is loaded once, even if cut into many clips.
        let mut cache: Vec<(PathBuf, Arc<SampleData>)> = self.audio_clips.iter().filter_map(|c| c.source.clone().map(|d| (c.file.clone(), d))).collect();
        for c in self.audio_clips.iter_mut().filter(|c| c.source.is_none()) {
            if let Some((_, d)) = cache.iter().find(|(f, _)| *f == c.file) {
                c.source = Some(d.clone());
                c.data.get_or_insert_with(|| d.clone());
                continue;
            }
            match crate::wav::read_audio(&c.file) {
                Ok(d) => {
                    let d = Arc::new(d);
                    cache.push((c.file.clone(), d.clone()));
                    c.source = Some(d.clone());
                    c.data.get_or_insert(d);
                }
                Err(e) => errors.push(format!("{}: {e}", c.name)),
            }
        }
        errors
    }

    /// Ember Chop: write one note per slice into `pattern`, at the slice's
    /// place in the original sample, so the pattern replays the sample as it
    /// was (ready to rearrange). Returns how many notes were added.
    pub fn chop_to_pattern(&mut self, channel: u32, pattern: u32) -> usize {
        let tps = self.ticks_per_second();
        let Some(ch) = self.channels.iter().find(|c| c.id == channel) else { return 0 };
        let Instrument::Chop(c) = &ch.instrument else { return 0 };
        let Some(data) = &c.data else { return 0 };
        let sr = data.sample_rate as f64;
        let frames = data.frames();
        let speed = 2f64.powf(c.params.pitch as f64 / 12.0);
        let mut notes = vec![];
        for i in 0..c.params.slices.len() {
            let Some((a, b)) = c.params.range(i, frames) else { continue };
            let start = (a as f64 / sr / speed * tps).round() as u32;
            let len = (((b - a) as f64 / sr / speed * tps).round() as u32).max(1);
            notes.push(Note { start, len, key: c.params.base_key.saturating_add(i as u8), vel: 0.9, slide: false });
        }
        let end = notes.iter().map(|n| n.start + n.len).max().unwrap_or(0);
        let Some(pat) = self.pattern_mut(pattern) else { return 0 };
        let list = pat.notes.entry(channel).or_default();
        list.clear();
        list.extend(notes.iter().copied());
        // Make the pattern long enough (whole steps).
        let steps = end.div_ceil(STEP_TICKS).max(pat.steps);
        pat.steps = steps.min(256);
        notes.len()
    }

    /// Change a clip's warp. The clip keeps covering the same part of the
    /// audio, so its length on the playlist follows the new stretch.
    pub fn set_clip_warp(&mut self, id: u32, warp: ClipWarp) {
        let bpm = self.bpm;
        if let Some(c) = self.audio_clip_mut(id) {
            let s0 = c.stretch(bpm);
            c.warp = warp;
            let s1 = c.stretch(bpm);
            c.len = ((c.len as f64 * s1 / s0).round() as u32).max(1);
        }
    }

    /// Apply Ember Pitch edits and warp right away (offline rendering / export).
    /// The app does the same in the background so the UI never waits.
    pub fn render_clip_edits(&mut self) {
        use ember_dsp::pitch_edit::analyze;
        let bpm = self.bpm;
        let mut curves: Vec<(PathBuf, Arc<ember_dsp::pitch_edit::PitchCurve>)> = vec![];
        for c in self.audio_clips.iter_mut() {
            let Some(src) = c.source.clone() else { continue };
            if !c.needs_render(bpm) {
                c.data = Some(src);
                c.data_stretch = 1.0;
                continue;
            }
            let curve = if c.pitch_edited() {
                Some(match curves.iter().find(|(f, _)| *f == c.file) {
                    Some((_, cv)) => cv.clone(),
                    None => {
                        let cv = Arc::new(analyze(&src));
                        curves.push((c.file.clone(), cv.clone()));
                        cv
                    }
                })
            } else {
                None
            };
            let s = c.stretch(bpm);
            c.data = Some(Arc::new(clip_audio(&src, curve.as_deref(), &c.pitch_notes, s, c.warp)));
            c.data_stretch = s;
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("project serializes")
    }

    pub fn from_json(s: &str) -> Result<Self, String> {
        let mut p: Project = serde_json::from_str(s).map_err(|e| e.to_string())?;
        if p.format_version > FORMAT_VERSION {
            return Err(format!("project format v{} is newer than this app (v{FORMAT_VERSION})", p.format_version));
        }
        if p.mixer.is_empty() {
            p.add_mixer_track("Master");
        }
        for ch in p.channels.iter_mut() {
            ch.mixer_track = ch.mixer_track.min(p.mixer.len() - 1);
        }
        for c in p.audio_clips.iter_mut() {
            c.mixer_track = c.mixer_track.min(p.mixer.len() - 1);
        }
        Ok(p)
    }

    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        // Write to a temp file then rename, so a crash never leaves a half-written project.
        let tmp = path.with_extension("ember.tmp");
        std::fs::write(&tmp, self.to_json()).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let s = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let mut p = Self::from_json(&s)?;
        p.resolve_samples();
        Ok(p)
    }
}

/// The audio a clip plays: its source with pitch edits (if a curve is given), then warp.
pub fn clip_audio(src: &SampleData, curve: Option<&ember_dsp::pitch_edit::PitchCurve>, notes: &[ember_dsp::pitch_edit::PitchNote], stretch: f64, warp: ClipWarp) -> SampleData {
    let edited;
    let base = match curve {
        Some(cv) if notes.iter().any(|n| n.is_edited()) => {
            edited = ember_dsp::pitch_edit::render(src, cv, notes);
            &edited
        }
        _ => src,
    };
    ember_dsp::warp::warp(base, stretch, warp.semitones, warp.mode)
}

pub fn load_sample(r: &SampleRef) -> Result<SampleData, String> {
    match r {
        SampleRef::Builtin(name) => ember_dsp::kit::builtin(name).ok_or_else(|| format!("unknown built-in sound '{name}'")),
        SampleRef::File(path) => crate::wav::read_audio(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_roundtrip_and_samples() {
        let mut p = Project::empty();
        let kick = p.add_channel("Kick", Instrument::drum("kick"), 1);
        let pat = p.patterns[0].id;
        p.pattern_mut(pat).unwrap().toggle_step(kick, 0, 60);
        p.pattern_mut(pat).unwrap().toggle_step(kick, 8, 60);
        p.add_effect(0, EffectKind::Limiter);
        let s = p.to_json();
        let mut q = Project::from_json(&s).unwrap();
        assert!(q.resolve_samples().is_empty());
        assert_eq!(q.pattern(pat).unwrap().notes_for(kick).len(), 2);
        assert!(q.pattern(pat).unwrap().has_step(kick, 8));
        q.pattern_mut(pat).unwrap().toggle_step(kick, 8, 60);
        assert!(!q.pattern(pat).unwrap().has_step(kick, 8));
        match &q.channels[0].instrument {
            Instrument::Drum(d) => assert!(d.data.is_some()),
            _ => panic!(),
        }
    }
}
