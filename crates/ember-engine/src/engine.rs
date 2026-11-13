//! The audio engine: sequencer + instruments + mixer.
//!
//! `Engine::render` is called from the audio thread (or offline). It does not
//! lock or do I/O. It allocates only in `set_project` when the project's
//! *structure* changes (channel/effect added or its type changed); parameter
//! edits are allocation-free.

use ember_dsp::effects::{EffectKind, EffectRt, FxContext};
use ember_dsp::instruments::{bass808::Bass808, drum::Drum, synth::Synth};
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
}

impl InstRt {
    fn new(kind: InstrumentKind, sr: f32) -> Self {
        match kind {
            InstrumentKind::Synth => InstRt::Synth(Synth::new(sr)),
            InstrumentKind::Bass808 => InstRt::Bass(Bass808::new(sr)),
            InstrumentKind::Drum => InstRt::Drum(Drum::new(sr)),
        }
    }

    fn kind(&self) -> InstrumentKind {
        match self {
            InstRt::Synth(_) => InstrumentKind::Synth,
            InstRt::Bass(_) => InstrumentKind::Bass808,
            InstRt::Drum(_) => InstrumentKind::Drum,
        }
    }

    fn note_on(&mut self, inst: &Instrument, key: u8, vel: f32, slide: bool) {
        match (self, inst) {
            (InstRt::Synth(s), Instrument::Synth(p)) => s.note_on(p, key, vel, slide),
            (InstRt::Bass(b), Instrument::Bass808(p)) => b.note_on(p, key, vel, slide),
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
            _ => {} // drums are one-shots
        }
    }

    fn all_off(&mut self) {
        match self {
            InstRt::Synth(s) => s.all_off(),
            InstRt::Bass(b) => b.all_off(),
            InstRt::Drum(_) => {}
        }
    }

    fn panic(&mut self) {
        match self {
            InstRt::Synth(s) => s.panic(),
            InstRt::Bass(b) => b.panic(),
            InstRt::Drum(d) => d.panic(),
        }
    }

