//! MIDI input from any keyboard / pad controller (via midir: CoreMIDI, WinMM, ALSA).
//!
//! Path of a key press, chosen for the lowest latency:
//!   device thread (midir callback) -> `parse` -> lock-free ring -> audio thread
//!   -> `MidiRouter` (target channel, sustain pedal) -> engine.live_note
//!   -> ring back to the UI (`Played`, stamped with the transport tick) for recording.
//! The UI frame rate is never in the way of the sound.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use midir::{Ignore, MidiInput, MidiInputConnection};

/// A parsed MIDI message (omni: the MIDI channel is ignored).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MidiMsg {
    NoteOn { key: u8, vel: f32 },
    NoteOff { key: u8 },
    /// Sustain pedal (CC 64).
    Sustain(bool),
    /// CC 120 / 123: all sound / notes off.
    AllOff,
}

/// Parse one MIDI 1.0 message. Unknown / irrelevant messages give `None`.
pub fn parse(bytes: &[u8]) -> Option<MidiMsg> {
    let status = *bytes.first()?;
    let kind = status & 0xF0;
    let d1 = bytes.get(1).copied().unwrap_or(0) & 0x7F;
    let d2 = bytes.get(2).copied().unwrap_or(0) & 0x7F;
    match kind {
        0x90 if bytes.len() >= 3 && d2 > 0 => Some(MidiMsg::NoteOn { key: d1, vel: d2 as f32 / 127.0 }),
        0x90 | 0x80 if bytes.len() >= 3 => Some(MidiMsg::NoteOff { key: d1 }),
        0xB0 if bytes.len() >= 3 => match d1 {
            64 => Some(MidiMsg::Sustain(d2 >= 64)),
            120 | 123 => Some(MidiMsg::AllOff),
            _ => None,
        },
        _ => None,
    }
}

/// A note that actually sounded, reported to the UI (for recording / key highlight).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Played {
    pub channel: u32,
    pub key: u8,
    pub vel: f32,
    pub on: bool,
    /// Transport position when the note was handled, in ticks.
    pub tick: f64,
}

const NONE: u32 = u32::MAX;

/// Audio-thread state: which channel each held key went to, and the sustain pedal.
/// No allocation; a note-off always reaches the channel its note-on went to, even
/// if the user switched channels in between.
pub struct MidiRouter {
    held: [u32; 128],
    /// Key released while the pedal was down (still sounding).
    sustained: [bool; 128],
    pedal: bool,
}

impl Default for MidiRouter {
    fn default() -> Self {
        Self { held: [NONE; 128], sustained: [false; 128], pedal: false }
    }
}

impl MidiRouter {
    /// Route one message. `emit(channel, key, vel, on)` is called for every note
    /// event that should reach the engine. `target` = channel id or `u32::MAX`.
    pub fn route(&mut self, msg: MidiMsg, target: u32, mut emit: impl FnMut(u32, u8, f32, bool)) {
        match msg {
            MidiMsg::NoteOn { key, vel } => {
                let k = key as usize;
                if self.held[k] != NONE {
                    // Re-strike of a key still sounding (sustain): end the old note first.
                    emit(self.held[k], key, 0.0, false);
                    self.held[k] = NONE;
                }
                self.sustained[k] = false;
                if target != NONE {
                    self.held[k] = target;
                    emit(target, key, vel, true);
                }
            }
            MidiMsg::NoteOff { key } => {
                let k = key as usize;
                if self.held[k] == NONE {
                    return;
                }
                if self.pedal {
                    self.sustained[k] = true;
                } else {
                    emit(self.held[k], key, 0.0, false);
                    self.held[k] = NONE;
                }
            }
            MidiMsg::Sustain(down) => {
                self.pedal = down;
                if !down {
                    for k in 0..128 {
                        if self.sustained[k] {
                            self.sustained[k] = false;
                            if self.held[k] != NONE {
                                emit(self.held[k], k as u8, 0.0, false);
                                self.held[k] = NONE;
                            }
                        }
                    }
                }
            }
            MidiMsg::AllOff => {
                for k in 0..128 {
                    if self.held[k] != NONE {
                        emit(self.held[k], k as u8, 0.0, false);
                        self.held[k] = NONE;
                    }
                    self.sustained[k] = false;
                }
            }
        }
    }
}

/// A finished recorded note in transport ticks (before mapping into a pattern).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Take {
    pub channel: u32,
    pub key: u8,
    pub vel: f32,
    pub start: f64,
    pub end: f64,
}

/// Pairs note-ons with note-offs coming back from the audio thread.
pub struct Recorder {
    open: [Option<(f64, f32, u32)>; 128],
}

impl Default for Recorder {
    fn default() -> Self {
        Self { open: [None; 128] }
    }
}

