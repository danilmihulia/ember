//! MIDI keyboards in the app: port management, the channel they play, and
//! recording played notes into the current pattern.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use ember_engine::midi::{self, MidiHub, Played, Recorder, Take};
use ember_engine::project::{Note, STEP_TICKS};

use crate::app::{EmberApp, Selection};

pub struct MidiState {
    pub hub: MidiHub,
    /// Ports seen at the last scan (for the settings window).
    pub ports: Vec<String>,
    last_scan: Option<Instant>,
    /// Channel the keyboard plays (last selected channel).
    pub target: Option<u32>,
    /// Record armed: notes played while the transport runs go into the pattern.
    pub armed: bool,
    /// Snap recorded note starts to 1/16.
    pub quantize: bool,
    recorder: Recorder,
    /// An undo checkpoint was made for the current recording pass.
    pass_checkpointed: bool,
    played: Vec<Played>,
    seen_activity: u64,
    pub lit_until: Option<Instant>,
    /// Keys currently held (for the piano roll keyboard highlight).
    pub held: [bool; 128],
}

impl Default for MidiState {
    fn default() -> Self {
        Self {
            hub: MidiHub::new(),
            ports: vec![],
            last_scan: None,
            target: None,
            armed: false,
            quantize: true,
            recorder: Recorder::default(),
            pass_checkpointed: false,
            played: Vec::with_capacity(256),
            seen_activity: 0,
            lit_until: None,
            held: [false; 128],
        }
    }
}

impl MidiState {
    pub fn rescan_now(&mut self) {
        self.last_scan = None;
    }

    pub fn active(&self) -> bool {
        self.lit_until.is_some_and(|t| t > Instant::now())
    }
}

/// Every frame: keep ports connected, route to the selected channel, record.
pub fn tick(app: &mut EmberApp) {
    // Hot-plug: rescan every 2 s.
    let due = app.midi.last_scan.is_none_or(|t| t.elapsed() > Duration::from_secs(2));
    if due {
        app.midi.last_scan = Some(Instant::now());
        app.midi.ports = midi::list_ports();
        let disabled = app.audio_config.midi_disabled.clone();
        app.midi.hub.sync(&disabled);
    }

    // A (re)started audio stream hands out a fresh MIDI input once.
    if let Some(a) = &mut app.audio {
        if let Some(p) = a.take_midi_input() {
            app.midi.hub.set_sink(Some(p));
        }
    }

    if let Selection::Channel(id) = app.selection {
        app.midi.target = Some(id);
    }
    if app.midi.target.is_some_and(|id| app.project.channel_index(id).is_none()) {
        app.midi.target = app.project.channels.first().map(|c| c.id);
    }
    if let Some(a) = &app.audio {
        a.shared().midi_target.store(app.midi.target.unwrap_or(u32::MAX), Ordering::Relaxed);
    }

    let act = app.midi.hub.activity.load(Ordering::Relaxed);
    if act != app.midi.seen_activity {
        app.midi.seen_activity = act;
        app.midi.lit_until = Some(Instant::now() + Duration::from_millis(150));
    }

    let mut played = std::mem::take(&mut app.midi.played);
    played.clear();
    if let Some(a) = &mut app.audio {
        a.poll_played(&mut played);
    }
    let playing = app.is_playing();
    let recording = app.midi.armed && playing;
    for p in &played {
        app.midi.held[p.key as usize & 127] = p.on;
        if recording {
            if let Some(take) = app.midi.recorder.feed(*p) {
                commit(app, take);
            }
        }
    }
    app.midi.played = played;

    if !recording {
        // Transport stopped mid-take: keep what was held up to the stop point.
        let now = app.position_ticks();
        for take in app.midi.recorder.flush(now) {
            commit(app, take);
        }
        app.midi.pass_checkpointed = false;
    }
}

/// Where `tick` falls inside the current pattern (song mode: via its clip).
fn local_tick(app: &EmberApp, tick: f64) -> f64 {
    if app.song_mode {
        if let Some(c) = app.project.playlist.iter().find(|c| c.pattern == app.current_pattern && (c.start as f64) <= tick && tick < (c.start + c.len) as f64) {
            return tick - c.start as f64;
        }
    }
    tick
}

fn commit(app: &mut EmberApp, take: Take) {
    let Some(pat) = app.project.pattern(app.current_pattern) else { return };
    let quant = if app.midi.quantize { STEP_TICKS } else { 1 };
    let note: Note = midi::take_to_note(&take, local_tick(app, take.start), pat.len_ticks(), quant);
    if !app.midi.pass_checkpointed {
        app.checkpoint(); // the whole pass is one undo step
        app.midi.pass_checkpointed = true;
    }
    let pid = app.current_pattern;
    if let Some(p) = app.project.pattern_mut(pid) {
        let notes = p.notes.entry(take.channel).or_default();
        // Overdubbing the same key at the same spot replaces it instead of stacking.
        notes.retain(|n| !(n.key == note.key && n.start == note.start));
        notes.push(note);
        notes.sort_by_key(|n| (n.start, n.key));
    }
    app.touch();
}

