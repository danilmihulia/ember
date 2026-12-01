//! Loudness (LUFS) and true peak, following ITU-R BS.1770-4 / EBU R128 (public standards).
//!
//! * K-weighting: high-shelf + high-pass pre-filter. Coefficients for any rate are
//!   derived from the analogue parameters of the standard's 48 kHz filters
//!   (bilinear transform), as is common practice.
//! * Momentary (400 ms), short-term (3 s) and gated integrated loudness
//!   (blocks of 400 ms with 75% overlap; absolute gate −70 LUFS, relative −10 LU).
//! * True peak: 4× oversampling with a windowed-sinc interpolator (BS.1770 Annex 2 approach).

#[derive(Clone, Copy, Default)]
struct Sos {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Sos {
    #[inline]
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

fn k_filters(sr: f64) -> (Sos, Sos) {
    // Stage 1: high shelf (+4 dB above ~1.7 kHz, head effects).
    let f0 = 1681.974450955533;
    let g = 3.999843853973347;
    let q = 0.7071752369554196;
    let k = (std::f64::consts::PI * f0 / sr).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Sos { b0: (vh + vb * k / q + k * k) / a0, b1: 2.0 * (k * k - vh) / a0, b2: (vh - vb * k / q + k * k) / a0, a1: 2.0 * (k * k - 1.0) / a0, a2: (1.0 - k / q + k * k) / a0, ..Default::default() };
    // Stage 2: high-pass (RLB weighting).
    let f0 = 38.13547087602444;
    let q = 0.5003270373238773;
    let k = (std::f64::consts::PI * f0 / sr).tan();
    let a0 = 1.0 + k / q + k * k;
    let hp = Sos { b0: 1.0, b1: -2.0, b2: 1.0, a1: 2.0 * (k * k - 1.0) / a0, a2: (1.0 - k / q + k * k) / a0, ..Default::default() };
    (shelf, hp)
}

const OS: usize = 4;
const TAPS: usize = 12; // per phase

pub struct LoudnessMeter {
    sr: f64,
    k: [(Sos, Sos); 2],
    /// Mean square per 100 ms sub-block (ring of the last 30 = 3 s).
    sub: Vec<f64>,
    sub_pos: usize,
    sub_filled: usize,
    acc: f64,
    acc_n: usize,
    sub_len: usize,
    /// Energies of every 400 ms block since reset (for the integrated value).
    blocks: Vec<f64>,
    pub momentary: f64,
    pub short_term: f64,
    // True peak
    fir: Vec<[f32; TAPS]>,
    hist: [[f32; TAPS]; 2],
    hpos: usize,
    pub true_peak: f32,
    pub sample_peak: f32,
}

fn lufs(ms: f64) -> f64 {
    if ms <= 0.0 {
        -f64::INFINITY
    } else {
        -0.691 + 10.0 * ms.log10()
    }
}

impl LoudnessMeter {
    pub fn new(sr: f32) -> Self {
        let sr = sr as f64;
        let k = k_filters(sr);
        // Windowed-sinc 4x interpolator, split into OS phases.
        let n = TAPS * OS;
        let mut fir = vec![[0.0f32; TAPS]; OS];
        for (i, t) in (0..n).enumerate() {
            let x = (t as f64 - (n as f64 - 1.0) / 2.0) / OS as f64;
            let sinc = if x.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
            let w = 0.5 - 0.5 * (std::f64::consts::TAU * (i as f64 + 0.5) / n as f64).cos();
            fir[i % OS][i / OS] = (sinc * w) as f32;
        }
        Self {
            sr,
            k: [k, k],
            sub: vec![0.0; 30],
            sub_pos: 0,
            sub_filled: 0,
            acc: 0.0,
            acc_n: 0,
            sub_len: (sr * 0.1) as usize,
            blocks: Vec::with_capacity(6000), // 10 minutes
            momentary: -f64::INFINITY,
            short_term: -f64::INFINITY,
            fir,
            hist: [[0.0; TAPS]; 2],
            hpos: 0,
            true_peak: 0.0,
            sample_peak: 0.0,
        }
    }

    /// Start over without allocating (safe on the audio thread).
    pub fn reset(&mut self) {
        let k = k_filters(self.sr);
        self.k = [k, k];
        self.sub.fill(0.0);
        self.sub_pos = 0;
        self.sub_filled = 0;
        self.acc = 0.0;
        self.acc_n = 0;
        self.blocks.clear();
        self.momentary = -f64::INFINITY;
        self.short_term = -f64::INFINITY;
        self.hist = [[0.0; TAPS]; 2];
        self.hpos = 0;
        self.true_peak = 0.0;
        self.sample_peak = 0.0;
    }

