//! "Ember OTT": three-band upward + downward compressor.
//!
//! Bands: 4th-order Linkwitz–Riley crossovers (two cascaded Butterworth
//! sections); the low band gets the high crossover's all-pass so the three
//! bands sum back flat in magnitude. Each band: quiet parts are lifted
//! (upward compression below its threshold), loud parts pushed down
//! (downward above). "Depth" blends per-band gains towards unity, so at 0 %
//! the bands just sum back (no comb filtering from a dry/wet mix).

use crate::filter::{Biquad, BiquadKind};
use crate::util::{db_to_gain, gain_to_db, time_coef};

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct OttParams {
    /// 0..1 overall amount.
    pub depth: f32,
    /// Time scale for attack/release (0.1 = fast, 1 = default, 4 = slow).
    pub time: f32,
    /// 0..1 strength of lifting quiet parts.
    pub upward: f32,
    /// 0..1 strength of pushing loud parts down.
    pub downward: f32,
    pub low_gain: f32,
    pub mid_gain: f32,
    pub high_gain: f32,
    pub in_gain: f32,
    pub out_gain: f32,
    pub low_x: f32,
    pub high_x: f32,
}

impl Default for OttParams {
    fn default() -> Self {
        Self { depth: 0.4, time: 1.0, upward: 1.0, downward: 1.0, low_gain: 0.0, mid_gain: 0.0, high_gain: 0.0, in_gain: 0.0, out_gain: 0.0, low_x: 88.0, high_x: 2500.0 }
    }
}

/// Per-band thresholds/ratios (dBFS), in the spirit of classic multiband "OTT" settings.
const DOWN_THR: [f32; 3] = [-32.0, -30.0, -34.0];
const DOWN_RATIO: f32 = 66.0;
const UP_THR: [f32; 3] = [-42.0, -40.0, -44.0];
const UP_RATIO: f32 = 4.0;
const MAX_UP_DB: f32 = 24.0;
/// Below this nothing is lifted (keeps hiss / silence silent).
const FLOOR_DB: f32 = -75.0;
/// Attack / release in ms per band (low bands slower).
const ATT: [f32; 3] = [47.8, 22.4, 13.5];
const REL: [f32; 3] = [282.0, 282.0, 132.0];

#[derive(Default, Clone, Copy)]
struct Lr4 {
    a: Biquad,
    b: Biquad,
}

impl Lr4 {
    fn set(&mut self, kind: BiquadKind, sr: f32, f: f32) {
        self.a.set(kind, sr, f, std::f32::consts::FRAC_1_SQRT_2, 0.0);
        self.b.set(kind, sr, f, std::f32::consts::FRAC_1_SQRT_2, 0.0);
    }
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        self.b.process(self.a.process(x))
    }
}

/// One channel's band splitter.
#[derive(Default, Clone, Copy)]
struct Split {
    lp1: Lr4,
    hp1: Lr4,
    lp2: Lr4,
    hp2: Lr4,
    ap_lp: Lr4,
    ap_hp: Lr4,
}

impl Split {
    fn set(&mut self, sr: f32, f1: f32, f2: f32) {
        self.lp1.set(BiquadKind::LowPass, sr, f1);
        self.hp1.set(BiquadKind::HighPass, sr, f1);
        self.lp2.set(BiquadKind::LowPass, sr, f2);
        self.hp2.set(BiquadKind::HighPass, sr, f2);
        self.ap_lp.set(BiquadKind::LowPass, sr, f2);
        self.ap_hp.set(BiquadKind::HighPass, sr, f2);
    }
    #[inline]
    fn bands(&mut self, x: f32) -> [f32; 3] {
        let low = self.lp1.process(x);
        let rest = self.hp1.process(x);
        // All-pass the low band through the second crossover to keep phase aligned.
        let low = self.ap_lp.process(low) + self.ap_hp.process(low);
        [low, self.lp2.process(rest), self.hp2.process(rest)]
    }
}

pub struct Ott {
    sr: f32,
    split_l: Split,
    split_r: Split,
    env: [f32; 3],
    last: (f32, f32),
    gr: f32,
}

impl Ott {
    pub fn new(sr: f32) -> Self {
        Self { sr, split_l: Split::default(), split_r: Split::default(), env: [0.0; 3], last: (0.0, 0.0), gr: 0.0 }
    }

    pub fn gain_reduction_db(&self) -> f32 {
        self.gr
    }

