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
    // True-peak detection: 4x windowed-sinc interpolation of the input.
    fir: [[f32; TP_TAPS]; 4],
    hl: [f32; TP_TAPS],
    hr: [f32; TP_TAPS],
    hpos: usize,
}

const TP_TAPS: usize = 8;

fn tp_fir() -> [[f32; TP_TAPS]; 4] {
    let n = TP_TAPS * 4;
    let mut f = [[0.0f32; TP_TAPS]; 4];
    for i in 0..n {
        let x = (i as f64 - (n as f64 - 1.0) / 2.0) / 4.0;
        let sinc = if x.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
        let w = 0.5 - 0.5 * (std::f64::consts::TAU * (i as f64 + 0.5) / n as f64).cos();
        f[i % 4][i / 4] = (sinc * w) as f32;
    }
    f
}

impl Limiter {
    pub fn new(sr: f32) -> Self {
        let n = ((LOOKAHEAD_MS * 0.001 * sr) as usize).max(1);
        Self { sr, n, dl: vec![0.0; n], dr: vec![0.0; n], req: vec![1.0; n], idx: 0, env: 1.0, gr_db: 0.0, fir: tp_fir(), hl: [0.0; TP_TAPS], hr: [0.0; TP_TAPS], hpos: 0 }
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
            // Peak of the real (continuous) waveform, not just the samples: catches
            // inter-sample overs that would clip in a converter or an MP3/AAC encoder.
            self.hl[self.hpos] = xl;
            self.hr[self.hpos] = xr;
            let mut peak = xl.abs().max(xr.abs());
            for ph in 0..4 {
                let (mut a, mut b) = (0.0f32, 0.0f32);
                for t in 0..TP_TAPS {
                    let k = (self.hpos + TP_TAPS - t) % TP_TAPS;
                    a += self.fir[ph][t] * self.hl[k];
                    b += self.fir[ph][t] * self.hr[k];
                }
                peak = peak.max(a.abs()).max(b.abs());
            }
            self.hpos = (self.hpos + 1) % TP_TAPS;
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
    fn true_peaks_stay_under_the_ceiling() {
        let sr = 48000.0;
        // Bright, dense material pushed hard: sample peaks AND inter-sample peaks must stay under.
        let mut l: Vec<f32> = (0..48000).map(|i| ((i as f32 * 0.9).sin() * 0.6 + (i as f32 * 1.3).sin() * 0.5) * if (i / 3000) % 2 == 0 { 1.0 } else { 0.3 }).collect();
        let mut r = l.clone();
        let mut lim = Limiter::new(sr);
        lim.process(&LimiterParams { gain: 12.0, ceiling: -1.0, release: 60.0 }, &mut l, &mut r);
        let mut m = crate::loudness::LoudnessMeter::new(sr);
        m.process(&l[2000..], &r[2000..]);
        assert!(m.true_peak_db() < -0.7, "true peak {:.2} dBTP with a -1.0 ceiling", m.true_peak_db());
    }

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
