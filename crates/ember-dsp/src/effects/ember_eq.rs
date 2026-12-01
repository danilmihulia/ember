//! "Ember EQ": 8-band parametric EQ with dynamic bands and a live analyzer.
//!
//! Bands: bell, low/high shelf, low/high cut (12/24/48 dB/oct Butterworth
//! cascades), notch. A dynamic band applies its gain only while the band's own
//! level is above the threshold (e.g. cut harshness only when it gets harsh).
//! The analyzer publishes a log-frequency spectrum of the output through
//! atomics (`SpectrumTap`) — no locks between audio and UI.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use crate::fft::{Fft, C32};
use crate::filter::{Biquad, BiquadKind};
use crate::util::{db_to_gain, gain_to_db, time_coef};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BandKind {
    Bell,
    LowShelf,
    HighShelf,
    LowCut,
    HighCut,
    Notch,
}

impl BandKind {
    pub const ALL: [BandKind; 6] = [BandKind::Bell, BandKind::LowShelf, BandKind::HighShelf, BandKind::LowCut, BandKind::HighCut, BandKind::Notch];
    pub fn name(self) -> &'static str {
        match self {
            BandKind::Bell => "Bell",
            BandKind::LowShelf => "Low shelf",
            BandKind::HighShelf => "High shelf",
            BandKind::LowCut => "Low cut",
            BandKind::HighCut => "High cut",
            BandKind::Notch => "Notch",
        }
    }
    pub fn has_gain(self) -> bool {
        matches!(self, BandKind::Bell | BandKind::LowShelf | BandKind::HighShelf)
    }
    pub fn is_cut(self) -> bool {
        matches!(self, BandKind::LowCut | BandKind::HighCut)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct EqBand {
    pub on: bool,
    pub kind: BandKind,
    pub freq: f32,
    pub gain: f32,
    pub q: f32,
    /// Cut slope in dB/oct: 12, 24 or 48.
    pub slope: u8,
    pub dynamic: bool,
    /// dBFS: the band's gain applies above this level (dynamic bands).
    pub threshold: f32,
}

impl Default for EqBand {
    fn default() -> Self {
        Self { on: false, kind: BandKind::Bell, freq: 1000.0, gain: 0.0, q: 1.0, slope: 24, dynamic: false, threshold: -24.0 }
    }
}

pub const BANDS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct EmberEqParams {
    pub bands: [EqBand; BANDS],
    pub output: f32,
}

impl Default for EmberEqParams {
    fn default() -> Self {
        let b = |kind, freq| EqBand { kind, freq, ..Default::default() };
        Self {
            bands: [
                EqBand { q: 0.707, ..b(BandKind::LowCut, 30.0) },
                EqBand { q: 0.707, ..b(BandKind::LowShelf, 100.0) },
                b(BandKind::Bell, 250.0),
                b(BandKind::Bell, 1000.0),
                b(BandKind::Bell, 3000.0),
                b(BandKind::Bell, 6000.0),
                EqBand { q: 0.707, ..b(BandKind::HighShelf, 10000.0) },
                EqBand { q: 0.707, ..b(BandKind::HighCut, 18000.0) },
            ],
            output: 0.0,
        }
    }
}

/// Butterworth section Qs for 2/4/8-pole cascades.
fn cut_qs(slope: u8) -> &'static [f32] {
    match slope {
        0..=12 => &[std::f32::consts::FRAC_1_SQRT_2],
        13..=24 => &[0.541_196, 1.306_563],
        _ => &[0.509_796, 0.601_345, 0.899_976, 2.562_916],
    }
}