impl Recorder {
    pub fn feed(&mut self, p: Played) -> Option<Take> {
        let k = p.key as usize & 127;
        if p.on {
            // A missing note-off (should not happen) closes the old note here.
            let prev = self.open[k].replace((p.tick, p.vel, p.channel));
            prev.map(|(start, vel, channel)| Take { channel, key: p.key, vel, start, end: p.tick })
        } else {
            self.open[k].take().map(|(start, vel, channel)| Take { channel, key: p.key, vel, start, end: p.tick })
        }
    }

    /// Close every held note at `now` (recording stopped while keys are down).
    pub fn flush(&mut self, now: f64) -> Vec<Take> {
        let mut out = vec![];
        for (k, slot) in self.open.iter_mut().enumerate() {
            if let Some((start, vel, channel)) = slot.take() {
                out.push(Take { channel, key: k as u8, vel, start, end: now });
            }
        }
        out
    }

    /// Forget held notes without producing takes.
    pub fn clear(&mut self) {
        self.open = [None; 128];
    }
}

/// Map a take into a pattern of `pat_len` ticks. `local_start` = where the note
/// started relative to the pattern start (may exceed `pat_len`; wrapped here).
/// `quant` > 1 snaps the start to that grid; length is kept, at least 1/64 note.
pub fn take_to_note(take: &Take, local_start: f64, pat_len: u32, quant: u32) -> crate::project::Note {
    let plen = pat_len.max(1) as f64;
    let mut dur = take.end - take.start;
    if dur < 0.0 {
        dur += plen; // the loop wrapped while the key was held
    }
    let mut start = local_start.rem_euclid(plen);
    if quant > 1 {
        start = (start / quant as f64).round() * quant as f64;
        start = start.rem_euclid(plen);
    }
    let min = (crate::project::STEP_TICKS / 4) as f64;
    let len = dur.max(min).min(plen).round() as u32;
    crate::project::Note { start: start.round() as u32 % pat_len.max(1), len, key: take.key, vel: take.vel.clamp(0.0, 1.0), slide: false }
}

pub type MidiSink = Arc<Mutex<Option<rtrb::Producer<MidiMsg>>>>;

/// UI-side owner of the MIDI port connections. Connects to every port the user
/// has not disabled, and picks up devices plugged in later (`sync`).
pub struct MidiHub {
    conns: Vec<(String, MidiInputConnection<()>)>,
    sink: MidiSink,
    /// Messages received (for the activity light).
    pub activity: Arc<AtomicU64>,
    pub error: Option<String>,
}

impl Default for MidiHub {
    fn default() -> Self {
        Self::new()
    }
}

impl MidiHub {
    pub fn new() -> Self {
        Self { conns: vec![], sink: Arc::new(Mutex::new(None)), activity: Arc::new(AtomicU64::new(0)), error: None }
    }

    /// Where messages go (the audio stream's MIDI ring). Replace when audio restarts.
    pub fn set_sink(&mut self, p: Option<rtrb::Producer<MidiMsg>>) {
        if let Ok(mut s) = self.sink.lock() {
            *s = p;
        }
    }

    /// Names of the ports currently connected.
    pub fn connected(&self) -> Vec<String> {
        self.conns.iter().map(|c| c.0.clone()).collect()
    }

    /// Connect to new ports, drop ports that vanished or were disabled.
    pub fn sync(&mut self, disabled: &[String]) {
        let available = list_ports();
        let keep = |name: &String| available.contains(name) && !disabled.contains(name);
        let mut i = 0;
        while i < self.conns.len() {
            if keep(&self.conns[i].0) {
                i += 1;
            } else {
                let (_, c) = self.conns.remove(i);
                c.close();
            }
        }
        for name in available {
            if disabled.contains(&name) || self.conns.iter().any(|c| c.0 == name) {
                continue;
            }
            match self.connect(&name) {
                Ok(c) => {
                    self.conns.push((name, c));
                    self.error = None;
                }
                Err(e) => self.error = Some(format!("{name}: {e}")),
            }
        }
    }

    fn connect(&self, name: &str) -> Result<MidiInputConnection<()>, String> {
        let mut input = MidiInput::new("Ember").map_err(|e| e.to_string())?;
        input.ignore(Ignore::All);
        let ports = input.ports();
        let port = ports.iter().zip(port_names(&input)).find(|(_, n)| n == name).map(|(p, _)| p.clone()).ok_or("port vanished")?;
        let sink = self.sink.clone();
        let activity = self.activity.clone();
        input
            .connect(
                &port,
                "ember-in",
                move |_stamp, bytes, _| {
                    if let Some(msg) = parse(bytes) {
                        activity.fetch_add(1, Ordering::Relaxed);
                        if let Ok(mut s) = sink.lock() {
                            if let Some(p) = s.as_mut() {
                                let _ = p.push(msg);
                            }
                        }
                    }
                },
                (),
            )
            .map_err(|e| e.to_string())
    }
}

/// Port display names; identical devices get " #2", " #3" so each stays distinct.
fn port_names(input: &MidiInput) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for p in input.ports() {
        let base = input.port_name(&p).unwrap_or_else(|_| "MIDI device".into());
        let mut name = base.clone();
        let mut n = 2;
        while out.contains(&name) {
            name = format!("{base} #{n}");
            n += 1;
        }
        out.push(name);
    }
    out
}

