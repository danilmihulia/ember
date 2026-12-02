//! "Ember Tune": real-time pitch correction for vocals.
//!
//! Detection: YIN on a low-passed, decimated mono copy (see `pitch.rs`).
//! Correction: the nearest note of the chosen key/scale, approached at the
//! "retune speed" (0 ms = hard, robotic; 50–200 ms = natural).
//! Shifting: pitch-synchronous overlap-add (TD-PSOLA, Moulines & Charpentier
//! 1990): two-period Hann grains taken every input period and laid down every
//! period / ratio. Grains keep the spectral envelope, so formants stay put
//! (no "chipmunk"). Unvoiced sound (breaths, "s", "t") passes through dry.

use crate::filter::{Biquad, BiquadKind};
use crate::pitch::{hz_to_midi, Yin};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Scale {
    #[default]
    Chromatic,
    Major,
    Minor,
    HarmonicMinor,
    MinorPentatonic,
    MajorPentatonic,
    Blues,
}

impl Scale {
    pub const ALL: [Scale; 7] = [Scale::Chromatic, Scale::Major, Scale::Minor, Scale::HarmonicMinor, Scale::MinorPentatonic, Scale::MajorPentatonic, Scale::Blues];

    pub fn name(self) -> &'static str {
        match self {
            Scale::Chromatic => "Chromatic",
            Scale::Major => "Major",
            Scale::Minor => "Minor",
            Scale::HarmonicMinor => "Harmonic minor",
            Scale::MinorPentatonic => "Minor pentatonic",
            Scale::MajorPentatonic => "Major pentatonic",
            Scale::Blues => "Blues",
        }
    }

    /// Semitones above the key that belong to the scale.
    pub fn steps(self) -> &'static [u8] {
        match self {
            Scale::Chromatic => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
            Scale::Major => &[0, 2, 4, 5, 7, 9, 11],
            Scale::Minor => &[0, 2, 3, 5, 7, 8, 10],
            Scale::HarmonicMinor => &[0, 2, 3, 5, 7, 8, 11],
            Scale::MinorPentatonic => &[0, 3, 5, 7, 10],
            Scale::MajorPentatonic => &[0, 2, 4, 7, 9],
            Scale::Blues => &[0, 3, 5, 6, 7, 10],
        }
    }
}

pub const KEY_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TuneParams {
    /// 0 = C … 11 = B
    pub key: u8,
    pub scale: Scale,
    /// ms to reach the target note (0 = instant / robotic).
    pub speed: f32,
    /// 0..1 how much of the correction is applied.
    pub amount: f32,
    /// Lets long notes drift naturally: extra smoothing on sustained notes (0..1).
    pub humanize: f32,
    /// 0..1 dry/wet.
    pub mix: f32,
}

impl Default for TuneParams {
    fn default() -> Self {
        Self { key: 0, scale: Scale::Chromatic, speed: 20.0, amount: 1.0, humanize: 0.0, mix: 1.0 }
    }
}

/// Snap a fractional MIDI note to the nearest scale note. `current` = the
/// note held so far: it is kept until another note is clearly closer
/// (hysteresis, so a wobbly voice does not flip between two notes).
pub fn target_note(midi: f32, key: u8, scale: Scale, current: Option<i32>) -> i32 {
    let steps = scale.steps();
    let in_scale = |n: i32| steps.contains(&(((n - key as i32).rem_euclid(12)) as u8));
    let base = midi.round() as i32;
    let mut best = base;
    let mut best_d = f32::MAX;
    for n in base - 6..=base + 6 {
        if in_scale(n) {
            let d = (n as f32 - midi).abs();
            if d < best_d {
                best_d = d;
                best = n;
            }
        }
    }
    if let Some(c) = current {
        if in_scale(c) && (c as f32 - midi).abs() < best_d + 0.15 {
            return c;
        }
    }
    best
}

const MIN_HZ: f32 = 70.0;
const MAX_HZ: f32 = 1000.0;
const HOP: usize = 128;
const BUF: usize = 1 << 14;
const MASK: usize = BUF - 1;

