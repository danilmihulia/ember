//! "Ember Comp": feed-forward compressor with soft knee, parallel mix and
//! external sidechain (the classic kick-ducks-808 trick).

use crate::util::{db_to_gain, gain_to_db, time_coef};

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct CompParams {
    pub threshold: f32,
    pub ratio: f32,
    pub attack: f32,
    pub release: f32,
    pub knee: f32,
    pub makeup: f32,
    /// 0..1 dry/wet (parallel compression).
    pub mix: f32,
    /// Mixer track whose pre-fader input drives the detector.
    pub sidechain: Option<usize>,
}

impl Default for CompParams {
    fn default() -> Self {
        Self {
            threshold: -18.0,
            ratio: 4.0,
            attack: 10.0,
            release: 120.0,
            knee: 6.0,
            makeup: 0.0,
            mix: 1.0,
            sidechain: None,
        }
    }
}

pub struct Comp {
    sr: f32,
    env_db: f32,
    gr_db: f32,
}

impl Comp {
    pub fn new(sr: f32) -> Self {
        Self { sr, env_db: 0.0, gr_db: 0.0 }
    }

    /// Current gain reduction in dB (positive number), for meters.
    pub fn gain_reduction_db(&self) -> f32 {
        self.gr_db
    }

    #[inline]
    fn curve(p: &CompParams, x_db: f32) -> f32 {
        let t = p.threshold;
        let k = p.knee.max(0.0);
        let r = p.ratio.max(1.0);
        let over = x_db - t;
        if 2.0 * over < -k {
            0.0
        } else if k > 0.0 && 2.0 * over.abs() <= k {
            (1.0 / r - 1.0) * (over + k / 2.0).powi(2) / (2.0 * k)
        } else {
            (1.0 / r - 1.0) * over
        }
    }

    pub fn process(
        &mut self,
        p: &CompParams,
        l: &mut [f32],
        r: &mut [f32],
        sidechain: Option<(&[f32], &[f32])>,
    ) {
        let att = time_coef(p.attack.max(0.05), self.sr);
        let rel = time_coef(p.release.max(1.0), self.sr);
        let makeup = db_to_gain(p.makeup);
        let mix = p.mix.clamp(0.0, 1.0);
        let mut max_gr = 0.0f32;
        for i in 0..l.len() {
            let (dl, dr) = match sidechain {
                Some((sl, sr)) => (sl[i], sr[i]),
                None => (l[i], r[i]),
            };
            let x_db = gain_to_db(dl.abs().max(dr.abs()));
            // Gain computer, then smooth the gain in the dB domain.
            let target = -Self::curve(p, x_db); // positive = reduction
            let c = if target > self.env_db { att } else { rel };
            self.env_db = target + (self.env_db - target) * c;
            let g = db_to_gain(-self.env_db) * makeup;
            l[i] = l[i] * (1.0 - mix) + l[i] * g * mix;
            r[i] = r[i] * (1.0 - mix) + r[i] * g * mix;
            max_gr = max_gr.max(self.env_db);
        }
        self.gr_db = max_gr;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduces_loud_signal() {
        let sr = 48000.0;
        let p = CompParams { threshold: -20.0, ratio: 4.0, knee: 0.0, ..Default::default() };
        let mut c = Comp::new(sr);
        let mut l = vec![0.5; 9600];
        let mut r = vec![0.5; 9600];
        c.process(&p, &mut l, &mut r, None);
        // input -6 dB, 14 dB over -> 10.5 dB reduction -> ~-16.5 dB
        let out_db = gain_to_db(l[9599]);
        assert!((out_db + 16.5).abs() < 0.5, "out {out_db}");
    }

    #[test]
    fn sidechain_ducks() {
        let sr = 48000.0;
        let p = CompParams { threshold: -30.0, ratio: 10.0, ..Default::default() };
        let mut c = Comp::new(sr);
        let key = vec![0.9; 4800];
        let mut l = vec![0.01; 4800];
        let mut r = vec![0.01; 4800];
        c.process(&p, &mut l, &mut r, Some((&key, &key)));
        assert!(l[4799] < 0.005);
    }
}
