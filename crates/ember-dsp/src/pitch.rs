//! Monophonic pitch detection (YIN: de Cheveigné & Kawahara, JASA 2002 —
//! difference function, cumulative-mean normalisation, absolute threshold,
//! parabolic interpolation). Used by Ember Tune and the pitch editor.

/// Result of one analysis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PitchEstimate {
    /// Period in samples of the analysed signal (0 = no pitch found).
    pub period: f32,
    /// YIN aperiodicity at the chosen lag (0 = perfectly periodic, 1 = noise).
    pub aperiodicity: f32,
}

/// YIN over a fixed-size window. All scratch memory is allocated in `new`.
pub struct Yin {
    min_lag: usize,
    max_lag: usize,
    window: usize,
    diff: Vec<f32>,
    pub threshold: f32,
}

impl Yin {
    /// `sr` = rate of the signal passed to `estimate`; detects `min_hz..max_hz`.
    pub fn new(sr: f32, min_hz: f32, max_hz: f32) -> Self {
        let max_lag = (sr / min_hz).ceil() as usize + 2;
        let min_lag = ((sr / max_hz).floor() as usize).max(2);
        Self { min_lag, max_lag, window: max_lag, diff: vec![0.0; max_lag + 2], threshold: 0.15 }
    }

    /// Samples `estimate` needs: window + max lag.
    pub fn needed(&self) -> usize {
        self.window + self.max_lag + 1
    }

    /// `x` must hold at least `needed()` samples (oldest first).
    pub fn estimate(&mut self, x: &[f32]) -> PitchEstimate {
        let none = PitchEstimate { period: 0.0, aperiodicity: 1.0 };
        if x.len() < self.needed() {
            return none;
        }
        let x = &x[x.len() - self.needed()..];
        let w = self.window;
        // Difference function d(tau).
        for tau in 1..=self.max_lag {
            let mut s = 0.0f32;
            for j in 0..w {
                let d = x[j] - x[j + tau];
                s += d * d;
            }
            self.diff[tau] = s;
        }
        // Cumulative mean normalised difference d'(tau).
        self.diff[0] = 1.0;
        let mut running = 0.0f32;
        for tau in 1..=self.max_lag {
            running += self.diff[tau];
            self.diff[tau] = if running > 0.0 { self.diff[tau] * tau as f32 / running } else { 1.0 };
        }
        // First dip under the threshold (then walk to its bottom); else global minimum.
        let mut best = 0usize;
        let mut tau = self.min_lag;
        while tau < self.max_lag {
            if self.diff[tau] < self.threshold {
                while tau + 1 < self.max_lag && self.diff[tau + 1] < self.diff[tau] {
                    tau += 1;
                }
                best = tau;
                break;
            }
            tau += 1;
        }
        if best == 0 {
            best = (self.min_lag..self.max_lag).min_by(|a, b| self.diff[*a].total_cmp(&self.diff[*b])).unwrap_or(0);
            if best == 0 || self.diff[best] > 0.5 {
                return PitchEstimate { period: 0.0, aperiodicity: self.diff.get(best).copied().unwrap_or(1.0) };
            }
        }
        // Parabolic interpolation around the minimum.
        let (a, b, c) = (self.diff[best - 1], self.diff[best], self.diff[best + 1]);
        let den = a - 2.0 * b + c;
        let shift = if den.abs() > 1e-12 { (0.5 * (a - c) / den).clamp(-1.0, 1.0) } else { 0.0 };
        PitchEstimate { period: best as f32 + shift, aperiodicity: b }
    }
}

/// Frequency (Hz) to fractional MIDI note.
pub fn hz_to_midi(hz: f32) -> f32 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, sr: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (i as f32 * hz / sr * std::f32::consts::TAU).sin()).collect()
    }

    #[test]
    fn finds_sine_and_rich_tones() {
        let sr = 24000.0;
        let mut y = Yin::new(sr, 70.0, 1000.0);
        for hz in [82.4f32, 110.0, 220.0, 440.0, 880.0] {
            let est = y.estimate(&sine(hz, sr, 2000));
            let got = sr / est.period;
            assert!((got - hz).abs() / hz < 0.003, "{hz} Hz -> {got}");
        }
        // Sawtooth-like (strong harmonics): no octave error.
        let saw: Vec<f32> = (0..2000).map(|i| (i as f32 * 150.0 / sr).fract() * 2.0 - 1.0).collect();
        let got = sr / y.estimate(&saw).period;
        assert!((got - 150.0).abs() < 1.0, "saw 150 -> {got}");
    }

    #[test]
    fn noise_is_unvoiced() {
        let mut r = crate::util::Rng::new(7);
        let noise: Vec<f32> = (0..2000).map(|_| r.next_f32() * 2.0 - 1.0).collect();
        let mut y = Yin::new(24000.0, 70.0, 1000.0);
        let e = y.estimate(&noise);
        assert!(e.period == 0.0 || e.aperiodicity > 0.3, "{e:?}");
    }
}
