//! Ember Lo-Fi: makes a sound old — vinyl / tape noise and crackle, wow &
//! flutter (pitch wobble of a worn tape or warped record), tape saturation,
//! bit and sample-rate reduction, bandwidth limiting and tape dropouts.
//!
//! Signal path: drive → wobble (modulated delay) → digital → dropouts → +noise
//! → tone (low/high cut) → mix. One "Amount" knob scales everything at once.

use crate::filter::{Biquad, BiquadKind};
use crate::util::{time_coef, Rng};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum NoiseKind {
    /// Surface hiss + rumble (crackle is a separate control).
    #[default]
    Vinyl,
    /// Bright tape hiss.
    Tape,
    /// Mains hum with harmonics.
    Hum,
}

impl NoiseKind {
    pub const ALL: [NoiseKind; 3] = [NoiseKind::Vinyl, NoiseKind::Tape, NoiseKind::Hum];
    pub fn name(self) -> &'static str {
        match self {
            NoiseKind::Vinyl => "Vinyl",
            NoiseKind::Tape => "Tape hiss",
            NoiseKind::Hum => "Hum",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LoFiParams {
    /// Master intensity 0..1 (scales every module).
    pub amount: f32,
    pub noise_kind: NoiseKind,
    /// Noise level 0..1.
    pub noise: f32,
    /// Vinyl dust clicks 0..1.
    pub crackle: f32,
    /// Noise only plays while there is sound (silent when the beat stops).
    pub noise_follow: bool,
    /// Slow pitch drift 0..1 (warped record / stretched tape).
    pub wow: f32,
    /// Fast pitch wobble 0..1 (worn tape transport).
    pub flutter: f32,
    /// Tape saturation 0..1.
    pub drive: f32,
    /// Bit depth (16 = off … 2).
    pub bits: f32,
    /// Sample rate in Hz (≥ 44100 = off … 2000).
    pub rate: f32,
    /// Hz (≤ 20 = off).
    pub low_cut: f32,
    /// Hz (≥ 20000 = off).
    pub high_cut: f32,
    /// Random tape dropouts 0..1.
    pub dropout: f32,
    /// 0 = dry, 1 = only the effect.
    pub mix: f32,
    /// Output level, dB.
    pub output: f32,
}

impl Default for LoFiParams {
    fn default() -> Self {
        Self {
            amount: 1.0,
            noise_kind: NoiseKind::Vinyl,
            noise: 0.3,
            crackle: 0.3,
            noise_follow: true,
            wow: 0.3,
            flutter: 0.2,
            drive: 0.25,
            bits: 16.0,
            rate: 48000.0,
            low_cut: 40.0,
            high_cut: 9000.0,
            dropout: 0.0,
            mix: 1.0,
            output: 0.0,
        }
    }
}

impl LoFiParams {
    /// Everything off: the effect passes the sound through untouched.
    pub fn clean() -> Self {
        Self { noise: 0.0, crackle: 0.0, wow: 0.0, flutter: 0.0, drive: 0.0, bits: 16.0, rate: 48000.0, low_cut: 20.0, high_cut: 20000.0, dropout: 0.0, ..Default::default() }
    }
}

/// Ready-made settings.
pub fn presets() -> Vec<(&'static str, LoFiParams)> {
    let c = LoFiParams::clean();
    vec![
        ("Lo-fi beat", LoFiParams::default()),
        ("Dusty vinyl", LoFiParams { noise_kind: NoiseKind::Vinyl, noise: 0.45, crackle: 0.7, wow: 0.35, flutter: 0.05, drive: 0.15, low_cut: 50.0, high_cut: 11000.0, ..c }),
        ("Old tape", LoFiParams { noise_kind: NoiseKind::Tape, noise: 0.35, wow: 0.45, flutter: 0.5, drive: 0.5, high_cut: 8000.0, low_cut: 35.0, dropout: 0.25, ..c }),
        ("Cassette", LoFiParams { noise_kind: NoiseKind::Tape, noise: 0.5, wow: 0.25, flutter: 0.7, drive: 0.35, high_cut: 6500.0, low_cut: 60.0, dropout: 0.1, ..c }),
        ("12-bit sampler", LoFiParams { bits: 12.0, rate: 26040.0, drive: 0.2, high_cut: 12000.0, ..c }),
        ("8-bit crush", LoFiParams { bits: 8.0, rate: 11025.0, ..c }),
        ("AM radio", LoFiParams { noise_kind: NoiseKind::Hum, noise: 0.25, drive: 0.45, low_cut: 400.0, high_cut: 3500.0, flutter: 0.1, output: 4.0, ..c }),
        ("Warped record", LoFiParams { noise_kind: NoiseKind::Vinyl, noise: 0.3, crackle: 0.4, wow: 1.0, flutter: 0.1, high_cut: 12000.0, low_cut: 30.0, ..c }),
    ]
}

/// Longest wobble delay (ms) — wow at full depth.
const MAX_DELAY_MS: f32 = 8.0;

pub struct LoFi {
    sr: f32,
    rng: Rng,
    delay: [Vec<f32>; 2],
    w: usize,
    wow_phase: f32,
    wow_drift: f32,
    wow_drift_target: f32,
    flutter_phase: f32,
    hold: [f32; 2],
    hold_phase: f32,
    lp: [[Biquad; 2]; 2],
    hp: [Biquad; 2],
    noise_lp: [Biquad; 2],
    noise_hp: [Biquad; 2],
    rumble: [Biquad; 2],
    last_tone: (f32, f32),
    env: f32,
    crackle: [f32; 2],
    hum_phase: f32,
    drop_gain: f32,
    drop_target: f32,
    drop_left: usize,
}

impl LoFi {
    pub fn new(sr: f32) -> Self {
        let n = (MAX_DELAY_MS * 0.001 * sr) as usize * 2 + 8;
        let mut s = Self {
            sr,
            rng: Rng::new(0x10f1),
            delay: [vec![0.0; n], vec![0.0; n]],
            w: 0,
            wow_phase: 0.0,
            wow_drift: 0.0,
            wow_drift_target: 0.0,
            flutter_phase: 0.0,
            hold: [0.0; 2],
            hold_phase: 1.0,
            lp: [[Biquad::new(); 2]; 2],
            hp: [Biquad::new(); 2],
            noise_lp: [Biquad::new(); 2],
            noise_hp: [Biquad::new(); 2],
            rumble: [Biquad::new(); 2],
            last_tone: (-1.0, -1.0),
            env: 0.0,
            crackle: [0.0; 2],
            hum_phase: 0.0,
            drop_gain: 1.0,
            drop_target: 1.0,
            drop_left: 0,
        };
        for c in 0..2 {
            s.noise_hp[c].set(BiquadKind::HighPass, sr, 1500.0, 0.707, 0.0);
            s.noise_lp[c].set(BiquadKind::LowPass, sr, 7000.0, 0.707, 0.0);
            s.rumble[c].set(BiquadKind::LowPass, sr, 35.0, 0.707, 0.0);
        }
        s
    }

    fn set_tone(&mut self, low: f32, high: f32) {
        if (low, high) == self.last_tone {
            return;
        }
        self.last_tone = (low, high);
        for c in 0..2 {
            for s in 0..2 {
                self.lp[c][s].set(BiquadKind::LowPass, self.sr, high.min(self.sr * 0.45), if s == 0 { 0.54 } else { 1.31 }, 0.0);
            }
            self.hp[c].set(BiquadKind::HighPass, self.sr, low, 0.707, 0.0);
        }
    }

    #[inline]
    fn read_delay(&self, c: usize, d: f32) -> f32 {
        let n = self.delay[c].len();
        let i = d as usize;
        let f = d - i as f32;
        let a = self.delay[c][(self.w + n - 1 - i) % n];
        let b = self.delay[c][(self.w + n - 2 - i) % n];
        a + (b - a) * f
    }

    pub fn process(&mut self, p: &LoFiParams, l: &mut [f32], r: &mut [f32]) {
        let n = l.len().min(r.len());
        let sr = self.sr;
        let amt = p.amount.clamp(0.0, 1.0);
        let wow = p.wow.clamp(0.0, 1.0) * amt;
        let flutter = p.flutter.clamp(0.0, 1.0) * amt;
        let drive = p.drive.clamp(0.0, 1.0) * amt;
        let noise = p.noise.clamp(0.0, 1.0) * amt;
        let crackle = p.crackle.clamp(0.0, 1.0) * amt;
        let dropout = p.dropout.clamp(0.0, 1.0) * amt;
        // Digital: interpolate from "off" towards the setting with Amount.
        let bits_on = p.bits < 15.99;
        let bits = 16.0 - (16.0 - p.bits.clamp(2.0, 16.0)) * amt;
        let steps = 2f32.powf(bits - 1.0);
        let rate_on = p.rate < 44099.0;
        let rate = (sr.ln() - (sr.ln() - p.rate.clamp(1000.0, sr).ln()) * amt).exp();
        let hold_inc = rate / sr;
        let low = 20.0 * (p.low_cut.max(20.0) / 20.0).powf(amt);
        let high = 20000.0 * (p.high_cut.min(20000.0) / 20000.0).powf(amt);
        let low_on = low > 20.5;
        let high_on = high < 19999.0;
        self.set_tone(low, high);
        let wobble_on = wow > 0.0 || flutter > 0.0;
        // Pitch deviation: wow up to ~±1.2 %, flutter up to ~±0.25 %.
        let wow_hz = 0.55;
        let flutter_hz = 7.5;
        let wow_depth = wow * 0.012 / (std::f32::consts::TAU * wow_hz) * sr; // samples
        let flutter_depth = flutter * 0.0025 / (std::f32::consts::TAU * flutter_hz) * sr;
        let drive_gain = 1.0 + drive * 5.0;
        // Keep a typical level (−12 dBFS) where it was; louder parts get squashed.
        let drive_norm = 0.25 / (0.25 * drive_gain).tanh();
        let env_coef = time_coef(250.0, sr);
        let drift_coef = time_coef(400.0, sr);
        let out_gain = crate::util::db_to_gain(p.output);
        let mix = p.mix.clamp(0.0, 1.0);
        let crackle_rate = crackle * crackle * 40.0 / sr; // clicks per sample
        let crackle_decay = time_coef(0.4, sr);
        let dn = self.delay[0].len();

        for i in 0..n {
            let dry = [l[i], r[i]];
            let mut x = dry;
            // Tape saturation (slightly asymmetric: even harmonics, like tape).
            if drive > 0.0 {
                for v in x.iter_mut() {
                    let y = (*v * drive_gain + 0.08 * drive).tanh() - (0.08 * drive).tanh();
                    *v = y * drive_norm;
                }
            }
            // Wow & flutter: read a delay line at a wobbling position.
            if wobble_on {
                self.delay[0][self.w] = x[0];
                self.delay[1][self.w] = x[1];
                self.w = (self.w + 1) % dn;
                self.wow_phase += wow_hz / sr;
                if self.wow_phase >= 1.0 {
                    self.wow_phase -= 1.0;
                    self.wow_drift_target = self.rng.next_f32();
                }
                self.wow_drift = self.wow_drift_target + (self.wow_drift - self.wow_drift_target) * drift_coef;
                self.flutter_phase += flutter_hz / sr * (1.0 + 0.1 * self.wow_drift);
                if self.flutter_phase >= 1.0 {
                    self.flutter_phase -= 1.0;
                }
                let wv = 0.7 * (std::f32::consts::TAU * self.wow_phase).sin() + 0.3 * self.wow_drift;
                let fv = (std::f32::consts::TAU * self.flutter_phase).sin();
                let d = (wow_depth * (1.0 + wv) + flutter_depth * (1.0 + fv)).clamp(0.0, (dn - 3) as f32);
                x = [self.read_delay(0, d), self.read_delay(1, d)];
            }
            // Digital: sample-and-hold (no anti-alias on purpose) and bit depth.
            if rate_on && amt > 0.0 {
                self.hold_phase += hold_inc;
                if self.hold_phase >= 1.0 {
                    self.hold_phase -= self.hold_phase.floor();
                    self.hold = x;
                }
                x = self.hold;
            }
            if bits_on && amt > 0.0 {
                for v in x.iter_mut() {
                    *v = (*v * steps).round() / steps;
                }
            }
            // Dropouts: brief level dips of worn tape.
            if dropout > 0.0 {
                if self.drop_left == 0 {
                    self.drop_target = 1.0;
                    if (self.rng.next_f32() + 1.0) * 0.5 < dropout * 1.2 / sr {
                        self.drop_left = ((0.03 + 0.09 * (self.rng.next_f32() + 1.0) * 0.5) * sr) as usize;
                        self.drop_target = 0.25 + 0.35 * (self.rng.next_f32() + 1.0) * 0.5;
                    }
                } else {
                    self.drop_left -= 1;
                }
                let k = time_coef(8.0, sr);
                self.drop_gain = self.drop_target + (self.drop_gain - self.drop_target) * k;
                x[0] *= self.drop_gain;
                x[1] *= self.drop_gain;
            }
            // Noise.
            let level = dry[0].abs().max(dry[1].abs());
            self.env = if level > self.env { level } else { level + (self.env - level) * env_coef };
            let follow = if p.noise_follow { (self.env / 0.05).min(1.0).powi(2) } else { 1.0 };
            if (noise > 0.0 || crackle > 0.0) && follow > 0.0 {
                for c in 0..2 {
                    let mut nz = 0.0;
                    if noise > 0.0 {
                        nz += match p.noise_kind {
                            NoiseKind::Vinyl => {
                                let hiss = self.noise_lp[c].process(self.noise_hp[c].process(self.rng.next_f32())) * 0.05;
                                let rumble = self.rumble[c].process(self.rng.next_f32()) * 0.6;
                                hiss + rumble
                            }
                            NoiseKind::Tape => self.noise_hp[c].process(self.rng.next_f32()) * 0.06,
                            NoiseKind::Hum => {
                                if c == 0 {
                                    self.hum_phase += 50.0 / sr;
                                    if self.hum_phase >= 1.0 {
                                        self.hum_phase -= 1.0;
                                    }
                                }
                                let ph = std::f32::consts::TAU * self.hum_phase;
                                0.03 * (ph.sin() + 0.5 * (2.0 * ph).sin() + 0.35 * (3.0 * ph).sin() + 0.2 * (5.0 * ph).sin())
                            }
                        } * noise;
                    }
                    if crackle > 0.0 {
                        if (self.rng.next_f32() + 1.0) * 0.5 < crackle_rate {
                            // A dust click: random size, mostly small.
                            let a = (self.rng.next_f32() + 1.0) * 0.5;
                            self.crackle[c] += self.rng.next_f32().signum() * a * a * a * 0.5;
                        }
                        nz += self.crackle[c];
                        self.crackle[c] *= crackle_decay;
                    }
                    x[c] += nz * follow;
                }
            }
            // Tone.
            for c in 0..2 {
                if high_on {
                    let a = self.lp[c][0].process(x[c]);
                    x[c] = self.lp[c][1].process(a);
                }
                if low_on {
                    x[c] = self.hp[c].process(x[c]);
                }
            }
            l[i] = (dry[0] * (1.0 - mix) + x[0] * mix) * out_gain;
            r[i] = (dry[1] * (1.0 - mix) + x[1] * mix) * out_gain;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48000.0;

    fn sine(hz: f32, secs: f32, amp: f32) -> Vec<f32> {
        (0..(secs * SR) as usize).map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / SR).sin()).collect()
    }

    fn run(p: &LoFiParams, x: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let mut fx = LoFi::new(SR);
        let mut l = x.to_vec();
        let mut r = x.to_vec();
        for (a, b) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            fx.process(p, a, b);
        }
        (l, r)
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn clean_settings_pass_through() {
        let x = sine(440.0, 0.5, 0.5);
        let (y, _) = run(&LoFiParams::clean(), &x);
        assert!(x.iter().zip(&y).all(|(a, b)| (a - b).abs() < 1e-6));
        // Amount 0 = clean whatever the modules say.
        let (y, _) = run(&LoFiParams { amount: 0.0, noise_follow: false, ..LoFiParams::default() }, &x);
        let diff = x.iter().zip(&y).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
        assert!(diff < 1e-3, "{diff}");
    }

    /// Frequency in successive 20 ms windows (zero crossings).
    fn freq_track(x: &[f32]) -> Vec<f32> {
        let w = (0.1 * SR) as usize;
        x.chunks(w).filter(|c| c.len() == w).map(|c| {
            let ups: Vec<usize> = (1..c.len()).filter(|&i| c[i - 1] < 0.0 && c[i] >= 0.0).collect();
            (ups.len() - 1) as f32 * SR / (ups[ups.len() - 1] - ups[0]) as f32
        }).collect()
    }

    #[test]
    fn wow_bends_the_pitch_by_the_promised_amount() {
        let x = sine(1000.0, 6.0, 0.5);
        let p = LoFiParams { wow: 1.0, ..LoFiParams::clean() };
        let (y, _) = run(&p, &x);
        let f = freq_track(&y[4800..]);
        let (lo, hi) = f.iter().fold((f32::MAX, 0.0f32), |a, &v| (a.0.min(v), a.1.max(v)));
        let dev = (hi - lo) / 2.0 / 1000.0;
        assert!(dev > 0.004 && dev < 0.02, "wow deviation ±{:.2} %", dev * 100.0);
        let (y, _) = run(&LoFiParams::clean(), &x);
        let f = freq_track(&y);
        assert!(f.iter().all(|v| (v - 1000.0).abs() < 1.0));
    }

    #[test]
    fn bit_and_rate_reduction() {
        let x = sine(97.0, 0.5, 0.9);
        let (y, _) = run(&LoFiParams { bits: 4.0, ..LoFiParams::clean() }, &x);
        let steps = 2f32.powf(3.0);
        assert!(y.iter().all(|v| ((v * steps).round() - v * steps).abs() < 1e-4), "4-bit values");
        let (y, _) = run(&LoFiParams { rate: 4000.0, ..LoFiParams::clean() }, &x);
        // Held for ~12 samples at a time.
        let changes = y.windows(2).filter(|w| w[0] != w[1]).count();
        let expect = y.len() as f32 * 4000.0 / SR;
        assert!((changes as f32 - expect).abs() < expect * 0.05, "{changes} changes, want ~{expect}");
    }

    #[test]
    fn high_cut_and_low_cut_shape_the_band() {
        let p = LoFiParams { high_cut: 2000.0, low_cut: 300.0, ..LoFiParams::clean() };
        let level = |hz: f32| {
            let (y, _) = run(&p, &sine(hz, 0.5, 0.5));
            rms(&y[4800..]) / (0.5 / 2f32.sqrt())
        };
        let db = |g: f32| 20.0 * g.log10();
        assert!(db(level(8000.0)) < -20.0, "8 kHz {:.1} dB", db(level(8000.0)));
        assert!(db(level(60.0)) < -12.0, "60 Hz {:.1} dB", db(level(60.0)));
        assert!(db(level(800.0)).abs() < 1.5, "800 Hz {:.1} dB", db(level(800.0)));
    }

    #[test]
    fn noise_and_crackle_follow_the_music() {
        let p = LoFiParams { noise: 1.0, crackle: 1.0, ..LoFiParams::clean() };
        // Music → noise present; silence → silent (noise follows the signal).
        let mut x = sine(220.0, 1.0, 0.3);
        x.extend(vec![0.0; (SR * 2.0) as usize]);
        let (y, _) = run(&p, &x);
        let added: Vec<f32> = y.iter().zip(&x).map(|(a, b)| a - b).collect();
        let during = rms(&added[4800..43000]);
        let after = rms(&added[(SR * 2.5) as usize..]);
        assert!(during > 0.003, "noise while playing {during}");
        assert!(after < 1e-4, "silent after the music stops {after}");
        // Crackle = spiky: peak well above RMS.
        let pc = LoFiParams { crackle: 1.0, noise_follow: false, ..LoFiParams::clean() };
        let (y, _) = run(&pc, &vec![0.0; SR as usize * 2]);
        let peak = y.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak > 6.0 * rms(&y) && peak > 0.01, "crackle peak {peak} rms {}", rms(&y));
    }

    #[test]
    fn presets_keep_the_level_sane() {
        // A chord-ish signal; every preset stays within a sane level and never blows up.
        let x: Vec<f32> = (0..(SR * 2.0) as usize).map(|i| {
            let t = i as f32 / SR;
            let tau = std::f32::consts::TAU;
            0.15 * ((tau * 110.0 * t).sin() + (tau * 277.0 * t).sin() + (tau * 660.0 * t).sin() + 0.7 * (tau * 1320.0 * t).sin() + 0.4 * (tau * 2640.0 * t).sin())
        }).collect();
        let ref_rms = rms(&x);
        for (name, p) in presets() {
            let (l, r) = run(&p, &x);
            assert!(l.iter().chain(&r).all(|v| v.is_finite()), "{name}");
            let g = 20.0 * (rms(&l[9600..]) / ref_rms).log10();
            let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(g.abs() < 6.0 && peak < 1.2, "{name}: {g:.1} dB, peak {peak}");
        }
    }
}