// ---- Audio recording -------------------------------------------------------

use ember_engine::audio::{Command, RecChunk};
use ember_engine::project::InputSel;

/// One continuous pass of captured input (a new pass starts at every loop wrap).
struct Pass {
    tick: f64,
    next_tick: f64,
    frames: Vec<f32>,
    wrapped: bool,
}

pub struct AudioRec {
    pub metronome: bool,
    pub count_in: bool,
    pub input_level: (f32, f32),
    current: Option<Pass>,
    /// (mixer track, input) armed when the pass started.
    armed: Vec<(usize, InputSel)>,
    chunks: Vec<RecChunk>,
    frames: Vec<f32>,
    sent_metronome: Option<bool>,
    sent_recording: Option<bool>,
    take_no: u32,
}

impl Default for AudioRec {
    fn default() -> Self {
        Self {
            metronome: false,
            count_in: true,
            input_level: (0.0, 0.0),
            current: None,
            armed: vec![],
            chunks: Vec::with_capacity(1024),
            frames: Vec::with_capacity(1 << 16),
            sent_metronome: None,
            sent_recording: None,
            take_no: 0,
        }
    }
}

/// Mixer tracks that will record (armed, with an input).
pub fn armed_tracks(app: &EmberApp) -> Vec<(usize, InputSel)> {
    app.project.mixer.iter().enumerate().skip(1).filter(|(_, t)| t.arm && t.input != InputSel::None).map(|(i, t)| (i, t.input)).collect()
}

/// Start the transport the way recording wants it (song mode, count-in).
pub fn start_recording_transport(app: &mut EmberApp) {
    let audio = !armed_tracks(app).is_empty();
    if audio {
        app.song_mode = true;
    }
    app.sync_mode();
    if audio && app.rec.count_in {
        app.send(Command::PlayCountIn(1));
    } else {
        app.send(Command::Play);
    }
}

pub fn audio_tick(app: &mut EmberApp) {
    // Input meter (peak hold with decay), then reset the shared peak.
    if let Some(a) = &app.audio {
        let sh = a.shared();
        let (l, r) = (sh.input_peak[0].get(), sh.input_peak[1].get());
        sh.input_peak[0].set(0.0);
        sh.input_peak[1].set(0.0);
        let d = &mut app.rec.input_level;
        *d = (l.max(d.0 * 0.9), r.max(d.1 * 0.9));
    }
    // Open the input the first time a track asks for it.
    let wants_input = app.project.mixer.iter().any(|t| t.input != InputSel::None);
    if wants_input && app.audio.as_ref().is_some_and(|a| !a.has_input() && a.input_error.is_none()) {
        let cfg = app.audio_config.clone();
        crate::settings::restart_audio(app, &cfg);
        app.rec.sent_metronome = None;
        app.rec.sent_recording = None;
    }
    if app.rec.sent_metronome != Some(app.rec.metronome) {
        app.rec.sent_metronome = Some(app.rec.metronome);
        app.send(Command::Metronome(app.rec.metronome));
    }
    let armed_audio = app.midi.armed && !armed_tracks(app).is_empty();
    if app.rec.sent_recording != Some(armed_audio) {
        app.rec.sent_recording = Some(armed_audio);
        app.send(Command::Recording(armed_audio));
    }
    let tps = app.project.ticks_per_second();
    let mut chunks = std::mem::take(&mut app.rec.chunks);
    let mut frames = std::mem::take(&mut app.rec.frames);
    chunks.clear();
    frames.clear();
    let mut sr = 48000.0;
    if let Some(a) = &mut app.audio {
        a.shared().rec_audio.store(armed_audio, Ordering::Relaxed);
        a.poll_recorded(&mut chunks, &mut frames);
        sr = a.sample_rate as f64;
    }
    let ticks_per_frame = tps / sr;
    let mut at = 0;
    for c in &chunks {
        let n = c.frames as usize * 2;
        let data = &frames[at..at + n];
        at += n;
        let wrapped = app.rec.current.as_ref().is_some_and(|p| ember_engine::take::is_wrap(p.next_tick, c.tick, c.frames, ticks_per_frame));
        if wrapped {
            if let Some(mut p) = app.rec.current.take() {
                p.wrapped = true;
                finish(app, p, sr);
            }
        }
        if app.rec.current.is_none() {
            app.rec.armed = armed_tracks(app);
            app.rec.current = Some(Pass { tick: c.tick, next_tick: c.tick, frames: Vec::with_capacity(sr as usize * 2 * 30), wrapped: false });
        }
        if let Some(p) = app.rec.current.as_mut() {
            p.frames.extend_from_slice(data);
            p.next_tick = c.tick + c.frames as f64 * ticks_per_frame;
        }
    }
    app.rec.chunks = chunks;
    app.rec.frames = frames;
    if !(armed_audio && app.is_playing()) {
        if let Some(p) = app.rec.current.take() {
            finish(app, p, sr);
        }
    }
}