/// All MIDI input ports on the system.
pub fn list_ports() -> Vec<String> {
    MidiInput::new("Ember scan").map(|i| port_names(&i)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_notes_and_pedal() {
        assert_eq!(parse(&[0x90, 60, 127]), Some(MidiMsg::NoteOn { key: 60, vel: 1.0 }));
        assert_eq!(parse(&[0x93, 60, 0]), Some(MidiMsg::NoteOff { key: 60 }));
        assert_eq!(parse(&[0x80, 61, 40]), Some(MidiMsg::NoteOff { key: 61 }));
        assert_eq!(parse(&[0xB0, 64, 127]), Some(MidiMsg::Sustain(true)));
        assert_eq!(parse(&[0xB0, 64, 0]), Some(MidiMsg::Sustain(false)));
        assert_eq!(parse(&[0xB0, 123, 0]), Some(MidiMsg::AllOff));
        assert_eq!(parse(&[0xF8]), None); // clock
        assert_eq!(parse(&[0x90, 60]), None); // truncated
        assert_eq!(parse(&[]), None);
    }

    fn run(r: &mut MidiRouter, msg: MidiMsg, target: u32) -> Vec<(u32, u8, bool)> {
        let mut v = vec![];
        r.route(msg, target, |c, k, _, on| v.push((c, k, on)));
        v
    }

    #[test]
    fn note_off_follows_its_note_on_channel() {
        let mut r = MidiRouter::default();
        assert_eq!(run(&mut r, MidiMsg::NoteOn { key: 60, vel: 0.5 }, 1), vec![(1, 60, true)]);
        // User selects another channel while the key is held.
        assert_eq!(run(&mut r, MidiMsg::NoteOff { key: 60 }, 2), vec![(1, 60, false)]);
        assert_eq!(run(&mut r, MidiMsg::NoteOff { key: 60 }, 2), vec![]);
    }

    #[test]
    fn sustain_holds_until_pedal_up_and_restrike_ends_old_note() {
        let mut r = MidiRouter::default();
        run(&mut r, MidiMsg::Sustain(true), 1);
        run(&mut r, MidiMsg::NoteOn { key: 60, vel: 0.5 }, 1);
        assert_eq!(run(&mut r, MidiMsg::NoteOff { key: 60 }, 1), vec![]);
        assert_eq!(run(&mut r, MidiMsg::NoteOn { key: 60, vel: 0.5 }, 1), vec![(1, 60, false), (1, 60, true)]);
        run(&mut r, MidiMsg::NoteOff { key: 60 }, 1);
        assert_eq!(run(&mut r, MidiMsg::Sustain(false), 1), vec![(1, 60, false)]);
        assert_eq!(run(&mut r, MidiMsg::Sustain(false), 1), vec![]);
    }

    #[test]
    fn all_off_releases_everything() {
        let mut r = MidiRouter::default();
        run(&mut r, MidiMsg::NoteOn { key: 60, vel: 0.5 }, 1);
        run(&mut r, MidiMsg::NoteOn { key: 64, vel: 0.5 }, 3);
        assert_eq!(run(&mut r, MidiMsg::AllOff, 1), vec![(1, 60, false), (3, 64, false)]);
    }

    #[test]
    fn no_target_means_silence() {
        let mut r = MidiRouter::default();
        assert_eq!(run(&mut r, MidiMsg::NoteOn { key: 60, vel: 0.5 }, u32::MAX), vec![]);
        assert_eq!(run(&mut r, MidiMsg::NoteOff { key: 60 }, u32::MAX), vec![]);
    }

    #[test]
    fn recorder_pairs_and_maps_into_pattern() {
        let mut rec = Recorder::default();
        let p = |key, on, tick| Played { channel: 1, key, vel: 0.5, on, tick };
        assert_eq!(rec.feed(p(60, true, 100.0)), None);
        let t = rec.feed(p(60, false, 150.0)).unwrap();
        assert_eq!((t.start, t.end), (100.0, 150.0));
        // 1/16 grid = 24 ticks: 100 -> 96. Length kept.
        let n = take_to_note(&t, t.start, 384, 24);
        assert_eq!((n.start, n.len, n.key), (96, 50, 60));
        // Unquantized.
        assert_eq!(take_to_note(&t, t.start, 384, 1).start, 100);
        // Started late in the last step -> rounds to the pattern start, not past the end.
        let late = Take { channel: 1, key: 60, vel: 0.5, start: 380.0, end: 20.0 };
        let n = take_to_note(&late, 380.0, 384, 24);
        assert_eq!((n.start, n.len), (0, 24));
        // Held keys are closed on stop.
        rec.feed(p(62, true, 200.0));
        let f = rec.flush(260.0);
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].key, f[0].end), (62, 260.0));
        // Very short taps get a minimum length.
        assert_eq!(take_to_note(&Take { end: 100.5, ..t }, 100.0, 384, 1).len, 6);
    }
}