    fn process(&mut self, inst: &Instrument, l: &mut [f32], r: &mut [f32]) {
        match (self, inst) {
            (InstRt::Synth(s), Instrument::Synth(p)) => s.process(p, l, r),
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

struct ChanRt {
    id: u32,
    inst: InstRt,
    l: Vec<f32>,
    r: Vec<f32>,
    gain: (f32, f32),
}

struct FxRt {
    id: u32,
    fx: EffectRt,
}

struct TrackRt {
    id: u32,
    fx: Vec<FxRt>,
    in_l: Vec<f32>,
    in_r: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    gain: (f32, f32),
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

pub struct Engine {
    sr: f32,
    project: Box<Project>,
    chans: Vec<ChanRt>,
    tracks: Vec<TrackRt>,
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
}

impl Engine {
    pub fn new(project: Project, sample_rate: f32) -> Self {
        let mode = PlayMode::Pattern(project.patterns.first().map(|p| p.id).unwrap_or(0));
        let mut e = Engine {
            sr: sample_rate,
            project: Box::new(Project::empty()),
            chans: vec![],
            tracks: vec![],
            playing: false,
            mode,
            pos: 0.0,
            elapsed: 0.0,
            pending: Vec::with_capacity(MAX_PENDING_OFFS),
            events: Vec::with_capacity(MAX_EVENTS),
            sc_l: vec![0.0; MAX_BLOCK],
            sc_r: vec![0.0; MAX_BLOCK],
            meters: vec![],
            master_peak: (0.0, 0.0),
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

    /// Swap in a new project snapshot; reuses runtime state (voices, reverb
    /// tails) for channels/effects whose id and type are unchanged.
    /// Returns the previous snapshot so the caller can drop it off-thread.
    pub fn set_project(&mut self, project: Box<Project>) -> Box<Project> {
        let sr = self.sr;
        // Channels
        let mut old: Vec<Option<ChanRt>> = std::mem::take(&mut self.chans).into_iter().map(Some).collect();
        let mut chans = Vec::with_capacity(project.channels.len());
        for ch in &project.channels {
            let kind = ch.instrument.kind();
            let reuse = old.iter_mut().find(|o| matches!(o, Some(c) if c.id == ch.id && c.inst.kind() == kind));
            let rt = match reuse.and_then(|o| o.take()) {
                Some(rt) => rt,
                None => ChanRt { id: ch.id, inst: InstRt::new(kind, sr), l: vec![0.0; MAX_BLOCK], r: vec![0.0; MAX_BLOCK], gain: fader(ch.volume_db, ch.pan, !ch.mute) },
            };
            chans.push(rt);
        }
        self.chans = chans;
        // Mixer tracks
        let mut old_t: Vec<Option<TrackRt>> = std::mem::take(&mut self.tracks).into_iter().map(Some).collect();
        let mut tracks = Vec::with_capacity(project.mixer.len());
        for t in &project.mixer {
            let mut rt = old_t
                .iter_mut()
                .find(|o| matches!(o, Some(x) if x.id == t.id))
                .and_then(|o| o.take())
                .unwrap_or_else(|| TrackRt {
                    id: t.id,
                    fx: vec![],
                    in_l: vec![0.0; MAX_BLOCK],
                    in_r: vec![0.0; MAX_BLOCK],
                    out_l: vec![0.0; MAX_BLOCK],
                    out_r: vec![0.0; MAX_BLOCK],
                    gain: fader(t.volume_db, t.pan, !t.mute),
                });
            let mut old_fx: Vec<Option<FxRt>> = std::mem::take(&mut rt.fx).into_iter().map(Some).collect();
            for slot in &t.effects {
                let kind: EffectKind = slot.params.kind();
                let fx = old_fx
                    .iter_mut()
                    .find(|o| matches!(o, Some(f) if f.id == slot.id && f.fx.kind() == kind))
                    .and_then(|o| o.take())
                    .unwrap_or_else(|| FxRt { id: slot.id, fx: EffectRt::new(kind, sr) });
                rt.fx.push(fx);
            }
            tracks.push(rt);
        }
        self.tracks = tracks;
        self.meters.resize(project.mixer.len(), TrackMeter::default());
        // Keep the play mode valid.
        if let PlayMode::Pattern(id) = self.mode {
            if project.pattern(id).is_none() {
                self.mode = PlayMode::Pattern(project.patterns.first().map(|p| p.id).unwrap_or(0));
            }
        }
        std::mem::replace(&mut self.project, project)
    }

    // ---- Transport -------------------------------------------------------

    pub fn play(&mut self) {
        self.playing = true;
    }

    pub fn stop(&mut self) {
        self.playing = false;
        self.pos = 0.0;
        self.release_all();
    }

    pub fn pause(&mut self) {
        self.playing = false;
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

    pub fn meters(&self) -> &[TrackMeter] {
        &self.meters
    }

    pub fn master_peak(&self) -> (f32, f32) {
        self.master_peak
    }

    fn loop_len(&self) -> f64 {
        match self.mode {
            PlayMode::Pattern(id) => self.project.pattern(id).map(|p| p.len_ticks()).unwrap_or(16 * STEP_TICKS) as f64,
            PlayMode::Song => self.project.song_len_ticks() as f64,
        }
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
                    if ce <= a || cs >= b + STEP_TICKS as f64 {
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

    /// Render audio. Buffers may be any length.
    pub fn render(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let n = out_l.len().min(out_r.len());
        let mut done = 0;
        while done < n {
            let len = (n - done).min(MAX_BLOCK);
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

        // 1. Sequencer: gather events for this block.
        if self.playing {
            let len = self.loop_len().max(1.0);
            if self.pos >= len {
                self.pos %= len;
            }
            let block_ticks = n as f64 * ticks_per_sample;
            let a = self.pos;
            let b = a + block_ticks;
            let elapsed0 = self.elapsed;
            if b <= len {
                self.collect_range(a, b, 0, samples_per_tick, elapsed0);
            } else {
                // Loop wrap inside this block.
                self.collect_range(a, len, 0, samples_per_tick, elapsed0);
                let first = ((len - a) * samples_per_tick) as usize;
                self.collect_range(0.0, b - len, first.min(n - 1), samples_per_tick, elapsed0 + (len - a));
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
            self.pos = b % len;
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
            for (ci, c) in self.chans.iter_mut().enumerate() {
                let inst = &self.project.channels[ci].instrument;
                c.inst.process(inst, &mut c.l[cursor..end], &mut c.r[cursor..end]);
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

        // 4. Insert tracks (1..): effects, fader, sum to master input.
        let bpm = self.project.bpm;
        let any_track_solo = self.project.mixer.iter().skip(1).any(|t| t.solo);
        for ti in 1..self.tracks.len() {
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
                let ctx = FxContext { bpm, sidechain: sc.map(|_| (&self.sc_l[..n], &self.sc_r[..n])) };
                let t = &mut self.tracks[ti];
                if let Some(fx) = t.fx.get_mut(fi) {
                    fx.fx.process(&slot.params, &ctx, &mut t.out_l[..n], &mut t.out_r[..n]);
                }
            }
            let audible = !mt.mute && (!any_track_solo || mt.solo);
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
            for i in 0..n {
                master.in_l[i] += t.out_l[i];
                master.in_r[i] += t.out_r[i];
            }
            let gr = t.fx.iter().map(|f| f.fx.gain_reduction_db()).fold(0.0, f32::max);
            self.meters[ti] = TrackMeter { peak_l: peak(&t.out_l[..n]), peak_r: peak(&t.out_r[..n]), gain_reduction_db: gr };
        }

        // 5. Master.
        if let Some(mt) = self.project.mixer.first() {
            let t = &mut self.tracks[0];
            out_l.copy_from_slice(&t.in_l[..n]);
            out_r.copy_from_slice(&t.in_r[..n]);
            let ctx = FxContext { bpm, sidechain: None };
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
