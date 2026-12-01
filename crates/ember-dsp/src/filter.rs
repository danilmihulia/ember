//! Filters.
//!
//! * `Biquad` — coefficient formulas from the public "Audio EQ Cookbook"
//!   (R. Bristow-Johnson), transposed direct form II.
//! * `Svf` — topology-preserving-transform state variable filter
//!   (trapezoidal integration, as described in public papers by A. Simper).
//!   Stable under fast modulation, used for synth filters.

use crate::util::TAU;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BiquadKind {
    LowPass,
    HighPass,
    Peak,
    LowShelf,
    HighShelf,
    Notch,
    /// Constant 0 dB peak gain band-pass.
    BandPass,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    pub fn new() -> Self {
        Self { b0: 1.0, ..Default::default() }
    }

    /// Set coefficients. `q` is resonance / bandwidth, `gain_db` used by peak and shelves.
    pub fn set(&mut self, kind: BiquadKind, sr: f32, freq: f32, q: f32, gain_db: f32) {
        let freq = freq.clamp(10.0, sr * 0.49);
        let q = q.max(0.05);
        let w0 = TAU * freq / sr;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let a = 10f32.powf(gain_db / 40.0);
        let (b0, b1, b2, a0, a1, a2) = match kind {
            BiquadKind::LowPass => {
                let b1 = 1.0 - cos;
                (b1 * 0.5, b1, b1 * 0.5, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
            }
            BiquadKind::HighPass => {
                let b1 = -(1.0 + cos);
                (-b1 * 0.5, b1, -b1 * 0.5, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
            }
            BiquadKind::Peak => (
                1.0 + alpha * a,
                -2.0 * cos,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos,
                1.0 - alpha / a,
            ),
            BiquadKind::LowShelf => {
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos + sq),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                    a * ((a + 1.0) - (a - 1.0) * cos - sq),
                    (a + 1.0) + (a - 1.0) * cos + sq,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                    (a + 1.0) + (a - 1.0) * cos - sq,
                )
            }
            BiquadKind::HighShelf => {
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos + sq),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                    a * ((a + 1.0) + (a - 1.0) * cos - sq),
                    (a + 1.0) - (a - 1.0) * cos + sq,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos),
                    (a + 1.0) - (a - 1.0) * cos - sq,
                )
            }
            BiquadKind::Notch => (1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            BiquadKind::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
        };
        let inv = 1.0 / a0;
        self.b0 = b0 * inv;
        self.b1 = b1 * inv;
        self.b2 = b2 * inv;
        self.a1 = a1 * inv;
        self.a2 = a2 * inv;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    /// Magnitude response at `freq` (linear).
    pub fn magnitude(&self, freq: f32, sr: f32) -> f32 {
        let w = TAU as f64 * freq as f64 / sr as f64;
        let (c1, s1) = (w.cos(), -w.sin());
        let (c2, s2) = ((2.0 * w).cos(), -(2.0 * w).sin());
        let (b0, b1, b2, a1, a2) = (self.b0 as f64, self.b1 as f64, self.b2 as f64, self.a1 as f64, self.a2 as f64);
        let nr = b0 + b1 * c1 + b2 * c2;
        let ni = b1 * s1 + b2 * s2;
        let dr = 1.0 + a1 * c1 + a2 * c2;
        let di = a1 * s1 + a2 * s2;
        (((nr * nr + ni * ni) / (dr * dr + di * di)).sqrt()) as f32
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// TPT state variable filter. Outputs low/band/high simultaneously.
#[derive(Clone, Copy, Debug, Default)]
pub struct Svf {
    ic1: f32,
    ic2: f32,
    a1: f32,
    a2: f32,
    a3: f32,
    k: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct SvfOut {
    pub low: f32,
    pub band: f32,
    pub high: f32,
}

impl Svf {
    /// `res` in 0..1 (1 = near self-oscillation).
    #[inline]
    pub fn set(&mut self, sr: f32, cutoff: f32, res: f32) {
        let cutoff = cutoff.clamp(20.0, sr * 0.45);
        let g = (std::f32::consts::PI * cutoff / sr).tan();
        self.k = 2.0 - 1.98 * res.clamp(0.0, 1.0);
        self.a1 = 1.0 / (1.0 + g * (g + self.k));
        self.a2 = g * self.a1;
        self.a3 = g * self.a2;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> SvfOut {
        let v3 = x - self.ic2;
        let v1 = self.a1 * self.ic1 + self.a2 * v3;
        let v2 = self.ic2 + self.a2 * self.ic1 + self.a3 * v3;
        self.ic1 = 2.0 * v1 - self.ic1;
        self.ic2 = 2.0 * v2 - self.ic2;
        SvfOut { low: v2, band: v1, high: x - self.k * v1 - v2 }
    }

    pub fn reset(&mut self) {
        self.ic1 = 0.0;
        self.ic2 = 0.0;
    }
}

/// One-pole lowpass, used for damping and smoothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct OnePole {
    pub z: f32,
}

impl OnePole {
    /// `coef` in 0..1, higher = more smoothing.
    #[inline]
    pub fn process(&mut self, x: f32, coef: f32) -> f32 {
        self.z = x + (self.z - x) * coef;
        self.z
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms_of_sine(f: &mut impl FnMut(f32) -> f32, hz: f32, sr: f32) -> f32 {
        let n = (sr * 0.5) as usize;
        let mut acc = 0.0;
        for i in 0..n {
            let y = f((TAU * hz * i as f32 / sr).sin());
            if i > n / 2 {
                acc += y * y;
            }
        }
        (acc / (n / 2) as f32).sqrt()
    }

    #[test]
    fn lowpass_attenuates_highs() {
        let sr = 48000.0;
        let mut bq = Biquad::new();
        bq.set(BiquadKind::LowPass, sr, 500.0, 0.707, 0.0);
        let lo = rms_of_sine(&mut |x| bq.process(x), 100.0, sr);
        bq.reset();
        let hi = rms_of_sine(&mut |x| bq.process(x), 8000.0, sr);
        assert!(lo > 0.6 && hi < 0.05, "lo {lo} hi {hi}");
    }

    #[test]
    fn peak_boosts_center() {
        let sr = 48000.0;
        let mut bq = Biquad::new();
        bq.set(BiquadKind::Peak, sr, 1000.0, 1.0, 12.0);
        let c = rms_of_sine(&mut |x| bq.process(x), 1000.0, sr);
        assert!((c / 0.7071 - 3.98).abs() < 0.2, "gain {}", c / 0.7071);
    }

    #[test]
    fn svf_lowpass_stable() {
        let sr = 48000.0;
        let mut f = Svf::default();
        f.set(sr, 1000.0, 0.95);
        let lo = rms_of_sine(&mut |x| f.process(x).low, 100.0, sr);
        assert!(lo.is_finite() && lo > 0.5);
    }
}