    /// Feed stereo audio. Allocation-free except for growing the block list
    /// (one f64 per 100 ms; capacity for ~7 minutes is pre-reserved).
    pub fn process(&mut self, l: &[f32], r: &[f32]) {
        for i in 0..l.len() {
            let x = [l[i], r[i]];
            let mut e = 0.0;
            for c in 0..2 {
                let (s, h) = &mut self.k[c];
                let y = h.run(s.run(x[c] as f64));
                e += y * y;
                // True peak.
                self.sample_peak = self.sample_peak.max(x[c].abs());
                self.hist[c][self.hpos] = x[c];
            }
            for c in 0..2 {
                for ph in 0..OS {
                    let mut v = 0.0f32;
                    for t in 0..TAPS {
                        v += self.fir[ph][t] * self.hist[c][(self.hpos + TAPS - t) % TAPS];
                    }
                    self.true_peak = self.true_peak.max(v.abs());
                }
            }
            self.hpos = (self.hpos + 1) % TAPS;
            self.acc += e;
            self.acc_n += 1;
            if self.acc_n == self.sub_len {
                self.sub[self.sub_pos] = self.acc / self.acc_n as f64;
                self.sub_pos = (self.sub_pos + 1) % 30;
                self.sub_filled = (self.sub_filled + 1).min(30);
                self.acc = 0.0;
                self.acc_n = 0;
                let last = |n: usize| -> f64 {
                    let n = n.min(self.sub_filled).max(1);
                    (0..n).map(|k| self.sub[(self.sub_pos + 30 - 1 - k) % 30]).sum::<f64>() / n as f64
                };
                if self.sub_filled >= 4 {
                    let m = last(4);
                    self.momentary = lufs(m);
                    if self.blocks.len() < self.blocks.capacity() {
                        self.blocks.push(m);
                    }
                }
                if self.sub_filled >= 30 {
                    self.short_term = lufs(last(30));
                }
            }
        }
    }

    /// Gated integrated loudness since the last reset (LUFS).
    /// (Allocation-free: safe to call on the audio thread.)
    pub fn integrated(&self) -> f64 {
        let (mut s, mut n) = (0.0, 0usize);
        for m in self.blocks.iter().filter(|m| lufs(**m) > -70.0) {
            s += m;
            n += 1;
        }
        if n == 0 {
            return -f64::INFINITY;
        }
        let rel = lufs(s / n as f64) - 10.0;
        let (mut s2, mut n2) = (0.0, 0usize);
        for m in self.blocks.iter().filter(|m| lufs(**m) > -70.0 && lufs(**m) > rel) {
            s2 += m;
            n2 += 1;
        }
        if n2 == 0 {
            return -f64::INFINITY;
        }
        lufs(s2 / n2 as f64)
    }

    /// Number of 100 ms steps measured so far.
    pub fn steps(&self) -> usize {
        self.blocks.len()
    }

    pub fn true_peak_db(&self) -> f32 {
        20.0 * self.true_peak.max(1e-9).log10()
    }
}

/// Measure a whole rendered signal: (integrated LUFS, true peak dBTP).
pub fn measure(l: &[f32], r: &[f32], sr: f32) -> (f64, f32) {
    let mut m = LoudnessMeter::new(sr);
    m.blocks.reserve(l.len() / (sr as usize / 10).max(1) + 16);
    m.process(l, r);
    (m.integrated(), m.true_peak_db())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, amp: f32, secs: f32, sr: f32, phase: f32) -> Vec<f32> {
        (0..(secs * sr) as usize).map(|i| amp * (i as f32 * hz / sr * std::f32::consts::TAU + phase).sin()).collect()
    }

    #[test]
    fn reference_tone_reads_as_the_standard_says() {
        // BS.1770: a 0 dBFS 1 kHz sine in one channel reads -3.01 LKFS.
        for sr in [44100.0f32, 48000.0, 96000.0] {
            let s = sine(1000.0, 1.0, 5.0, sr, 0.0);
            let z = vec![0.0; s.len()];
            let (i, _) = measure(&s, &z, sr);
            assert!((i + 3.01).abs() < 0.1, "{sr}: {i:.2} LUFS");
            // Both channels: +3 dB.
            let (i2, _) = measure(&s, &s, sr);
            assert!((i2 - (i + 3.01)).abs() < 0.05);
        }
    }

    #[test]
    fn gating_ignores_silence() {
        let sr = 48000.0;
        let mut s = sine(1000.0, 0.1, 4.0, sr, 0.0);
        let loud = measure(&s, &s, sr).0;
        s.extend(vec![0.0; 48000 * 8]); // long silence
        let with_silence = measure(&s, &s, sr).0;
        assert!((loud - with_silence).abs() < 0.2, "{loud:.2} vs {with_silence:.2}");
    }

    #[test]
    fn true_peak_catches_inter_sample_peaks() {
        let sr = 48000.0;
        // fs/4 sine at 45°: every sample is at ±0.707, the real waveform reaches 1.0.
        let s = sine(12000.0, 1.0, 1.0, sr, std::f32::consts::FRAC_PI_4);
        let mut m = LoudnessMeter::new(sr);
        m.process(&s, &s);
        let sp = 20.0 * m.sample_peak.log10();
        let tp = m.true_peak_db();
        assert!((sp + 3.01).abs() < 0.1, "sample peak {sp:.2}");
        assert!(tp > -0.6 && tp < 0.3, "true peak {tp:.2} dBTP");
    }

    #[test]
    fn momentary_and_short_term_track_the_level() {
        let sr = 48000.0;
        let s = sine(1000.0, 0.5, 4.0, sr, 0.0);
        let mut m = LoudnessMeter::new(sr);
        m.process(&s, &s);
        let expect = -3.01 + 3.01 + 20.0 * 0.5f64.log10();
        assert!((m.momentary - expect).abs() < 0.2 && (m.short_term - expect).abs() < 0.2, "{} {} vs {expect}", m.momentary, m.short_term);
    }
}
