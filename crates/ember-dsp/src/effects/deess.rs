//! De-esser: turns down harsh "s / sh / ch" sounds only while they happen.
//!
//! Detector: level of the band above `freq` (high-pass) compared with the
//! threshold; gain reduction with fast attack / short release. "Split" mode
//! reduces only the band above `freq` (dynamic EQ), "wide" turns the whole
//! signal down. "Listen" outputs what the detector hears (to find the right frequency).

use crate::filter::{Biquad, BiquadKind};
use crate::util::{db_to_gain, gain_to_db, time_coef};

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct DeEssParams {
    /// Hz where sibilance starts.
    pub freq: f32,
    /// dBFS of the sibilant band above which reduction starts.
    pub threshold: f32,
    /// Max reduction, dB.
    pub range: f32,
    /// true = reduce only the high band; false = whole signal.
    pub split: bool,
    pub listen: bool,
}

impl Default for DeEssParams {
    fn default() -> Self {
        Self { freq: 6000.0, threshold: -30.0, range: 10.0, split: true, listen: false }
    }
}

pub struct DeEss {
    sr: f32,
    det_l: Biquad,
    det_r: Biquad,
    det2_l: Biquad,
    det2_r: Biquad,
    lp_l: Biquad,
    lp_r: Biquad,
    env: f32,
    gr_db: f32,
    last_freq: f32,
}

impl DeEss {
    pub fn new(sr: f32) -> Self {
        Self { sr, det_l: Biquad::default(), det_r: Biquad::default(), det2_l: Biquad::default(), det2_r: Biquad::default(), lp_l: Biquad::default(), lp_r: Biquad::default(), env: 0.0, gr_db: 0.0, last_freq: 0.0 }
    }

    pub fn gain_reduction_db(&self) -> f32 {
        self.gr_db
    }

    pub fn process(&mut self, p: &DeEssParams, l: &mut [f32], r: &mut [f32]) {
        let f = p.freq.clamp(2000.0, (self.sr * 0.45).min(16000.0));
        if f != self.last_freq {
            for b in [&mut self.det_l, &mut self.det_r, &mut self.det2_l, &mut self.det2_r] {
                b.set(BiquadKind::HighPass, self.sr, f, 0.707, 0.0);
            }
            for b in [&mut self.lp_l, &mut self.lp_r] {
                b.set(BiquadKind::LowPass, self.sr, f * 0.7, 0.707, 0.0);
            }
            self.last_freq = f;
        }
        let att = time_coef(0.5, self.sr);
        let rel = time_coef(60.0, self.sr);
        let range = p.range.clamp(0.0, 30.0);
        let mut max_gr = 0.0f32;
        for i in 0..l.len() {
            // 4th-order high band (two cascaded 2nd-order sections).
            let hl = self.det2_l.process(self.det_l.process(l[i]));
            let hr = self.det2_r.process(self.det_r.process(r[i]));
            let lvl = hl.abs().max(hr.abs());
            let c = if lvl > self.env { att } else { rel };
            self.env = lvl + c * (self.env - lvl);
            let over = gain_to_db(self.env.max(1e-9)) - p.threshold;
            // 2:1-ish above threshold, soft, limited to `range`.
            let gr = (over * 0.6).clamp(0.0, range);
            max_gr = max_gr.max(gr);
            if p.listen {
                l[i] = hl;
                r[i] = hr;
                continue;
            }
            let g = db_to_gain(-gr);
            // Complementary split: high = x - lowpass(x), so low + high == x exactly.
            let xl_high = l[i] - self.lp_l.process(l[i]);
            let xr_high = r[i] - self.lp_r.process(r[i]);
            if p.split {
                l[i] -= xl_high * (1.0 - g);
                r[i] -= xr_high * (1.0 - g);
            } else {
                l[i] *= g;
                r[i] *= g;
            }
        }
        self.gr_db = max_gr;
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
    fn tames_esses_and_leaves_the_voice() {
        let sr = 48000.0;
        let mut rng = Rng::new(5);
        let mut hp = Biquad::default();
        hp.set(BiquadKind::HighPass, sr, 6500.0, 0.707, 0.0);
        // Voice (250 Hz) all along; an "s" (hiss above 6.5 kHz) from 0.5 to 0.7 s.
        let n = 48000;
        let voice: Vec<f32> = (0..n).map(|i| 0.3 * (i as f32 * 250.0 / sr * std::f32::consts::TAU).sin()).collect();
        let ess: Vec<f32> = (0..n).map(|i| if (24000..33600).contains(&i) { hp.process(rng.next_f32() * 2.0 - 1.0) * 0.5 } else { 0.0 }).collect();
        let x: Vec<f32> = voice.iter().zip(&ess).map(|(a, b)| a + b).collect();
        let mut d = DeEss::new(sr);
        let mut l = x.clone();
        let mut r = x.clone();
        d.process(&DeEssParams::default(), &mut l, &mut r);
        // During the "s": the sibilant part is clearly reduced.
        let s_before = rms(&ess[26000..33000]);
        let s_after = rms(&(26000..33000).map(|i| l[i] - voice[i]).collect::<Vec<_>>());
        let down = 20.0 * (s_before / s_after).log10();
        assert!(down > 5.0, "ess reduced {down:.1} dB");
        // Outside: voice untouched (split mode leaves lows alone).
        let v = 20.0 * (rms(&l[5000..20000]) / rms(&voice[5000..20000])).log10();
        assert!(v.abs() < 0.2, "voice changed {v:.2} dB");
        assert!(l.iter().all(|v| v.is_finite()));
    }
}
