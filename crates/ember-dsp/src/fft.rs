//! Radix-2 complex FFT (iterative Cooley–Tukey, textbook) and a streaming
//! STFT helper with Hann windows and overlap-add. Tables are built in `new`;
//! transforms do not allocate.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct C32 {
    pub re: f32,
    pub im: f32,
}

impl C32 {
    pub fn norm_sqr(self) -> f32 {
        self.re * self.re + self.im * self.im
    }
}

pub struct Fft {
    n: usize,
    twiddle: Vec<C32>,
    rev: Vec<usize>,
}

impl Fft {
    /// `n` must be a power of two.
    pub fn new(n: usize) -> Self {
        assert!(n.is_power_of_two() && n >= 2);
        let bits = n.trailing_zeros();
        let rev = (0..n).map(|i| i.reverse_bits() >> (usize::BITS - bits)).collect();
        let twiddle = (0..n / 2)
            .map(|k| {
                let a = -std::f64::consts::TAU * k as f64 / n as f64;
                C32 { re: a.cos() as f32, im: a.sin() as f32 }
            })
            .collect();
        Self { n, twiddle, rev }
    }

    pub fn len(&self) -> usize {
        self.n
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// In-place forward transform (no scaling).
    pub fn forward(&self, x: &mut [C32]) {
        self.run(x, false)
    }

    /// In-place inverse transform, scaled by 1/n.
    pub fn inverse(&self, x: &mut [C32]) {
        self.run(x, true);
        let s = 1.0 / self.n as f32;
        for v in x.iter_mut() {
            v.re *= s;
            v.im *= s;
        }
    }

    fn run(&self, x: &mut [C32], inv: bool) {
        let n = self.n;
        for i in 0..n {
            let j = self.rev[i];
            if j > i {
                x.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let step = n / len;
            for start in (0..n).step_by(len) {
                for k in 0..len / 2 {
                    let mut w = self.twiddle[k * step];
                    if inv {
                        w.im = -w.im;
                    }
                    let a = x[start + k];
                    let b = x[start + k + len / 2];
                    let t = C32 { re: b.re * w.re - b.im * w.im, im: b.re * w.im + b.im * w.re };
                    x[start + k] = C32 { re: a.re + t.re, im: a.im + t.im };
                    x[start + k + len / 2] = C32 { re: a.re - t.re, im: a.im - t.im };
                }
            }
            len *= 2;
        }
    }
}

/// Streaming stereo STFT with 75% overlap. Feed samples one by one; every hop the
/// callback gets both channels' spectra (bins 0..=n/2 are meaningful) to modify.
/// Output is delayed by `latency()` samples; with an untouched spectrum the
/// output equals the delayed input.
pub struct Stft {
    pub fft: Fft,
    n: usize,
    hop: usize,
    win: Vec<f32>,
    in_l: Vec<f32>,
    in_r: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    pub spec_l: Vec<C32>,
    pub spec_r: Vec<C32>,
    pos: usize,
    count: usize,
    norm: f32,
}

impl Stft {
    pub fn new(n: usize) -> Self {
        let hop = n / 4;
        // Periodic Hann for analysis and synthesis: sum of squares at hop n/4 = 1.5.
        let win: Vec<f32> = (0..n).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()).collect();
        Self {
            fft: Fft::new(n),
            n,
            hop,
            win,
            in_l: vec![0.0; n],
            in_r: vec![0.0; n],
            out_l: vec![0.0; n],
            out_r: vec![0.0; n],
            spec_l: vec![C32::default(); n],
            spec_r: vec![C32::default(); n],
            pos: 0,
            count: 0,
            norm: 1.0 / 1.5,
        }
    }

    pub fn latency(&self) -> usize {
        self.n
    }

    pub fn size(&self) -> usize {
        self.n
    }

    pub fn hop(&self) -> usize {
        self.hop
    }

    /// Push one stereo sample, get one delayed output sample.
    #[inline]
    pub fn tick(&mut self, l: f32, r: f32, mut frame: impl FnMut(&mut [C32], &mut [C32])) -> (f32, f32) {
        let i = self.pos;
        self.in_l[i] = l;
        self.in_r[i] = r;
        let out = (self.out_l[i], self.out_r[i]);
        self.out_l[i] = 0.0;
        self.out_r[i] = 0.0;
        self.pos = (self.pos + 1) % self.n;
        self.count += 1;
        if self.count == self.hop {
            self.count = 0;
            let n = self.n;
            // Oldest sample of the frame is at `pos`.
            for k in 0..n {
                let j = (self.pos + k) % n;
                self.spec_l[k] = C32 { re: self.in_l[j] * self.win[k], im: 0.0 };
                self.spec_r[k] = C32 { re: self.in_r[j] * self.win[k], im: 0.0 };
            }
            self.fft.forward(&mut self.spec_l);
            self.fft.forward(&mut self.spec_r);
            frame(&mut self.spec_l, &mut self.spec_r);
            // Keep the spectrum Hermitian so the result stays real.
            for k in 1..n / 2 {
                self.spec_l[n - k] = C32 { re: self.spec_l[k].re, im: -self.spec_l[k].im };
                self.spec_r[n - k] = C32 { re: self.spec_r[k].re, im: -self.spec_r[k].im };
            }
            self.fft.inverse(&mut self.spec_l);
            self.fft.inverse(&mut self.spec_r);
            for k in 0..n {
                let j = (self.pos + k) % n;
                let w = self.win[k] * self.norm;
                self.out_l[j] += self.spec_l[k].re * w;
                self.out_r[j] += self.spec_r[k].re * w;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_naive_dft_and_inverts() {
        let n = 64;
        let f = Fft::new(n);
        let x: Vec<C32> = (0..n).map(|i| C32 { re: ((i * 7) % 11) as f32 - 5.0, im: ((i * 3) % 5) as f32 }).collect();
        let mut y = x.clone();
        f.forward(&mut y);
        for k in 0..n {
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (j, v) in x.iter().enumerate() {
                let a = -std::f64::consts::TAU * (k * j) as f64 / n as f64;
                re += v.re as f64 * a.cos() - v.im as f64 * a.sin();
                im += v.re as f64 * a.sin() + v.im as f64 * a.cos();
            }
            assert!((y[k].re as f64 - re).abs() < 1e-3 && (y[k].im as f64 - im).abs() < 1e-3, "bin {k}");
        }
        f.inverse(&mut y);
        for (a, b) in x.iter().zip(&y) {
            assert!((a.re - b.re).abs() < 1e-4 && (a.im - b.im).abs() < 1e-4);
        }
    }

    #[test]
    fn stft_passthrough_is_exact_delay() {
        let mut s = Stft::new(512);
        let d = s.latency();
        let x: Vec<f32> = (0..8000).map(|i| (i as f32 * 0.013).sin() * 0.5 + ((i * 31) % 17) as f32 * 0.01).collect();
        let y: Vec<f32> = x.iter().map(|v| s.tick(*v, -*v, |_, _| {}).0).collect();
        let err = (d + 512..8000).map(|i| (y[i] - x[i - d]).abs()).fold(0.0f32, f32::max);
        assert!(err < 1e-4, "max err {err}");
    }
}
