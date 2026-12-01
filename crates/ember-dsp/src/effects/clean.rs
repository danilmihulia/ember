//! "Ember Clean": broadband noise reduction + breath reduction for vocals.
//!
//! Noise: per-frequency noise floor tracked automatically (minimum statistics:
//! follows dips immediately, rises slowly — R. Martin, IEEE TSAP 2001, simplified),
//! then a spectral gate (Wiener-style gain with an over-subtraction factor and a
//! floor), smoothed over time and across neighbouring bins to avoid "musical noise".
//! Breaths: frames that are noise-like (high spectral flatness), clearly quieter
//! than the recent phrase level and above the noise floor are turned down.

use crate::fft::{Stft, C32};
use crate::util::db_to_gain;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct CleanParams {
    /// dB of noise reduction (0 = off).
    pub reduction: f32,
    /// 0..1: how hard sounds close to the noise floor are pushed down.
    pub sensitivity: f32,
    /// dB breaths are turned down (0 = off).
    pub breath: f32,
}

impl Default for CleanParams {
    fn default() -> Self {
        Self { reduction: 12.0, sensitivity: 0.5, breath: 0.0 }
    }
}

const MAX_BINS: usize = 2049;
const SUBS: usize = 8;

pub struct Clean {
    sr: f32,
    stft: Stft,
    power: Vec<f32>,
    noise: Vec<f32>,
    /// Minimum statistics: per-bin minima of `SUBS` sub-windows (~1.5 s in total).
    sub_min: Vec<f32>,
    cur_min: Vec<f32>,
    sub_len: u64,
    gain: Vec<f32>,
    tmp: Vec<f32>,
    frames: u64,
    /// Recent phrase level (power, slow peak follower) and current breath gain.
    phrase: f32,
    breath_gain: f32,
    /// Last frame's breath decision (for tests / UI).
    pub breath_active: bool,
}

impl Clean {
    pub fn new(sr: f32) -> Self {
        // ~21 ms frames at 48 kHz, scaled with the rate.
        let n = ((sr * 0.0213) as usize).next_power_of_two().clamp(256, 4096);
        let bins = (n / 2 + 1).min(MAX_BINS);
        Self {
            sr,
            stft: Stft::new(n),
            power: vec![0.0; bins],
            sub_min: vec![f32::MAX; bins * SUBS],
            cur_min: vec![f32::MAX; bins],
            sub_len: ((1.5 / SUBS as f32) / ((n / 4) as f32 / sr)).ceil().max(1.0) as u64,
            noise: vec![0.0; bins],
            gain: vec![1.0; bins],
            tmp: vec![1.0; bins],
            frames: 0,
            phrase: 0.0,
            breath_gain: 1.0,
            breath_active: false,
        }
    }

    pub fn latency(&self) -> usize {
        self.stft.latency()
    }