pub struct Tune {
    sr: f32,
    dec: usize,
    lp: Biquad,
    yin: Yin,
    /// Decimated mono history for detection (linear, newest at the end).
    det: Vec<f32>,
    det_len: usize,
    in_l: Vec<f32>,
    in_r: Vec<f32>,
    acc_l: Vec<f32>,
    acc_r: Vec<f32>,
    /// Samples written so far (absolute input time).
    n: usize,
    latency: usize,
    /// Current input period (samples), 0 = unvoiced.
    period: f32,
    /// Pitch ratio applied (smoothed), and correction in semitones.
    corr: f32,
    note: Option<i32>,
    /// How long the current note has been held (s), for humanize.
    held: f32,
    ana_mark: f64,
    syn_mark: f64,
    voiced: f32,
    /// Last detected pitch in Hz (0 = none) and target, for the UI.
    pub detected_hz: f32,
    pub target_midi: f32,
}

impl Tune {
    pub fn new(sr: f32) -> Self {
        let dec = ((sr / 24000.0).round() as usize).max(1);
        let dsr = sr / dec as f32;
        let yin = Yin::new(dsr, MIN_HZ, MAX_HZ);
        let det_cap = yin.needed() * 2;
        let mut lp = Biquad::default();
        lp.set(BiquadKind::LowPass, sr, 1200.0, 0.707, 0.0);
        // Room for one longest grain (two periods) plus a hop.
        let latency = (2.0 * sr / MIN_HZ) as usize / 2 + HOP + 64;
        Self {
            sr,
            dec,
            lp,
            yin,
            det: vec![0.0; det_cap],
            det_len: 0,
            in_l: vec![0.0; BUF],
            in_r: vec![0.0; BUF],
            acc_l: vec![0.0; BUF],
            acc_r: vec![0.0; BUF],
            n: 0,
            latency: latency.min(BUF / 4),
            period: 0.0,
            corr: 0.0,
            note: None,
            held: 0.0,
            ana_mark: 0.0,
            syn_mark: 0.0,
            voiced: 0.0,
            detected_hz: 0.0,
            target_midi: 0.0,
        }
    }

    /// Delay added by the effect, in samples.
    pub fn latency(&self) -> usize {
        self.latency
    }

    fn analyse(&mut self, p: &TuneParams) {
        let need = self.yin.needed();
        if self.det_len < need {
            return;
        }
        let est = self.yin.estimate(&self.det[self.det_len - need..self.det_len]);
        // Energy gate: very quiet = not a note.
        let rms = (self.det[self.det_len - need..self.det_len].iter().map(|x| x * x).sum::<f32>() / need as f32).sqrt();
        let voiced = est.period > 0.0 && est.aperiodicity < 0.25 && rms > 1e-3;
        let hop_s = HOP as f32 / self.sr;
        if !voiced {
            self.period = 0.0;
            self.detected_hz = 0.0;
            self.note = None;
            self.held = 0.0;
            return;
        }
        let period = est.period * self.dec as f32;
        let hz = self.sr / period;
        let midi = hz_to_midi(hz);
        let target = target_note(midi, p.key % 12, p.scale, self.note);
        if Some(target) != self.note {
            self.held = 0.0;
        }
        self.note = Some(target);
        self.held += hop_s;
        let want = (target as f32 - midi) * p.amount.clamp(0.0, 1.0);
        // Retune speed (+ humanize: sustained notes relax towards natural pitch).
        let mut ms = p.speed.max(0.0);
        if p.humanize > 0.0 && self.held > 0.25 {
            ms += p.humanize * 300.0 * ((self.held - 0.25) / 0.5).min(1.0);
        }
        let coef = if ms <= 0.0 { 1.0 } else { 1.0 - (-hop_s * 1000.0 / ms).exp() };
        if self.period == 0.0 {
            self.corr = if ms <= 0.0 { want } else { self.corr * 0.0 + want * coef };
        } else {
            self.corr += (want - self.corr) * coef;
        }
        self.period = period;
        self.detected_hz = hz;
        self.target_midi = target as f32;
    }

    fn grain(&mut self, center_out: usize, center_in: usize, half: usize, gain: f32) {
        let len = 2 * half;
        let inv = 1.0 / len as f32;
        for k in 0..len {
            let w = 0.5 - 0.5 * (std::f32::consts::TAU * k as f32 * inv).cos();
            let src = (center_in + k).wrapping_sub(half) & MASK;
            let dst = (center_out + k).wrapping_sub(half) & MASK;
            self.acc_l[dst] += self.in_l[src] * w * gain;
            self.acc_r[dst] += self.in_r[src] * w * gain;
        }
    }

