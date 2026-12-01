//! Gate / downward expander: closes on quiet parts (room noise, headphone
//! bleed between phrases). Ratio 1.5–4 = gentle expander, 20+ = hard gate.
//! Hold keeps it open across short dips; hysteresis avoids chatter.

use crate::filter::{Biquad, BiquadKind};
use crate::util::{db_to_gain, gain_to_db, time_coef};

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GateParams {
    pub threshold: f32,
    /// Expansion ratio below the threshold (20 = gate).
    pub ratio: f32,
    /// Max attenuation, dB.
    pub range: f32,
    pub attack: f32,
    pub hold: f32,
    pub release: f32,
    /// Detector high-pass (ignore rumble / plosives), Hz.
    pub sidechain_hp: f32,
}

impl Default for GateParams {
    fn default() -> Self {
        Self { threshold: -45.0, ratio: 20.0, range: 40.0, attack: 1.0, hold: 50.0, release: 120.0, sidechain_hp: 80.0 }
    }
}

pub struct Gate {
    sr: f32,
    hp_l: Biquad,
    hp_r: Biquad,
    last_hp: f32,
    env: f32,
    gain_db: f32,
    hold_left: usize,
    open: bool,
}

impl Gate {
    pub fn new(sr: f32) -> Self {
        Self { sr, hp_l: Biquad::default(), hp_r: Biquad::default(), last_hp: 0.0, env: 0.0, gain_db: 0.0, hold_left: 0, open: false }
    }

    pub fn gain_reduction_db(&self) -> f32 {
        -self.gain_db
    }

    pub fn process(&mut self, p: &GateParams, l: &mut [f32], r: &mut [f32]) {
        if p.sidechain_hp != self.last_hp {
            let f = p.sidechain_hp.clamp(20.0, 2000.0);
            self.hp_l.set(BiquadKind::HighPass, self.sr, f, 0.707, 0.0);
            self.hp_r.set(BiquadKind::HighPass, self.sr, f, 0.707, 0.0);
            self.last_hp = p.sidechain_hp;
        }
        let det_rel = time_coef(5.0, self.sr);
        let att = time_coef(p.attack.max(0.05), self.sr);
        let rel = time_coef(p.release.max(1.0), self.sr);
        let hold = (p.hold.max(0.0) * 0.001 * self.sr) as usize;
        let range = p.range.clamp(0.0, 90.0);
        let slope = (p.ratio.max(1.0) - 1.0).min(100.0);
        for i in 0..l.len() {
            let lvl = self.hp_l.process(l[i]).abs().max(self.hp_r.process(r[i]).abs());
            self.env = if lvl > self.env { lvl } else { lvl + det_rel * (self.env - lvl) };
            let db = gain_to_db(self.env.max(1e-9));
            // Hysteresis: open at threshold, close 4 dB below it.
            if db > p.threshold {
                self.open = true;
                self.hold_left = hold;
            } else if db < p.threshold - 4.0 {
                if self.hold_left > 0 {
                    self.hold_left -= 1;
                } else {
                    self.open = false;
                }
            }
            let target = if self.open { 0.0 } else { (-(p.threshold - db) * slope).clamp(-range, 0.0) };
            let c = if target > self.gain_db { att } else { rel };
            self.gain_db = target + c * (self.gain_db - target);
            let g = db_to_gain(self.gain_db);
            l[i] *= g;
            r[i] *= g;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::Rng;

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn closes_on_room_noise_opens_on_voice() {
        let sr = 48000.0;
        let mut rng = Rng::new(2);
        // 0.5 s noise at -60 dBFS, 0.5 s voice at -10 dBFS (+ the noise), 0.5 s noise.
        let x: Vec<f32> = (0..72000)
            .map(|i| {
                let noise = (rng.next_f32() * 2.0 - 1.0) * 0.001;
                let v = if (24000..48000).contains(&i) { 0.3 * (i as f32 * 300.0 / sr * std::f32::consts::TAU).sin() } else { 0.0 };
                noise + v
            })
            .collect();
        let mut g = Gate::new(sr);
        let mut l = x.clone();
        let mut r = x.clone();
        g.process(&GateParams::default(), &mut l, &mut r);
        let pre = 20.0 * (rms(&x[5000..20000]) / rms(&l[5000..20000]).max(1e-12)).log10();
        assert!(pre > 30.0, "noise before the phrase down {pre:.1} dB");
        let voice = 20.0 * (rms(&l[26000..46000]) / rms(&x[26000..46000])).log10();
        assert!(voice.abs() < 0.1, "voice changed {voice:.2} dB");
        // Attack is fast: the phrase start is not chopped (within 2 ms).
        let first = l[24000..].iter().position(|v| v.abs() > 0.05).unwrap();
        assert!(first < 100, "opened after {first} samples");
        let post = 20.0 * (rms(&x[60000..72000]) / rms(&l[60000..72000]).max(1e-12)).log10();
        assert!(post > 30.0, "noise after the phrase down {post:.1} dB");
    }

    #[test]
    fn expander_is_gentle() {
        let sr = 48000.0;
        let x: Vec<f32> = (0..24000).map(|i| 0.01 * (i as f32 * 300.0 / sr * std::f32::consts::TAU).sin()).collect(); // -43 dBFS peak
        let mut g = Gate::new(sr);
        let mut l = x.clone();
        let mut r = x.clone();
        g.process(&GateParams { threshold: -30.0, ratio: 2.0, ..Default::default() }, &mut l, &mut r);
        let down = 20.0 * (rms(&x[12000..]) / rms(&l[12000..])).log10();
        // ~13 dB under the threshold at 1:2 -> ~13 dB more down (detector reads peaks).
        assert!((8.0..18.0).contains(&down), "expanded by {down:.1} dB");
    }
}