fn recordings_dir(app: &EmberApp) -> std::path::PathBuf {
    if let Some(p) = &app.path {
        let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Project".into());
        return p.parent().unwrap_or(std::path::Path::new(".")).join(format!("{stem} Recordings"));
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(std::path::PathBuf::from).unwrap_or_default();
    home.join("Music").join("Ember").join("Recordings")
}

fn safe_name(s: &str) -> String {
    s.chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' { c } else { '_' }).collect::<String>().trim().to_string()
}

/// Turn a finished pass into one WAV + audio clip per armed track.
fn finish(app: &mut EmberApp, pass: Pass, sr: f64) {
    let n = pass.frames.len() / 2;
    if n < (sr * 0.05) as usize || app.rec.armed.is_empty() {
        return; // too short to keep
    }
    let tps = app.project.ticks_per_second();
    let dir = recordings_dir(app);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        app.status = format!("Cannot create {}: {e}", dir.display());
        return;
    }
    let secs = n as f64 / sr;
    let loop_end = app.project.loop_region.map(|r| r.1).filter(|_| pass.wrapped);
    let (start, offset, len) = ember_engine::take::place(pass.tick, n, sr, tps, loop_end);
    app.checkpoint();
    app.rec.take_no += 1;
    let take_no = app.rec.take_no;
    let armed = app.rec.armed.clone();
    let mut last = None;
    for (mt, sel) in armed {
        let (l, r): (Vec<f32>, Vec<f32>) = pass.frames.chunks(2).map(|f| sel.pick(f[0], f[1])).unzip();
        let tname = app.project.mixer.get(mt).map(|t| t.name.clone()).unwrap_or_else(|| format!("Track {mt}"));
        let mut file = dir.join(format!("{} take {take_no}.wav", safe_name(&tname)));
        let mut k = 2;
        while file.exists() {
            file = dir.join(format!("{} take {take_no}-{k}.wav", safe_name(&tname)));
            k += 1;
        }
        if let Err(e) = ember_engine::wav::write_wav(&file, &l, &r, sr as u32) {
            app.status = format!("Could not save recording: {e}");
            continue;
        }
        let channels = if sel == InputSel::Stereo { 2 } else { 1 };
        let data = if channels == 1 { l } else { l.iter().zip(&r).flat_map(|(a, b)| [*a, *b]).collect() };
        let data = std::sync::Arc::new(ember_dsp::sample::SampleData { channels, sample_rate: sr as f32, data });
        // Row: where this track's audio already is, else the first empty row.
        let row = app.project.audio_clips.iter().find(|c| c.mixer_track == mt).map(|c| c.track).unwrap_or_else(|| {
            (0..).find(|r| !app.project.audio_clips.iter().any(|c| c.track == *r) && !app.project.playlist.iter().any(|c| c.track == *r)).unwrap_or(0)
        });
        // Takes over the same spot form a comping group; the newest plays,
        // older ones are muted (pick parts of them in the playlist's take lanes).
        let end = start + len;
        let under: Vec<u32> = app.project.audio_clips.iter().filter(|c| c.track == row && c.start < end && start < c.start + c.len).map(|c| c.id).collect();
        let mut group = app.project.audio_clips.iter().filter(|c| under.contains(&c.id)).map(|c| c.group).find(|g| *g != 0).unwrap_or(0);
        if group == 0 {
            group = app.project.alloc_id();
        }
        let mut lane = app.project.group_lanes(group);
        for c in app.project.audio_clips.iter_mut().filter(|c| under.contains(&c.id)) {
            c.mute = true;
            if c.group == 0 {
                c.group = group;
                c.lane = lane;
                lane += 1;
            }
        }
        let id = app.project.add_audio_clip(file, data, row, start, mt);
        if let Some(c) = app.project.audio_clip_mut(id) {
            c.offset = offset;
            c.len = len;
            c.name = format!("{tname} take {take_no}");
            c.group = group;
            c.lane = lane;
        }
        while app.project.playlist_rows <= row {
            app.project.playlist_rows += 1;
        }
        if lane > 0 {
            app.playlist.expanded.insert(row);
        }
        last = Some(id);
    }
    if let Some(id) = last {
        app.selection = Selection::Audio(id);
        app.status = format!("Recorded take {take_no} ({secs:.1} s) in {}", dir.display());
    }
    app.touch();
}
