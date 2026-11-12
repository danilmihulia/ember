//! "Ember Synth": polyphonic two-oscillator subtractive synth with unison.
//! Covers pads, leads, plucks, bells and keys for rap/pop.

use crate::env::{Adsr, AdsrParams};
use crate::filter::Svf;
use crate::osc::{Osc, Wave};
use crate::util::{db_to_gain, key_to_hz};

pub const MAX_VOICES: usize = 12;
pub const MAX_UNISON: usize = 5;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SynthParams {
    pub osc1: Wave,
    pub osc2: Wave,
    /// semitones
    pub osc2_semi: f32,
    /// cents
    pub osc2_fine: f32,
    /// 0 = only osc1, 1 = only osc2
    pub osc_mix: f32,
    pub unison: u8,
    /// cents spread across unison voices
    pub detune: f32,
    /// Hz
    pub cutoff: f32,
    /// 0..1
    pub resonance: f32,
    /// filter envelope depth in octaves
    pub env_amount: f32,
    /// key tracking 0..1
    pub key_track: f32,
    pub filter_env: AdsrParams,
    pub amp_env: AdsrParams,
    /// mono legato with glide
    pub mono: bool,
    /// ms
    pub glide: f32,
    pub gain_db: f32,
}

impl Default for SynthParams {
    fn default() -> Self {
        Self {
            osc1: Wave::Saw,
            osc2: Wave::Square,
            osc2_semi: 0.0,
            osc2_fine: 7.0,
            osc_mix: 0.4,
            unison: 1,
            detune: 15.0,
            cutoff: 2500.0,
            resonance: 0.2,
            env_amount: 2.0,
            key_track: 0.5,
            filter_env: AdsrParams { attack: 1.0, decay: 300.0, sustain: 0.3, release: 200.0 },
            amp_env: AdsrParams::default(),
            mono: false,
            glide: 60.0,
            gain_db: -6.0,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Voice {
    key: u8,
    vel: f32,
    pitch: f32,
    target: f32,
    osc1: [Osc; MAX_UNISON],
    osc2: [Osc; MAX_UNISON],
    filt: Svf,
    amp: Adsr,
    fenv: Adsr,
    age: u64,
    held: bool,
}

pub struct Synth {
    sr: f32,
    voices: [Voice; MAX_VOICES],
    clock: u64,
}

impl Synth {
    pub fn new(sr: f32) -> Self {
        let mut voices = [Voice::default(); MAX_VOICES];
        // Spread unison start phases so voices don't phase-cancel on attack.
        for v in voices.iter_mut() {
            for u in 0..MAX_UNISON {
                v.osc1[u] = Osc::with_phase(u as f32 * 0.37);
                v.osc2[u] = Osc::with_phase(u as f32 * 0.61);
            }
        }
        Self { sr, voices, clock: 0 }
    }

    pub fn note_on(&mut self, p: &SynthParams, key: u8, vel: f32, slide: bool) {
        self.clock += 1;
        if p.mono {
            let v = &mut self.voices[0];
            let legato = v.amp.is_active() && !v.amp.is_released();
            v.key = key;
            v.vel = vel;
            v.target = key as f32;
            v.held = true;
            v.age = self.clock;
            if !(legato || slide) || !v.amp.is_active() {
                v.pitch = key as f32;
            }
            if !legato {
                v.amp.gate_on();
                v.fenv.gate_on();
            }
            return;
        }
        // Pick a free voice, else steal the oldest.
        let idx = self
            .voices
            .iter()
            .position(|v| !v.amp.is_active())
            .unwrap_or_else(|| {
                let mut best = 0;
                for (i, v) in self.voices.iter().enumerate() {
                    if v.age < self.voices[best].age {
                        best = i;
                    }
                }
                best
            });
        let v = &mut self.voices[idx];
        v.key = key;
        v.vel = vel;
        v.pitch = key as f32;
        v.target = key as f32;
        v.held = true;
        v.age = self.clock;
        v.filt.reset();
        v.amp.gate_on();
        v.fenv.gate_on();
    }

    pub fn note_off(&mut self, p: &SynthParams, key: u8) {
        for v in self.voices.iter_mut() {
            if v.held && v.key == key {
                v.held = false;
                v.amp.gate_off();
                v.fenv.gate_off();
                if p.mono {
                    break;
                }
            }
        }
    }

    pub fn all_off(&mut self) {
        for v in self.voices.iter_mut() {
            v.held = false;
            v.amp.gate_off();
            v.fenv.gate_off();
        }
    }

    pub fn panic(&mut self) {
        for v in self.voices.iter_mut() {
            v.held = false;
            v.amp.kill();
            v.fenv.kill();
        }
    }

    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| v.amp.is_active()).count()
    }

    /// Adds output into `l`/`r`.
    pub fn process(&mut self, p: &SynthParams, l: &mut [f32], r: &mut [f32]) {
        let sr = self.sr;
        let unison = (p.unison as usize).clamp(1, MAX_UNISON);
        let gain = db_to_gain(p.gain_db) / (unison as f32).sqrt();
        let glide_coef = crate::util::time_coef(p.glide, sr);
        let mix2 = p.osc_mix.clamp(0.0, 1.0);
        let mix1 = 1.0 - mix2;
        // Per-unison detune offsets (cents) and pans.
        let mut det = [0f32; MAX_UNISON];
        let mut pans = [(1f32, 1f32); MAX_UNISON];
        for u in 0..unison {
            let x = if unison == 1 { 0.0 } else { u as f32 / (unison - 1) as f32 * 2.0 - 1.0 };
            det[u] = x * p.detune;
            pans[u] = crate::util::pan_gains(x * 0.8);
        }
        for v in self.voices.iter_mut() {
            if !v.amp.is_active() {
                continue;
            }
            let mut n = 0;
            while n < l.len() {
                // Control rate: update pitch/filter every 16 samples.
                let end = (n + 16).min(l.len());
                v.pitch = v.target + (v.pitch - v.target) * glide_coef.powi((end - n) as i32);
                let fenv = v.fenv.level();
                let track = (v.pitch - 60.0) / 12.0 * p.key_track;
                let cutoff = p.cutoff * 2f32.powf(fenv * p.env_amount + track);
                v.filt.set(sr, cutoff, p.resonance);
                let base_hz = key_to_hz(v.pitch);
                let hz2_ratio = 2f32.powf((p.osc2_semi + p.osc2_fine / 100.0) / 12.0);
                let mut dts = [0f32; MAX_UNISON];
                for u in 0..unison {
                    dts[u] = base_hz * 2f32.powf(det[u] / 1200.0) / sr;
                }
                for i in n..end {
                    let mut sl = 0.0;
                    let mut sr_ = 0.0;
                    for u in 0..unison {
                        let s = v.osc1[u].next(p.osc1, dts[u]) * mix1
                            + v.osc2[u].next(p.osc2, dts[u] * hz2_ratio) * mix2;
                        sl += s * pans[u].0;
                        sr_ += s * pans[u].1;
                    }
                    let a = v.amp.next(&p.amp_env, sr) * v.vel * gain;
                    v.fenv.next(&p.filter_env, sr);
                    // Filter the mid signal; keep stereo spread on the side.
                    let mid = (sl + sr_) * 0.5;
                    let side = (sl - sr_) * 0.5;
                    let f = v.filt.process(mid).low;
                    let ratio = if mid.abs() > 1e-9 { f / mid } else { 1.0 };
                    let side_f = side * ratio.clamp(-2.0, 2.0);
                    l[i] += (f + side_f) * a;
                    r[i] += (f - side_f) * a;
                }
                n = end;
                if !v.amp.is_active() {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synth_makes_sound_and_stops() {
        let sr = 48000.0;
        let p = SynthParams::default();
        let mut s = Synth::new(sr);
        s.note_on(&p, 60, 1.0, false);
        let mut l = vec![0.0; 4800];
        let mut r = vec![0.0; 4800];
        s.process(&p, &mut l, &mut r);
        let peak = l.iter().fold(0f32, |a, &b| a.max(b.abs()));
        assert!(peak > 0.05 && peak < 2.0, "peak {peak}");
        s.note_off(&p, 60);
        let mut l = vec![0.0; 48000];
        let mut r = vec![0.0; 48000];
        s.process(&p, &mut l, &mut r);
        assert_eq!(s.active_voices(), 0);
    }
}