/// Configure the sections of one band; returns how many are used.
fn configure(b: &EqBand, gain: f32, sr: f32, out: &mut [Biquad; 4]) -> usize {
    match b.kind {
        BandKind::Bell => {
            out[0].set(BiquadKind::Peak, sr, b.freq, b.q, gain);
            1
        }
        BandKind::LowShelf => {
            out[0].set(BiquadKind::LowShelf, sr, b.freq, b.q, gain);
            1
        }
        BandKind::HighShelf => {
            out[0].set(BiquadKind::HighShelf, sr, b.freq, b.q, gain);
            1
        }
        BandKind::Notch => {
            out[0].set(BiquadKind::Notch, sr, b.freq, b.q.max(0.3), 0.0);
            1
        }
        BandKind::LowCut | BandKind::HighCut => {
            let kind = if b.kind == BandKind::LowCut { BiquadKind::HighPass } else { BiquadKind::LowPass };
            let qs = cut_qs(b.slope);
            // 12 dB/oct uses the band's Q (resonant cut); steeper cascades are Butterworth.
            for (i, q) in qs.iter().enumerate() {
                let q = if qs.len() == 1 { b.q } else { *q };
                out[i].set(kind, sr, b.freq, q, 0.0);
            }
            qs.len()
        }
    }
}

/// Static frequency response of the whole EQ in dB (for drawing the curve).
pub fn response_db(p: &EmberEqParams, sr: f32, freq: f32) -> f32 {
    let mut db = p.output;
    for b in p.bands.iter().filter(|b| b.on) {
        db += band_response_db(b, sr, freq);
    }
    db
}

pub fn band_response_db(b: &EqBand, sr: f32, freq: f32) -> f32 {
    let mut s = [Biquad::new(); 4];
    let n = configure(b, b.gain, sr, &mut s);
    s[..n].iter().map(|f| gain_to_db(f.magnitude(freq, sr).max(1e-6))).sum()
}

// ---- Analyzer ---------------------------------------------------------------

pub const SPECTRUM_BINS: usize = 96;
pub const SPECTRUM_LO: f32 = 20.0;
pub const SPECTRUM_HI: f32 = 20000.0;

/// Shared spectrum (dBFS per log-spaced band). Written by audio, read by UI.
pub struct SpectrumTap {
    bins: [AtomicU32; SPECTRUM_BINS],
    pub updates: AtomicU64,
}

impl Default for SpectrumTap {
    fn default() -> Self {
        Self { bins: std::array::from_fn(|_| AtomicU32::new((-120.0f32).to_bits())), updates: AtomicU64::new(0) }
    }
}

impl SpectrumTap {
    pub fn read(&self) -> [f32; SPECTRUM_BINS] {
        std::array::from_fn(|i| f32::from_bits(self.bins[i].load(Ordering::Relaxed)))
    }
    /// Centre frequency of band `i`.
    pub fn freq(i: usize) -> f32 {
        SPECTRUM_LO * (SPECTRUM_HI / SPECTRUM_LO).powf((i as f32 + 0.5) / SPECTRUM_BINS as f32)
    }
}

const AN: usize = 4096;

struct Analyzer {
    fft: Fft,
    ring: Vec<f32>,
    pos: usize,
    count: usize,
    buf: Vec<C32>,
    win: Vec<f32>,
    tap: Arc<SpectrumTap>,
}

impl Analyzer {
    fn new(tap: Arc<SpectrumTap>) -> Self {
        Self {
            fft: Fft::new(AN),
            ring: vec![0.0; AN],
            pos: 0,
            count: 0,
            buf: vec![C32::default(); AN],
            win: (0..AN).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / AN as f32).cos()).collect(),
            tap,
        }
    }

    #[inline]
    fn push(&mut self, x: f32, sr: f32) {
        self.ring[self.pos] = x;
        self.pos = (self.pos + 1) % AN;
        self.count += 1;
        if self.count >= AN / 4 {
            self.count = 0;
            for k in 0..AN {
                self.buf[k] = C32 { re: self.ring[(self.pos + k) % AN] * self.win[k], im: 0.0 };
            }
            self.fft.forward(&mut self.buf);
            // Full-scale sine through a Hann window peaks at N/4.
            let norm = 4.0 / AN as f32;
            let hz_per_bin = sr / AN as f32;
            for b in 0..SPECTRUM_BINS {
                let f0 = SPECTRUM_LO * (SPECTRUM_HI / SPECTRUM_LO).powf(b as f32 / SPECTRUM_BINS as f32);
                let f1 = SPECTRUM_LO * (SPECTRUM_HI / SPECTRUM_LO).powf((b + 1) as f32 / SPECTRUM_BINS as f32);
                let k0 = ((f0 / hz_per_bin) as usize).clamp(1, AN / 2 - 1);
                let k1 = ((f1 / hz_per_bin).ceil() as usize).clamp(k0 + 1, AN / 2);
                let m = self.buf[k0..k1].iter().map(|c| c.norm_sqr()).fold(0.0f32, f32::max);
                let db = gain_to_db((m.sqrt() * norm).max(1e-7));
                self.tap.bins[b].store(db.to_bits(), Ordering::Relaxed);
            }
            self.tap.updates.fetch_add(1, Ordering::Relaxed);
        }
    }
}

