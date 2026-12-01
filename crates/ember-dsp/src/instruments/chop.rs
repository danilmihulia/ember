//! "Ember Chop": sample chopper. A loop or song is cut into slices (at its
//! hits, on an even grid, or by hand) and every slice gets its own key, so a
//! sample can be replayed, rearranged and flipped from the piano roll or pads.

use crate::sample::SampleData;
use crate::util::db_to_gain;

pub const MAX_VOICES: usize = 16;
pub const MAX_SLICES: usize = 128;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PlayMode {
    /// The slice plays to its end, whatever the note length.
    #[default]
    OneShot,
    /// The slice stops when the key is released.
    Gate,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ChopParams {
    /// Slice start positions in frames of the sample, ascending; slice i ends where i+1 starts.
    pub slices: Vec<u32>,
    /// Key of slice 1 (the next slices go up chromatically).
    pub base_key: u8,
    pub mode: PlayMode,
    /// One slice at a time: a new slice cuts the previous one (classic chop feel).
    pub mono: bool,
    /// ms
    pub attack: f32,
    /// Fade at the slice end / on release, ms.
    pub release: f32,
    /// Semitones (changes speed and pitch, like a sampler).
    pub pitch: f32,
    pub reverse: bool,
    pub gain_db: f32,
}

impl Default for ChopParams {
    fn default() -> Self {
        Self { slices: vec![], base_key: 48, mode: PlayMode::OneShot, mono: true, attack: 1.0, release: 15.0, pitch: 0.0, reverse: false, gain_db: 0.0 }
    }
}

impl ChopParams {
    /// Frame range of slice `i` in a sample of `frames` frames.
    pub fn range(&self, i: usize, frames: usize) -> Option<(usize, usize)> {
        let s = *self.slices.get(i)? as usize;
        let e = self.slices.get(i + 1).map_or(frames, |&e| e as usize).min(frames);
        (e > s + 1).then_some((s, e))
    }

    pub fn slice_for_key(&self, key: u8) -> Option<usize> {
        let i = key.checked_sub(self.base_key)? as usize;
        (i < self.slices.len()).then_some(i)
    }
}

fn mono(s: &SampleData) -> Vec<f32> {
    let c = s.channels.max(1);
    (0..s.frames()).map(|i| (0..c).map(|k| s.data[i * c + k]).sum::<f32>() / c as f32).collect()
}

/// Slices at the hits. `sensitivity` 0..1: higher = more slices (quieter hits count).
pub fn slice_by_transients(s: &SampleData, sensitivity: f32) -> Vec<u32> {
    let x = mono(s);
    let mut out = vec![0u32];
    for o in crate::warp::onsets_with(&x, s.sample_rate, sensitivity.clamp(0.0, 1.0)) {
        if o as u32 > out.last().copied().unwrap_or(0) + (0.03 * s.sample_rate) as u32 {
            out.push(o as u32);
        }
        if out.len() >= MAX_SLICES {
            break;
        }
    }
    out
}

/// `n` equal slices (e.g. 16 = sixteenth notes of a one-bar loop).
pub fn slice_evenly(frames: usize, n: usize) -> Vec<u32> {
    let n = n.clamp(1, MAX_SLICES);
    (0..n).map(|i| (i * frames / n) as u32).collect()
}

/// Move each slice start (except the first) to the nearest zero crossing within ±1 ms.
pub fn snap_to_zero(s: &SampleData, slices: &mut [u32]) {
    let x = mono(s);
    let w = (0.001 * s.sample_rate) as i64;
    for p in slices.iter_mut().skip(1) {
        let c = *p as i64;
        let best = (-w..=w)
            .map(|d| c + d)
            .filter(|&i| i > 0 && (i as usize) < x.len())
            .min_by(|&a, &b| x[a as usize].abs().total_cmp(&x[b as usize].abs()));
        if let Some(b) = best {
            *p = b as u32;
        }
    }
    let mut prev = 0;
    for p in slices.iter_mut() {
        if *p < prev {
            *p = prev;
        }
        prev = *p;
    }
}

#[derive(Clone, Copy, Default)]
struct Voice {
    active: bool,
    key: u8,
    /// Position inside the slice (frames from its start, or from its end when reversed).
    pos: f64,
    len: f64,
    start: usize,
    rate: f64,
    vel: f32,
    age: u32,
    /// Fade-out multiplier when released / cut (1 = none).
    fade: f32,
    fading: bool,
    held: bool,
}

pub struct Chopper {
    sr: f32,
    voices: [Voice; MAX_VOICES],
    clock: u32,
}

impl Chopper {
    pub fn new(sr: f32) -> Self {
        Self { sr, voices: [Voice::default(); MAX_VOICES], clock: 0 }
    }

    pub fn note_on(&mut self, p: &ChopParams, s: &SampleData, key: u8, vel: f32) {
        let Some(i) = p.slice_for_key(key) else { return };
        let Some((a, b)) = p.range(i, s.frames()) else { return };
        if p.mono {
            for v in self.voices.iter_mut().filter(|v| v.active) {
                v.fading = true;
            }
        }
        self.clock = self.clock.wrapping_add(1);
        let idx = self.voices.iter().position(|v| !v.active).unwrap_or_else(|| {
            let mut best = 0;
            for (k, v) in self.voices.iter().enumerate() {
                if v.age < self.voices[best].age {
                    best = k;
                }
            }
            best
        });
        let rate = 2f64.powf(p.pitch as f64 / 12.0) * (s.sample_rate / self.sr) as f64;
        self.voices[idx] = Voice { active: true, key, pos: 0.0, len: (b - a) as f64, start: a, rate, vel, age: self.clock, fade: 1.0, fading: false, held: true };
    }

    pub fn note_off(&mut self, p: &ChopParams, key: u8) {
        for v in self.voices.iter_mut().filter(|v| v.active && v.held && v.key == key) {
            v.held = false;
            if p.mode == PlayMode::Gate {
                v.fading = true;
            }
        }
    }

    pub fn all_off(&mut self) {
        for v in self.voices.iter_mut() {
            v.held = false;
            v.fading = true;
        }
    }

    pub fn panic(&mut self) {
        for v in self.voices.iter_mut() {
            v.active = false;
        }
    }

    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| v.active).count()
    }

    /// Adds output into `l`/`r`.
    pub fn process(&mut self, p: &ChopParams, s: &SampleData, l: &mut [f32], r: &mut [f32]) {
        let n = l.len().min(r.len());
        let gain = db_to_gain(p.gain_db);
        let attack = (p.attack.max(0.0) * 0.001 * s.sample_rate) as f64;
        let release = (p.release.max(0.5) * 0.001 * s.sample_rate) as f64;
        let fade_step = 1.0 / (p.release.max(0.5) * 0.001 * self.sr);
        for v in self.voices.iter_mut().filter(|v| v.active) {
            for i in 0..n {
                if v.pos >= v.len - 1.0 {
                    v.active = false;
                    break;
                }
                // Source position (reverse reads the slice from its end).
                let src = if p.reverse { v.start as f64 + v.len - 1.0 - v.pos } else { v.start as f64 + v.pos };
                let (sl, sr) = s.read(src);
                let mut g = v.vel * gain;
                if attack > 0.0 && v.pos < attack {
                    g *= (v.pos / attack) as f32;
                }
                let left = v.len - v.pos;
                if left < release {
                    g *= (left / release) as f32;
                }
                if v.fading {
                    v.fade -= fade_step;
                    if v.fade <= 0.0 {
                        v.active = false;
                        break;
                    }
                    g *= v.fade;
                }
                l[i] += sl * g;
                r[i] += sr * g;
                v.pos += v.rate;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48000.0;

    /// 8 hits, each a decaying tone of a different pitch, 0.25 s apart.
    fn loop_sample() -> SampleData {
        let step = (0.25 * SR) as usize;
        let mut x = vec![0.0f32; step * 8];
        for h in 0..8 {
            let hz = 200.0 + 100.0 * h as f32;
            for i in 0..step - 200 {
                let t = i as f32 / SR;
                x[h * step + i] = 0.8 * (std::f32::consts::TAU * hz * t).sin() * (-t / 0.05).exp();
            }
        }
        SampleData::mono(SR, x)
    }

    #[test]
    fn finds_every_hit() {
        let s = loop_sample();
        let sl = slice_by_transients(&s, 0.5);
        assert_eq!(sl.len(), 8, "{sl:?}");
        for (h, &p) in sl.iter().enumerate() {
            let want = h as i64 * 12000;
            assert!((p as i64 - want).abs() < 200, "hit {h}: {p} vs {want}");
        }
        // Even slicing.
        assert_eq!(slice_evenly(96000, 4), vec![0, 24000, 48000, 72000]);
    }

    #[test]
    fn each_key_plays_its_slice() {
        let s = loop_sample();
        let p = ChopParams { slices: slice_evenly(s.frames(), 8), ..Default::default() };
        for k in 0..8u8 {
            let mut c = Chopper::new(SR);
            c.note_on(&p, &s, p.base_key + k, 1.0);
            let mut l = vec![0.0; 12000];
            let mut r = vec![0.0; 12000];
            c.process(&p, &s, &mut l, &mut r);
            // Matches the source slice (after the 1 ms attack).
            let a = k as usize * 12000;
            for i in [100usize, 2000, 5000] {
                assert!((l[i] - s.data[a + i]).abs() < 1e-4, "slice {k} @{i}");
            }
            // Fades out by its end: no click, then stops.
            assert!(l[11999].abs() < 1e-3);
            assert_eq!(c.active_voices(), 0);
        }
        // Keys outside the slices are silent.
        let mut c = Chopper::new(SR);
        c.note_on(&p, &s, p.base_key + 8, 1.0);
        c.note_on(&p, &s, p.base_key - 1, 1.0);
        assert_eq!(c.active_voices(), 0);
    }

    #[test]
    fn mono_cuts_gate_stops_reverse_flips() {
        let s = loop_sample();
        let mut p = ChopParams { slices: slice_evenly(s.frames(), 8), ..Default::default() };
        let mut c = Chopper::new(SR);
        let mut l = vec![0.0; 256];
        let mut r = vec![0.0; 256];
        c.note_on(&p, &s, p.base_key, 1.0);
        c.process(&p, &s, &mut l, &mut r);
        c.note_on(&p, &s, p.base_key + 1, 1.0);
        let mut l = vec![0.0; 4800];
        let mut r = vec![0.0; 4800];
        c.process(&p, &s, &mut l, &mut r);
        assert_eq!(c.active_voices(), 1, "mono: the new slice cut the old one");
        // Gate: release stops it.
        p.mode = PlayMode::Gate;
        let mut c = Chopper::new(SR);
        c.note_on(&p, &s, p.base_key, 1.0);
        c.note_off(&p, p.base_key);
        c.process(&p, &s, &mut l, &mut r);
        assert_eq!(c.active_voices(), 0);
        // Reverse: starts with the slice's (quiet) tail.
        p.mode = PlayMode::OneShot;
        p.reverse = true;
        p.release = 1.0;
        let mut c = Chopper::new(SR);
        c.note_on(&p, &s, p.base_key, 1.0);
        let mut l = vec![0.0; 12000];
        let mut r = vec![0.0; 12000];
        c.process(&p, &s, &mut l, &mut r);
        let early = l[..2000].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let late = l[10000..11800].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(late > 10.0 * early, "reversed: quiet → loud ({early} → {late})");
    }

    #[test]
    fn pitch_changes_speed() {
        let s = loop_sample();
        let p = ChopParams { slices: slice_evenly(s.frames(), 8), pitch: 12.0, ..Default::default() };
        let mut c = Chopper::new(SR);
        c.note_on(&p, &s, p.base_key, 1.0);
        let mut l = vec![0.0; 12000];
        let mut r = vec![0.0; 12000];
        c.process(&p, &s, &mut l, &mut r);
        // Octave up = twice as fast: the slice is over after ~6000 samples.
        let last = l.iter().rposition(|v| v.abs() > 1e-6).unwrap();
        assert!((5800..6001).contains(&last), "ended at {last}");
    }

    #[test]
    fn zero_snap_moves_to_quiet_points() {
        let s = loop_sample();
        let mut sl = slice_evenly(s.frames(), 8);
        for p in sl.iter_mut().skip(1) {
            *p += 7;
        }
        snap_to_zero(&s, &mut sl);
        for &p in &sl[1..] {
            assert!(s.data[p as usize].abs() < 0.01, "{p}: {}", s.data[p as usize]);
        }
    }
}