    pub fn process(&mut self, p: &CleanParams, l: &mut [f32], r: &mut [f32]) {
        let hop_s = self.stft.hop() as f32 / self.sr;
        let floor = db_to_gain(-p.reduction.clamp(0.0, 40.0));
        let over = 1.0 + 3.0 * p.sensitivity.clamp(0.0, 1.0);
        let breath_floor = db_to_gain(-p.breath.clamp(0.0, 40.0));
        // Noise floor may rise ~3 dB/s; power smoothing ~30 ms; gain release ~80 ms.
        let a_pow = (-hop_s / 0.03).exp();
        // The minimum of a fluctuating noise power sits below its mean: compensate.
        const BIAS: f32 = 4.0;
        let rel = (-hop_s / 0.08).exp();
        let phrase_rel = (-hop_s / 1.5).exp();
        let Self { stft, power, noise, sub_min, cur_min, sub_len, gain, tmp, frames, phrase, breath_gain, breath_active, .. } = self;
        let sub_len = *sub_len;
        for i in 0..l.len() {
            let (ol, or) = stft.tick(l[i], r[i], |sl, sr| {
                let bins = power.len();
                // Smoothed power per bin (mid of both channels).
                let mut total = 0.0f32;
                let (mut log_sum, mut lin_sum) = (0.0f32, 0.0f32);
                for k in 0..bins {
                    let pw = 0.5 * (sl[k].norm_sqr() + sr[k].norm_sqr()) + 1e-12;
                    power[k] = if *frames == 0 { pw } else { a_pow * power[k] + (1.0 - a_pow) * pw };
                    // Skip the first frames: they still hold the start-up silence.
                    if *frames >= 4 {
                        cur_min[k] = cur_min[k].min(power[k]);
                    }
                    let mut m = cur_min[k];
                    for u in 0..SUBS {
                        m = m.min(sub_min[k * SUBS + u]);
                    }
                    noise[k] = if m == f32::MAX { power[k] } else { m };
                    if k > 2 {
                        total += pw;
                        log_sum += pw.ln();
                        lin_sum += pw;
                    }
                }
                *frames += 1;
                if *frames >= 4 && *frames % sub_len == 0 {
                    let u = ((*frames / sub_len) as usize) % SUBS;
                    for k in 0..bins {
                        sub_min[k * SUBS + u] = cur_min[k];
                        cur_min[k] = f32::MAX;
                    }
                }
                // Spectral gate.
                for k in 0..bins {
                    let g = (1.0 - over * BIAS * noise[k] / power[k]).max(0.0).sqrt().max(floor);
                    tmp[k] = g;
                }
                for k in 0..bins {
                    let lo = k.saturating_sub(1);
                    let hi = (k + 1).min(bins - 1);
                    // Max over neighbours: tonal peaks (spread over a few bins) stay whole.
                    let g = tmp[lo].max(tmp[k]).max(tmp[hi]);
                    // Open fast, close with release.
                    gain[k] = if g > gain[k] { g } else { rel * gain[k] + (1.0 - rel) * g };
                }
                // Breath detection on the whole frame.
                let m = (bins - 3) as f32;
                let flatness = ((log_sum / m).exp() / (lin_sum / m)).min(1.0);
                let noise_total: f32 = noise[3..].iter().sum::<f32>() * BIAS;
                *phrase = (*phrase * phrase_rel).max(total);
                let is_breath = p.breath > 0.0 && flatness > 0.25 && total < *phrase * 0.03 && total > noise_total * 4.0;
                *breath_active = is_breath;
                let target = if is_breath { breath_floor } else { 1.0 };
                *breath_gain = if target > *breath_gain { 0.5 * *breath_gain + 0.5 * target } else { 0.7 * *breath_gain + 0.3 * target };
                let use_noise = p.reduction > 0.0;
                for k in 0..bins {
                    let g = (if use_noise { gain[k] } else { 1.0 }) * *breath_gain;
                    sl[k] = C32 { re: sl[k].re * g, im: sl[k].im * g };
                    sr[k] = C32 { re: sr[k].re * g, im: sr[k].im * g };
                }
            });
            l[i] = ol;
            r[i] = or;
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

    fn run(p: &CleanParams, x: &[f32], sr: f32) -> (Vec<f32>, usize) {
        let mut c = Clean::new(sr);
        let d = c.latency();
        let mut l = x.to_vec();
        let mut r = x.to_vec();
        for (a, b) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            c.process(p, a, b);
        }
        assert!(l.iter().all(|v| v.is_finite()));
        (l, d)
    }

    #[test]
    fn removes_hiss_keeps_the_voice() {
        let sr = 48000.0;
        let n = 48000 * 3;
        let mut rng = Rng::new(9);
        // Sung phrases: 0.8 s notes with vibrato, 0.3 s pauses.
        let mut ph = 0.0f32;
        let tone: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / sr;
                let on = (t % 1.1) < 0.8;
                ph += 220.0 * (1.0 + 0.01 * (t * 5.5 * std::f32::consts::TAU).sin()) / sr;
                if on { 0.3 * (ph * std::f32::consts::TAU).sin() } else { 0.0 }
            })
            .collect();
        let hiss: Vec<f32> = (0..n).map(|_| (rng.next_f32() * 2.0 - 1.0) * 0.02).collect();
        let x: Vec<f32> = tone.iter().zip(&hiss).map(|(a, b)| a + b).collect();
        let (y, d) = run(&CleanParams { reduction: 20.0, ..Default::default() }, &x, sr);
        // Compare with the delayed clean tone over the last second.
        let s = n - 48000;
        let resid_before = rms(&hiss[s - d..n - d]);
        let resid_after = rms(&(s..n).map(|i| y[i] - tone[i - d]).collect::<Vec<_>>());
        let improve = 20.0 * (resid_before / resid_after).log10();
        assert!(improve > 8.0, "noise down only {improve:.1} dB");
        let level = 20.0 * (rms(&y[s..]) / rms(&tone[s..])).log10();
        assert!(level.abs() < 1.0, "voice level changed {level:.2} dB");
    }

    #[test]
    fn noise_alone_is_turned_down_by_the_reduction_amount() {
        let sr = 48000.0;
        let mut rng = Rng::new(4);
        let x: Vec<f32> = (0..48000 * 3).map(|_| (rng.next_f32() * 2.0 - 1.0) * 0.02).collect();
        let (y, _) = run(&CleanParams { reduction: 15.0, ..Default::default() }, &x, sr);
        let down = 20.0 * (rms(&x[96000..]) / rms(&y[96000..])).log10();
        assert!((10.0..20.0).contains(&down), "noise reduced by {down:.1} dB");
    }

    #[test]
    fn off_is_transparent() {
        let sr = 48000.0;
        let x: Vec<f32> = (0..20000).map(|i| (i as f32 * 0.03).sin() * 0.4).collect();
        let (y, d) = run(&CleanParams { reduction: 0.0, breath: 0.0, ..Default::default() }, &x, sr);
        let err = (d + 1000..20000).map(|i| (y[i] - x[i - d]).abs()).fold(0.0f32, f32::max);
        assert!(err < 1e-3, "{err}");
    }

    #[test]
    fn breaths_between_phrases_are_lowered() {
        let sr = 48000.0;
        let mut rng = Rng::new(11);
        // 1 s room tone, phrase 1 s, breath (soft noise) 0.5 s, phrase 1 s; room noise all along.
        let n = (sr * 3.5) as usize;
        let x: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / sr;
                let room = (rng.next_f32() * 2.0 - 1.0) * 0.0005;
                let breath = if (2.05..2.45).contains(&t) { (rng.next_f32() * 2.0 - 1.0) * 0.02 } else { 0.0 };
                let tone = if (1.0..2.0).contains(&t) || t >= 2.5 { 0.3 * (t * 200.0 * std::f32::consts::TAU).sin() } else { 0.0 };
                room + breath + tone
            })
            .collect();
        let p = CleanParams { reduction: 0.0, breath: 12.0, ..Default::default() };
        let (y, d) = run(&p, &x, sr);
        let seg = |v: &[f32], a: f32, b: f32, off: usize| rms(&v[(a * sr) as usize + off..(b * sr) as usize + off]);
        let breath_down = 20.0 * (seg(&x, 2.15, 2.35, 0) / seg(&y, 2.15, 2.35, d)).log10();
        let phrase_down = 20.0 * (seg(&x, 2.7, 3.3, 0) / seg(&y, 2.7, 3.3, d)).log10();
        assert!(breath_down > 8.0, "breath only {breath_down:.1} dB down");
        assert!(phrase_down.abs() < 0.5, "phrase touched {phrase_down:.2} dB");
    }
}