// ---- Runtime ----------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct BandRt {
    l: [Biquad; 4],
    r: [Biquad; 4],
    n: usize,
    det: Biquad,
    env: f32,
    amount: f32,
    applied_gain: f32,
    cfg: Option<EqBand>,
}

pub struct EmberEq {
    sr: f32,
    bands: [BandRt; BANDS],
    analyzer: Analyzer,
    gr: f32,
}

impl EmberEq {
    pub fn new(sr: f32) -> Self {
        Self { sr, bands: [BandRt::default(); BANDS], analyzer: Analyzer::new(Arc::new(SpectrumTap::default())), gr: 0.0 }
    }

    pub fn tap(&self) -> Arc<SpectrumTap> {
        self.analyzer.tap.clone()
    }

    /// Largest dynamic gain change right now (dB), for the meter.
    pub fn gain_reduction_db(&self) -> f32 {
        self.gr
    }

    pub fn process(&mut self, p: &EmberEqParams, l: &mut [f32], r: &mut [f32]) {
        const CHUNK: usize = 32;
        let sr = self.sr;
        let att = time_coef(5.0, sr / CHUNK as f32);
        let rel = time_coef(80.0, sr / CHUNK as f32);
        let env_rel = time_coef(30.0, sr);
        let out_gain = db_to_gain(p.output);
        let mut max_dyn = 0.0f32;
        let mut start = 0;
        while start < l.len() {
            let end = (start + CHUNK).min(l.len());
            for (bi, b) in p.bands.iter().enumerate() {
                let rt = &mut self.bands[bi];
                if !b.on {
                    rt.cfg = None;
                    continue;
                }
                let dynamic = b.dynamic && b.kind.has_gain();
                if rt.cfg.map(|c| c.freq != b.freq || c.q != b.q).unwrap_or(true) {
                    rt.det.set(BiquadKind::BandPass, sr, b.freq, b.q.max(0.5), 0.0);
                }
                // Dynamic: how far above the threshold the band is (0..1 over a 6 dB knee).
                let gain = if dynamic {
                    for i in start..end {
                        let x = rt.det.process((l[i] + r[i]) * 0.5).abs();
                        rt.env = if x > rt.env { x } else { x + env_rel * (rt.env - x) };
                    }
                    let over = ((gain_to_db(rt.env.max(1e-9)) - b.threshold) / 6.0).clamp(0.0, 1.0);
                    let c = if over > rt.amount { att } else { rel };
                    rt.amount = over + c * (rt.amount - over);
                    max_dyn = max_dyn.max((b.gain * rt.amount).abs());
                    b.gain * rt.amount
                } else {
                    b.gain
                };
                let changed = rt.cfg != Some(*b) || (dynamic && (gain - rt.applied_gain).abs() > 0.01);
                if changed {
                    let was = rt.cfg.map(|c| (c.kind, c.slope));
                    let n = configure(b, gain, sr, &mut rt.l);
                    configure(b, gain, sr, &mut rt.r);
                    if was != Some((b.kind, b.slope)) {
                        for k in 0..4 {
                            rt.l[k].reset();
                            rt.r[k].reset();
                        }
                    }
                    rt.n = n;
                    rt.cfg = Some(*b);
                    rt.applied_gain = gain;
                }
                for i in start..end {
                    let (mut xl, mut xr) = (l[i], r[i]);
                    for k in 0..rt.n {
                        xl = rt.l[k].process(xl);
                        xr = rt.r[k].process(xr);
                    }
                    l[i] = xl;
                    r[i] = xr;
                }
            }
            for i in start..end {
                l[i] *= out_gain;
                r[i] *= out_gain;
                self.analyzer.push((l[i] + r[i]) * 0.5, sr);
            }
            start = end;
        }
        self.gr = max_dyn;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone_gain_db(p: &EmberEqParams, hz: f32, amp: f32) -> f32 {
        let sr = 48000.0;
        let mut e = EmberEq::new(sr);
        let x: Vec<f32> = (0..48000).map(|i| amp * (i as f32 * hz / sr * std::f32::consts::TAU).sin()).collect();
        let mut l = x.clone();
        let mut r = x.clone();
        e.process(p, &mut l, &mut r);
        assert!(l.iter().all(|v| v.is_finite()));
        let rms = |v: &[f32]| (v.iter().map(|a| a * a).sum::<f32>() / v.len() as f32).sqrt();
        20.0 * (rms(&l[24000..]) / rms(&x[24000..])).log10()
    }

    #[test]
    fn bands_do_what_the_curve_says() {
        let mut p = EmberEqParams::default();
        assert!(tone_gain_db(&p, 1000.0, 0.3).abs() < 0.01, "all bands off = transparent");
        p.bands[3] = EqBand { on: true, kind: BandKind::Bell, freq: 1000.0, gain: 6.0, q: 1.0, ..Default::default() };
        p.bands[0] = EqBand { on: true, kind: BandKind::LowCut, freq: 100.0, slope: 48, q: 0.707, ..Default::default() };
        p.bands[7] = EqBand { on: true, kind: BandKind::HighCut, freq: 8000.0, slope: 12, q: 0.707, ..Default::default() };
        for hz in [40.0f32, 100.0, 300.0, 1000.0, 4000.0, 12000.0] {
            let measured = tone_gain_db(&p, hz, 0.3);
            let drawn = response_db(&p, 48000.0, hz);
            assert!((measured - drawn).abs() < 0.3, "{hz} Hz: measured {measured:.2}, curve {drawn:.2}");
        }
        assert!((response_db(&p, 48000.0, 1000.0) - 6.0).abs() < 0.2);
        // 48 dB/oct: one octave below the cut is ~48 dB down (Butterworth: -3 dB at the corner).
        assert!(response_db(&p, 48000.0, 50.0) < -44.0);
    }

    #[test]
    fn dynamic_band_cuts_only_when_loud() {
        let mut p = EmberEqParams::default();
        p.bands[4] = EqBand { on: true, kind: BandKind::Bell, freq: 3000.0, gain: -9.0, q: 2.0, dynamic: true, threshold: -20.0, ..Default::default() };
        let quiet = tone_gain_db(&p, 3000.0, 0.01); // -40 dBFS: below threshold
        let loud = tone_gain_db(&p, 3000.0, 0.5); // -6 dBFS: well above
        assert!(quiet > -0.5, "quiet untouched: {quiet:.2}");
        assert!(loud < -8.0, "loud cut: {loud:.2}");
        // Other frequencies never touched by a dynamic bell.
        assert!(tone_gain_db(&p, 300.0, 0.5).abs() < 0.3);
    }

    #[test]
    fn analyzer_sees_a_tone_at_the_right_place_and_level() {
        let sr = 48000.0;
        let mut e = EmberEq::new(sr);
        let tap = e.tap();
        let x: Vec<f32> = (0..48000).map(|i| 0.5 * (i as f32 * 1000.0 / sr * std::f32::consts::TAU).sin()).collect();
        let (mut l, mut r) = (x.clone(), x.clone());
        e.process(&EmberEqParams::default(), &mut l, &mut r);
        assert!(tap.updates.load(Ordering::Relaxed) > 10);
        let s = tap.read();
        let (peak_bin, peak_db) = s.iter().enumerate().fold((0, -200.0f32), |a, (i, v)| if *v > a.1 { (i, *v) } else { a });
        let f = SpectrumTap::freq(peak_bin);
        assert!((f / 1000.0).log2().abs() < 0.1, "peak at {f} Hz");
        assert!((peak_db - (-6.0)).abs() < 1.5, "level {peak_db:.1} dBFS (sine at -6 dBFS)");
        assert!(s[5] < -60.0, "nothing at 30 Hz: {}", s[5]);
    }
}
