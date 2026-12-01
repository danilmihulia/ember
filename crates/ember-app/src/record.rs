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
