//! "Ember Drum": one-shot sampler for drums and chops.
//! Pitch per key, amp envelope, reverse, and choke groups
//! (e.g. a closed hat cuts an open hat in the same group).

use crate::sample::SampleData;
use crate::util::db_to_gain;

pub const MAX_VOICES: usize = 8;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct DrumParams {
    pub gain_db: f32,
    /// Semitones.
    pub pitch: f32,
    /// Key that plays the sample at its original pitch.
    pub root_key: u8,
    /// Follow note pitch (on for chops/808 samples, off for drums).
    pub key_track: bool,
    /// Attack fade-in, ms.
    pub attack: f32,
    /// Length before fade-out starts, as a fraction of the sample (0..1).
    pub length: f32,
    /// Fade-out after `length`, ms.
    pub fade: f32,
    pub reverse: bool,
    /// 0 = none. Channels in the same group choke each other.
    pub choke_group: u8,
}

impl Default for DrumParams {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            pitch: 0.0,
            root_key: 60,
            key_track: false,
            attack: 0.0,
            length: 1.0,
            fade: 20.0,
            reverse: false,
            choke_group: 0,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Voice {
    active: bool,
    pos: f64,
    rate: f64,
    vel: f32,
    age: u32,
    fade: f32,
    choking: bool,
}

pub struct Drum {
    sr: f32,
    voices: [Voice; MAX_VOICES],
    clock: u32,
}

impl Drum {
    pub fn new(sr: f32) -> Self {
        Self { sr, voices: [Voice::default(); MAX_VOICES], clock: 0 }
    }

    pub fn is_active(&self) -> bool {
        self.voices.iter().any(|v| v.active)
    }

    pub fn note_on(&mut self, p: &DrumParams, sample: &SampleData, key: u8, vel: f32) {
        if sample.frames() < 2 {
            return;
        }
        // A choke-group channel is monophonic: retrigger chokes itself.
        if p.choke_group != 0 {
            self.choke();
        }
        self.clock = self.clock.wrapping_add(1);
        let semis = p.pitch + if p.key_track { key as f32 - p.root_key as f32 } else { 0.0 };
        let rate = 2f64.powf(semis as f64 / 12.0) * (sample.sample_rate / self.sr) as f64;
        let idx = self.voices.iter().position(|v| !v.active).unwrap_or_else(|| {
            let mut best = 0;
            for (i, v) in self.voices.iter().enumerate() {
                if v.age < self.voices[best].age {
                    best = i;
                }
            }
            best
        });
        self.voices[idx] = Voice {
            active: true,
            pos: if p.reverse { (sample.frames() - 2) as f64 } else { 0.0 },
            rate,
            vel,
            age: self.clock,
            fade: 1.0,
            choking: false,
        };
    }

    /// Fast fade-out of all voices (choke).
    pub fn choke(&mut self) {
        for v in self.voices.iter_mut() {
            if v.active {
                v.choking = true;
            }
        }
    }

    pub fn panic(&mut self) {
        for v in self.voices.iter_mut() {
            v.active = false;
        }
    }

    pub fn process(&mut self, p: &DrumParams, sample: &SampleData, l: &mut [f32], r: &mut [f32]) {
        let frames = sample.frames();
        if frames < 2 {
            return;
        }
        let gain = db_to_gain(p.gain_db);
        let end = (frames as f64 * p.length.clamp(0.01, 1.0) as f64).max(2.0);
        let attack_frames = (p.attack.max(0.0) * 0.001 * sample.sample_rate) as f64;
        let fade_step = 1.0 / (p.fade.max(1.0) * 0.001 * self.sr);
        let choke_step = 1.0 / (0.004 * self.sr); // 4 ms choke
        for v in self.voices.iter_mut() {
            if !v.active {
                continue;
            }
            for i in 0..l.len() {
                // Distance travelled from the start, in source frames.
                let travelled = if p.reverse { (frames - 2) as f64 - v.pos } else { v.pos };
                if travelled >= end && !v.choking {
                    v.fade -= fade_step;
                }
                if v.choking {
                    v.fade -= choke_step;
                }
                if v.fade <= 0.0 || v.pos < 0.0 || v.pos >= (frames - 1) as f64 {
                    v.active = false;
                    break;
                }
                let atk = if attack_frames > 0.0 { (travelled / attack_frames).min(1.0) as f32 } else { 1.0 };
                let (sl, sr_) = sample.read(v.pos);
                let g = gain * v.vel * v.fade * atk;
                l[i] += sl * g;
                r[i] += sr_ * g;
                if p.reverse {
                    v.pos -= v.rate;
                } else {
                    v.pos += v.rate;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plays_and_chokes() {
        let sr = 48000.0;
        let s = SampleData::mono(sr, vec![0.5; 48000]);
        let p = DrumParams { choke_group: 1, ..Default::default() };
        let mut d = Drum::new(sr);
        d.note_on(&p, &s, 60, 1.0);
        let mut l = vec![0.0; 256];
        let mut r = vec![0.0; 256];
        d.process(&p, &s, &mut l, &mut r);
        assert!((l[100] - 0.5).abs() < 1e-3);
        d.choke();
        let mut l = vec![0.0; 1024];
        let mut r = vec![0.0; 1024];
        d.process(&p, &s, &mut l, &mut r);
        assert!(!d.is_active());
    }
}