    pub fn process(&mut self, p: &TuneParams, l: &mut [f32], r: &mut [f32]) {
        let mix = p.mix.clamp(0.0, 1.0);
        let fade = 1.0 / (0.01 * self.sr); // 10 ms voiced/unvoiced crossfade
        for i in 0..l.len() {
            let (xl, xr) = (l[i], r[i]);
            let w = self.n & MASK;
            self.in_l[w] = xl;
            self.in_r[w] = xr;
            self.n += 1;
            // Detection path.
            let m = self.lp.process((xl + xr) * 0.5);
            if self.n % self.dec == 0 {
                if self.det_len == self.det.len() {
                    let half = self.det.len() / 2;
                    self.det.copy_within(half.., 0);
                    self.det_len = half;
                }
                self.det[self.det_len] = m;
                self.det_len += 1;
            }
            if self.n % HOP == 0 {
                self.analyse(p);
            }

            let t = (self.n - 1).saturating_sub(self.latency); // output time (input index)
            if self.period > 0.0 {
                let per = self.period as f64;
                let ratio = 2f32.powf(self.corr / 12.0).clamp(0.5, 2.0) as f64;
                let half = (per.round() as usize).max(2);
                if self.syn_mark < t as f64 || self.syn_mark > t as f64 + 4.0 * per {
                    self.syn_mark = t as f64 + per;
                }
                // Analysis marks sit on a grid one input period apart; each grain is
                // taken from the mark closest in time to where it is laid down, so
                // the sound never moves earlier or later than the dry signal.
                if (self.ana_mark - self.syn_mark).abs() > 8.0 * per {
                    self.ana_mark = self.syn_mark;
                }
                // Lay grains whose first sample is due now.
                while self.syn_mark - per <= t as f64 + 1.0 {
                    let k = ((self.syn_mark - self.ana_mark) / per).round();
                    self.ana_mark += k * per;
                    // Low voices: if that mark's grain has not fully arrived yet, use the
                    // previous one (still on the grid, so the pitch stays exact).
                    let mut am = self.ana_mark;
                    while am + half as f64 + 1.0 > self.n as f64 && am > per {
                        am -= per;
                    }
                    let a = am.round().max(0.0) as usize;
                    self.grain(self.syn_mark.round() as usize, a, half, (1.0 / ratio) as f32);
                    self.syn_mark += per / ratio;
                }
                self.voiced = (self.voiced + fade).min(1.0);
            } else {
                self.voiced = (self.voiced - fade).max(0.0);
            }
            let o = t & MASK;
            let (wl, wr) = (self.acc_l[o], self.acc_r[o]);
            self.acc_l[o] = 0.0;
            self.acc_r[o] = 0.0;
            let (dl, dr) = (self.in_l[o], self.in_r[o]);
            let v = self.voiced * mix;
            l[i] = wl * v + dl * (1.0 - v);
            r[i] = wr * v + dr * (1.0 - v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, sr: f32, n: usize, harmonics: bool) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let ph = i as f32 * hz / sr * std::f32::consts::TAU;
                if harmonics {
                    0.5 * ph.sin() + 0.25 * (2.0 * ph).sin() + 0.12 * (3.0 * ph).sin()
                } else {
                    0.5 * ph.sin()
                }
            })
            .collect()
    }

    fn run(p: &TuneParams, input: &[f32], sr: f32) -> Vec<f32> {
        let mut t = Tune::new(sr);
        let mut l = input.to_vec();
        let mut r = input.to_vec();
        for (a, b) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            t.process(p, a, b);
        }
        assert!(l.iter().all(|x| x.is_finite()));
        l
    }

    /// Frequency by YIN on the tail of the output.
    fn freq(x: &[f32], sr: f32) -> f32 {
        // Same pre-filter as the effect: keeps formant peaks from fooling YIN.
        let mut lp = Biquad::default();
        lp.set(BiquadKind::LowPass, sr, 600.0, 0.707, 0.0);
        let mut lp2 = lp;
        let x: Vec<f32> = x.iter().map(|v| lp2.process(lp.process(*v))).collect();
        let x = &x[..];
        let mut y = Yin::new(sr, 60.0, 1200.0);
        let n = y.needed();
        let mut acc = 0.0;
        let mut k = 0;
        for end in (x.len() - 6 * n..x.len()).step_by(n) {
            let e = y.estimate(&x[end - n..end]);
            if e.period > 0.0 {
                acc += sr / e.period;
                k += 1;
            }
        }
        acc / k.max(1) as f32
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn scales_and_hysteresis() {
        assert_eq!(target_note(60.4, 0, Scale::Chromatic, None), 60);
        assert_eq!(target_note(61.4, 0, Scale::Major, None), 62); // C# -> D in C major
        assert_eq!(target_note(61.6, 9, Scale::Minor, None), 62); // A minor: C#->D
        // Hysteresis: hovering just past the midpoint keeps the held note.
        assert_eq!(target_note(60.55, 0, Scale::Chromatic, Some(60)), 60);
        assert_eq!(target_note(60.8, 0, Scale::Chromatic, Some(60)), 61);
    }

    #[test]
    fn pulls_a_sharp_note_into_tune() {
        let sr = 48000.0;
        for (hz, want) in [(450.0f32, 440.0f32), (213.0, 207.65), (127.0, 123.47)] {
            let out = run(&TuneParams { speed: 0.0, ..Default::default() }, &tone(hz, sr, 48000, true), sr);
            let got = freq(&out, sr);
            assert!((got - want).abs() / want < 0.004, "{hz} Hz should become {want}, got {got}");
            let level = rms(&out[24000..]) / rms(&tone(hz, sr, 24000, true));
            assert!((0.8..1.25).contains(&level), "level kept: {level}");
        }
    }

    #[test]
    fn in_tune_and_amount_zero_leave_pitch_alone() {
        let sr = 48000.0;
        let out = run(&TuneParams::default(), &tone(440.0, sr, 48000, false), sr);
        assert!((freq(&out, sr) - 440.0).abs() < 1.0);
        let out = run(&TuneParams { amount: 0.0, ..Default::default() }, &tone(450.0, sr, 48000, true), sr);
        assert!((freq(&out, sr) - 450.0).abs() < 1.5);
    }

    #[test]
    fn key_and_scale_choose_the_note() {
        let sr = 48000.0;
        // 285 Hz sits between C#4 (277) and D4 (294): C major has no C#, so D.
        let out = run(&TuneParams { speed: 0.0, scale: Scale::Major, ..Default::default() }, &tone(285.0, sr, 48000, true), sr);
        assert!((freq(&out, sr) - 293.66).abs() < 1.5);
    }

    #[test]
    fn breath_noise_passes_through() {
        let sr = 48000.0;
        let mut rng = crate::util::Rng::new(3);
        let noise: Vec<f32> = (0..48000).map(|_| (rng.next_f32() * 2.0 - 1.0) * 0.2).collect();
        let out = run(&TuneParams::default(), &noise, sr);
        let t = Tune::new(sr);
        let d = t.latency();
        // Delayed dry copy.
        let err: f32 = out[d + 1000..].iter().zip(&noise[1000..]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(err < 0.05, "unvoiced should be (nearly) dry, max diff {err}");
    }

    #[test]
    fn works_at_other_sample_rates() {
        for sr in [44100.0f32, 96000.0] {
            let out = run(&TuneParams { speed: 0.0, ..Default::default() }, &tone(450.0, sr, sr as usize, true), sr);
            let got = freq(&out, sr);
            assert!((got - 440.0).abs() < 2.0, "{sr}: {got}");
        }
    }

    /// Glottal-pulse-like source through two vocal formants (700 Hz, 1200 Hz).
    fn vowel(f0: &dyn Fn(usize) -> f32, sr: f32, n: usize) -> Vec<f32> {
        let mut f1 = Biquad::default();
        let mut f2 = Biquad::default();
        f1.set(BiquadKind::Peak, sr, 700.0, 6.0, 18.0);
        f2.set(BiquadKind::Peak, sr, 1200.0, 6.0, 14.0);
        let mut ph = 0.0f32;
        (0..n)
            .map(|i| {
                ph += f0(i) / sr;
                let pulse = if ph >= 1.0 {
                    ph -= 1.0;
                    1.0
                } else {
                    0.0
                };
                f2.process(f1.process(pulse)) * 0.3
            })
            .collect()
    }

    fn centroid(x: &[f32], sr: f32) -> f32 {
        let n = 4096.min(x.len());
        let x = &x[x.len() - n..];
        let (mut num, mut den) = (0.0f64, 0.0f64);
        for k in 1..(4000.0 * n as f32 / sr) as usize {
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (j, v) in x.iter().enumerate() {
                let w = 0.5 - 0.5 * (std::f64::consts::TAU * j as f64 / n as f64).cos();
                let a = std::f64::consts::TAU * k as f64 * j as f64 / n as f64;
                re += *v as f64 * w * a.cos();
                im -= *v as f64 * w * a.sin();
            }
            let mag = (re * re + im * im).sqrt();
            num += mag * k as f64 * sr as f64 / n as f64;
            den += mag;
        }
        (num / den) as f32
    }

    #[test]
    fn formants_stay_put_when_shifting() {
        let sr = 48000.0;
        // C#4 + 50 cents in C minor pentatonic -> pulled 1.5 semitones down to C4.
        let hz = 440.0 * 2f32.powf((61.5 - 69.0) / 12.0) * 0.5; // one octave lower: male voice
        let input = vowel(&|_| hz, sr, 48000);
        let out = run(&TuneParams { speed: 0.0, scale: Scale::MinorPentatonic, ..Default::default() }, &input, sr);
        let (ci, co) = (centroid(&input, sr), centroid(&out, sr));
        let shift = (freq(&out, sr) / hz).log2() * 12.0;
        assert!((shift + 1.5).abs() < 0.1, "pitch moved {shift} st");
        // A resampling shifter would move the formants by the same 9%; PSOLA keeps them.
        assert!((co / ci - 1.0).abs() < 0.03, "formant centroid {ci} -> {co}");
    }

    #[test]
    fn vibrato_is_click_free() {
        let sr = 48000.0;
        // 220 Hz with 5.5 Hz, ±40 cent vibrato.
        let f = |i: usize| 220.0 * 2f32.powf(0.4 / 12.0 * (i as f32 / sr * 5.5 * std::f32::consts::TAU).sin());
        let input = vowel(&f, sr, 96000);
        let out = run(&TuneParams { speed: 0.0, ..Default::default() }, &input, sr);
        let max_step = |x: &[f32]| x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        let (si, so) = (max_step(&input[4800..]), max_step(&out[4800..]));
        assert!(so < si * 1.6, "no clicks: input max step {si}, output {so}");
        let (ri, ro) = (rms(&input[24000..]), rms(&out[24000..]));
        assert!((ro / ri - 1.0).abs() < 0.25, "level steady {ri} -> {ro}");
    }

    #[test]
    fn cheap_enough_for_realtime() {
        let sr = 48000.0;
        let input = vowel(&|_| 180.0, sr, 48000 * 5);
        let t0 = std::time::Instant::now();
        run(&TuneParams::default(), &input, sr);
        let secs = t0.elapsed().as_secs_f32();
        // 5 s of stereo audio; generous bound for debug-ish test builds.
        assert!(secs < 1.0, "5 s took {secs:.3} s");
        println!("Ember Tune: 5 s in {:.1} ms ({:.0}x realtime)", secs * 1000.0, 5.0 / secs);
    }

    #[test]
    fn sharp_onset_after_silence_is_not_moved() {
        // Silence, then a voice starting at sample 24000: output must start exactly
        // `latency` later — never earlier (regression: grains were taken from too-new input).
        let sr = 48000.0;
        for hz in [110.0f32, 180.0, 330.0] {
            let mut x = vec![0.0f32; 24000];
            x.extend(vowel(&|_| hz, sr, 24000));
            let mut t = Tune::new(sr);
            let d = t.latency();
            let mut l = x.clone();
            let mut r = x.clone();
            for (a, b) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
                t.process(&TuneParams { speed: 0.0, ..Default::default() }, a, b);
            }
            let first_in = x.iter().position(|v| v.abs() > 0.01).unwrap();
            let first_out = l.iter().position(|v| v.abs() > 0.01).unwrap();
            assert!(first_out + 2 >= first_in + d, "{hz} Hz: output starts {} samples early", (first_in + d) as i64 - first_out as i64);
            assert!(first_out <= first_in + d + 64, "{hz} Hz: output starts late by {}", first_out as i64 - (first_in + d) as i64);
        }
    }
}
