//! "Ember Wall": lookahead brickwall limiter for the master bus.

use crate::util::{db_to_gain, gain_to_db, time_coef};

const LOOKAHEAD_MS: f32 = 1.5;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LimiterParams {
    /// dB of input gain (push into the limiter)
    pub gain: f32,
    /// dBFS output ceiling
    pub ceiling: f32,
    /// ms
    pub release: f32,
}

impl Default for LimiterParams {
    fn default() -> Self {
        Self { gain: 0.0, ceiling: -0.3, release: 80.0 }
    }
}

pub struct Limiter {
    sr: f32,
    n: usize,
    dl: Vec<f32>,
    dr: Vec<f32>,
    req: Vec<f32>,
    idx: usize,
    env: f32,
    gr_db: f32,
}

impl Limiter {
    pub fn new(sr: f32) -> Self {
        let n = ((LOOKAHEAD_MS * 0.001 * sr) as usize).max(1);
        Self { sr, n, dl: vec![0.0; n], dr: vec![0.0; n], req: vec![1.0; n], idx: 0, env: 1.0, gr_db: 0.0 }
    }

    /// Latency in samples (for delay compensation later).
    pub fn latency(&self) -> usize {
        self.n
    }

    pub fn gain_reduction_db(&self) -> f32 {
        self.gr_db
    }

    pub fn process(&mut self, p: &LimiterParams, l: &mut [f32], r: &mut [f32]) {
        let gain = db_to_gain(p.gain);
        let ceil = db_to_gain(p.ceiling.min(0.0));
        let rel = time_coef(p.release.max(1.0), self.sr);
        // Attack reaches the target within the lookahead window.
        let att = time_coef(LOOKAHEAD_MS / 5.0, self.sr);
        let mut min_env = 1.0f32;
        for i in 0..l.len() {
            let xl = l[i] * gain;
            let xr = r[i] * gain;
            let peak = xl.abs().max(xr.abs());
            let need = if peak > ceil { ceil / peak } else { 1.0 };
            // Write into the lookahead ring, read the delayed sample.
            let out_l = self.dl[self.idx];
            let out_r = self.dr[self.idx];
            self.dl[self.idx] = xl;
            self.dr[self.idx] = xr;
            self.req[self.idx] = need;
            self.idx = (self.idx + 1) % self.n;
            let target = self.req.iter().fold(1.0f32, |a, &b| a.min(b));
            let c = if target < self.env { att } else { rel };
            self.env = target + (self.env - target) * c;
            min_env = min_env.min(self.env);
            // Safety clip guarantees the ceiling even on extreme transients.
            l[i] = (out_l * self.env).clamp(-ceil, ceil);
            r[i] = (out_r * self.env).clamp(-ceil, ceil);
        }
        self.gr_db = -gain_to_db(min_env);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_exceeds_ceiling() {
        let sr = 48000.0;
        let p = LimiterParams { gain: 12.0, ceiling: -1.0, release: 50.0 };
        let mut lim = Limiter::new(sr);
        let mut l: Vec<f32> = (0..48000).map(|i| (i as f32 * 0.05).sin() * 0.9).collect();
        let mut r = l.clone();
        lim.process(&p, &mut l, &mut r);
        let ceil = db_to_gain(-1.0);
        assert!(l.iter().all(|x| x.abs() <= ceil + 1e-6));
        assert!(lim.gain_reduction_db() > 5.0);
    }
}