    pub fn process(&mut self, p: &OttParams, l: &mut [f32], r: &mut [f32]) {
        let f1 = p.low_x.clamp(30.0, 500.0);
        let f2 = p.high_x.clamp(f1 * 2.0, (self.sr * 0.4).min(12000.0));
        if (f1, f2) != self.last {
            self.split_l.set(self.sr, f1, f2);
            self.split_r.set(self.sr, f1, f2);
            self.last = (f1, f2);
        }
        let ts = p.time.clamp(0.05, 10.0);
        let att: [f32; 3] = std::array::from_fn(|b| time_coef(ATT[b] * ts, self.sr));
        let rel: [f32; 3] = std::array::from_fn(|b| time_coef(REL[b] * ts, self.sr));
        let band_gain = [db_to_gain(p.low_gain), db_to_gain(p.mid_gain), db_to_gain(p.high_gain)];
        let (gin, gout) = (db_to_gain(p.in_gain), db_to_gain(p.out_gain));
        let depth = p.depth.clamp(0.0, 1.0);
        let down_slope = (1.0 - 1.0 / DOWN_RATIO) * p.downward.clamp(0.0, 1.0);
        let up_slope = (1.0 - 1.0 / UP_RATIO) * p.upward.clamp(0.0, 1.0);
        let mut max_gr = 0.0f32;
        for i in 0..l.len() {
            let bl = self.split_l.bands(l[i] * gin);
            let br = self.split_r.bands(r[i] * gin);
            let (mut ol, mut or) = (0.0, 0.0);
            for b in 0..3 {
                let lvl = bl[b].abs().max(br[b].abs());
                let c = if lvl > self.env[b] { att[b] } else { rel[b] };
                self.env[b] = lvl + c * (self.env[b] - lvl);
                let db = gain_to_db(self.env[b].max(1e-9));
                let mut g_db = 0.0;
                if db > DOWN_THR[b] {
                    g_db = -(db - DOWN_THR[b]) * down_slope;
                } else if db < UP_THR[b] && db > FLOOR_DB {
                    // Fade the lift out towards the floor so silence stays silent.
                    let fade = ((db - FLOOR_DB) / 12.0).clamp(0.0, 1.0);
                    g_db = ((UP_THR[b] - db) * up_slope).min(MAX_UP_DB) * fade;
                }
                max_gr = max_gr.max(-g_db);
                let g = 1.0 + depth * (db_to_gain(g_db) - 1.0);
                ol += bl[b] * g * band_gain[b];
                or += br[b] * g * band_gain[b];
            }
            l[i] = ol * gout;
            r[i] = or * gout;
        }
        self.gr = max_gr;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level_db(hz: f32, amp: f32, p: &OttParams) -> f32 {
        let sr = 48000.0;
        let mut o = Ott::new(sr);
        let x: Vec<f32> = (0..48000).map(|i| amp * (i as f32 * hz / sr * std::f32::consts::TAU).sin()).collect();
        let mut l = x.clone();
        let mut r = x.clone();
        o.process(p, &mut l, &mut r);
        assert!(l.iter().all(|v| v.is_finite()));
        let rms = |v: &[f32]| (v.iter().map(|a| a * a).sum::<f32>() / v.len() as f32).sqrt();
        20.0 * (rms(&l[24000..]) / rms(&x[24000..])).log10()
    }

    #[test]
    fn bands_sum_back_flat_at_zero_depth() {
        let p = OttParams { depth: 0.0, ..Default::default() };
        for hz in [40.0f32, 88.0, 300.0, 1000.0, 2500.0, 6000.0, 15000.0] {
            let d = level_db(hz, 0.3, &p);
            assert!(d.abs() < 0.3, "{hz} Hz: {d:.2} dB");
        }
    }

    #[test]
    fn lifts_quiet_and_tames_loud() {
        let p = OttParams { depth: 1.0, ..Default::default() };
        let quiet = level_db(1000.0, 0.005, &p); // -46 dBFS
        let loud = level_db(1000.0, 0.5, &p); // -6 dBFS
        assert!(quiet > 4.0, "quiet lifted {quiet:.1} dB");
        assert!(loud < -10.0, "loud pushed down {loud:.1} dB");
        // Dynamic range squashed: the gap shrinks a lot.
        assert!(loud - quiet < -20.0);
        // Silence-level stays put (no hiss pumping).
        let tiny = level_db(1000.0, 0.00005, &p); // -86 dBFS
        assert!(tiny.abs() < 0.5, "floor untouched {tiny:.2}");
    }

    #[test]
    fn upward_and_downward_switch_independently() {
        let up_only = OttParams { depth: 1.0, downward: 0.0, ..Default::default() };
        assert!(level_db(1000.0, 0.5, &up_only).abs() < 0.5);
        let down_only = OttParams { depth: 1.0, upward: 0.0, ..Default::default() };
        assert!(level_db(1000.0, 0.005, &down_only).abs() < 0.5);
    }
}
