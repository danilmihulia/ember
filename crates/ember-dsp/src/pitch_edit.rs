//! Offline pitch editing of recorded audio ("Ember Pitch").
//!
//! 1. `analyze`: pitch curve (YIN every 10 ms on a low-passed, decimated mono
//!    copy, median-smoothed) plus level per frame.
//! 2. `segment`: voiced runs split into notes where the pitch settles on a new value.
//! 3. `render`: time-preserving PSOLA driven by the known curve. Each note can be
//!    moved (`shift`, semitones) and straightened (`flatten`: 1 = pitch held at the
//!    note's centre, removing drift and vibrato). Grains are normalised by the
//!    summed window, so the level stays exact even where the period changes.

use crate::filter::{Biquad, BiquadKind};
use crate::pitch::{hz_to_midi, Yin};
use crate::sample::SampleData;

pub const HOP_SECS: f64 = 0.01;

#[derive(Clone, Debug, Default)]
pub struct PitchCurve {
    /// Fractional MIDI note per 10 ms frame, 0 = unvoiced.
    pub midi: Vec<f32>,
    /// RMS per frame.
    pub level: Vec<f32>,
}

impl PitchCurve {
    pub fn frame_at(&self, secs: f64) -> usize {
        ((secs / HOP_SECS).max(0.0) as usize).min(self.midi.len().saturating_sub(1))
    }

    /// Interpolated pitch at `secs` (0 = unvoiced).
    pub fn midi_at(&self, secs: f64) -> f32 {
        if self.midi.is_empty() {
            return 0.0;
        }
        let x = (secs / HOP_SECS).max(0.0);
        let i = (x as usize).min(self.midi.len() - 1);
        let j = (i + 1).min(self.midi.len() - 1);
        let (a, b) = (self.midi[i], self.midi[j]);
        if a == 0.0 || b == 0.0 {
            return if (x - i as f64) < 0.5 { a } else { b };
        }
        a + (b - a) * (x - i as f64) as f32
    }
}

/// A detected / edited note. Times are seconds into the source file.
#[derive(Clone, Copy, Debug, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct PitchNote {
    pub start: f64,
    pub end: f64,
    /// Detected centre pitch (MIDI, fractional).
    pub center: f32,
    /// Semitones to move the note.
    pub shift: f32,
    /// 0..1: straighten drift/vibrato towards the centre.
    pub flatten: f32,
}

impl PitchNote {
    pub fn is_edited(&self) -> bool {
        self.shift.abs() > 1e-4 || self.flatten > 1e-4
    }
}

pub fn analyze(src: &SampleData) -> PitchCurve {
    let sr = src.sample_rate;
    let ch = src.channels.max(1);
    let dec = ((sr / 24000.0).round() as usize).max(1);
    let dsr = sr / dec as f32;
    let mut lp = Biquad::default();
    lp.set(BiquadKind::LowPass, sr, 1200.0, 0.707, 0.0);
    let mono: Vec<f32> = src
        .data
        .chunks(ch)
        .map(|f| lp.process(f.iter().sum::<f32>() / ch as f32))
        .step_by(dec)
        .collect();
    let mut yin = Yin::new(dsr, 70.0, 1000.0);
    let need = yin.needed();
    let hop = (HOP_SECS * dsr as f64) as usize;
    let frames = mono.len() / hop + 1;
    let mut midi = Vec::with_capacity(frames);
    let mut level = Vec::with_capacity(frames);
    for f in 0..frames {
        // Window centred on the frame time.
        let centre = f * hop;
        let end = (centre + need / 2).min(mono.len());
        let start = end.saturating_sub(need);
        let w = &mono[start..end];
        let rms = (w.iter().map(|x| x * x).sum::<f32>() / w.len().max(1) as f32).sqrt();
        level.push(rms);
        let est = if w.len() == need { yin.estimate(w) } else { crate::pitch::PitchEstimate { period: 0.0, aperiodicity: 1.0 } };
        let voiced = est.period > 0.0 && est.aperiodicity < 0.25 && rms > 2e-3;
        midi.push(if voiced { hz_to_midi(dsr / est.period) } else { 0.0 });
    }
    // Median of 5 removes single-frame octave slips.
    let raw = midi.clone();
    for i in 0..raw.len() {
        if raw[i] == 0.0 {
            continue;
        }
        let mut w: Vec<f32> = raw[i.saturating_sub(2)..(i + 3).min(raw.len())].iter().copied().filter(|v| *v > 0.0).collect();
        w.sort_by(|a, b| a.total_cmp(b));
        midi[i] = w[w.len() / 2];
    }
    PitchCurve { midi, level }
}

/// Split voiced runs into notes.
pub fn segment(curve: &PitchCurve) -> Vec<PitchNote> {
    let mut notes = vec![];
    let n = curve.midi.len();
    let mut i = 0;
    while i < n {
        if curve.midi[i] == 0.0 {
            i += 1;
            continue;
        }
        let run_start = i;
        while i < n && curve.midi[i] > 0.0 {
            i += 1;
        }
        let run = &curve.midi[run_start..i];
        // Split where the pitch moves > 0.8 st from the current note's median for 4+ frames.
        let mut cut = vec![0usize];
        let mut seg_start = 0;
        let mut k = 0;
        while k < run.len() {
            let med = median(&run[seg_start..=k]);
            let mut away = 0;
            while k + away < run.len() && (run[k + away] - med).abs() > 0.8 {
                away += 1;
                if away >= 4 {
                    break;
                }
            }
            if away >= 4 && k - seg_start >= 6 {
                cut.push(k);
                seg_start = k;
            }
            k += away.max(1);
        }
        cut.push(run.len());
        for w in cut.windows(2) {
            let (a, b) = (w[0], w[1]);
            if b - a < 6 {
                continue; // < 60 ms: glides/ornaments stay with the neighbours
            }
            notes.push(PitchNote {
                start: (run_start + a) as f64 * HOP_SECS,
                end: (run_start + b) as f64 * HOP_SECS,
                center: median(&run[a..b]),
                shift: 0.0,
                flatten: 0.0,
            });
        }
    }
    notes
}

fn median(x: &[f32]) -> f32 {
    let mut v = x.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

/// Semitone offset to apply at `secs`, with 15 ms ramps at note edges.
fn offset_at(curve: &PitchCurve, notes: &[PitchNote], secs: f64) -> f32 {
    const RAMP: f64 = 0.015;
    for n in notes {
        if secs < n.start - RAMP || secs > n.end + RAMP {
            continue;
        }
        let edge = ((secs - (n.start - RAMP)) / RAMP).min(((n.end + RAMP) - secs) / RAMP).clamp(0.0, 1.0) as f32;
        let m = curve.midi_at(secs);
        let flat = if m > 0.0 { n.flatten.clamp(0.0, 1.0) * (n.center - m) } else { 0.0 };
        return (n.shift + flat) * edge;
    }
    0.0
}

/// Re-synthesise `src` with the note edits. Same length and sample rate.
pub fn render(src: &SampleData, curve: &PitchCurve, notes: &[PitchNote]) -> SampleData {
    let sr = src.sample_rate as f64;
    let ch = src.channels.max(1);
    let len = src.frames();
    let mut out = vec![0.0f32; len * ch];
    let mut wsum = vec![0.0f32; len];
    let default_period = sr * 0.005;
    let period_at = |pos: f64| -> f64 {
        let m = curve.midi_at(pos / sr);
        if m > 0.0 {
            sr / (440.0 * 2f64.powf((m as f64 - 69.0) / 12.0))
        } else {
            default_period
        }
    };
    let mut ana = 0.0f64; // analysis grid anchor
    let mut syn = 0.0f64;
    while syn < len as f64 {
        let p = period_at(syn).clamp(16.0, sr / 50.0);
        let ratio = 2f64.powf(offset_at(curve, notes, syn / sr) as f64 / 12.0).clamp(0.25, 4.0);
        // Nearest analysis mark (grid spaced by the local period) to the synthesis mark.
        while ana + period_at(ana) * 0.5 < syn {
            ana += period_at(ana).clamp(16.0, sr / 50.0);
        }
        let half = p.round() as isize;
        let (a, s) = (ana.round() as isize, syn.round() as isize);
        for k in -half..half {
            let (si, di) = (a + k, s + k);
            if si < 0 || di < 0 || si as usize >= len || di as usize >= len {
                continue;
            }
            let w = 0.5 + 0.5 * (std::f64::consts::PI * k as f64 / half as f64).cos();
            let w = w as f32;
            for c in 0..ch {
                out[di as usize * ch + c] += src.data[si as usize * ch + c] * w;
            }
            wsum[di as usize] += w;
        }
        syn += p / ratio;
    }
    for i in 0..len {
        let w = wsum[i];
        if w > 1e-3 {
            for c in 0..ch {
                out[i * ch + c] /= w;
            }
        } else {
            for c in 0..ch {
                out[i * ch + c] = src.data[i * ch + c];
            }
        }
    }
    SampleData { channels: src.channels, sample_rate: src.sample_rate, data: out }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vowel-like voice following `midi(t)`, 48 kHz mono.
    fn voice(secs: f32, midi: impl Fn(f32) -> f32) -> SampleData {
        let sr = 48000.0;
        let mut f1 = Biquad::default();
        let mut f2 = Biquad::default();
        f1.set(BiquadKind::Peak, sr, 700.0, 6.0, 18.0);
        f2.set(BiquadKind::Peak, sr, 1200.0, 6.0, 14.0);
        let mut ph = 0.0f32;
        let data = (0..(secs * sr) as usize)
            .map(|i| {
                let t = i as f32 / sr;
                let m = midi(t);
                if m == 0.0 {
                    return 0.0;
                }
                ph += 440.0 * 2f32.powf((m - 69.0) / 12.0) / sr;
                let pulse = if ph >= 1.0 {
                    ph -= 1.0;
                    1.0
                } else {
                    0.0
                };
                f2.process(f1.process(pulse)) * 0.3
            })
            .collect();
        SampleData::mono(sr, data)
    }

    fn mean_midi(c: &PitchCurve, a: f64, b: f64) -> f32 {
        let v: Vec<f32> = c.midi[c.frame_at(a)..c.frame_at(b)].iter().copied().filter(|m| *m > 0.0).collect();
        v.iter().sum::<f32>() / v.len().max(1) as f32
    }

    #[test]
    fn finds_the_notes_of_a_phrase() {
        // C3 for 0.8 s, E3 for 0.8 s, pause, G3 0.6 s.
        let src = voice(2.6, |t| if t < 0.8 { 48.0 } else if t < 1.6 { 52.0 } else if t < 1.9 { 0.0 } else if t < 2.5 { 55.0 } else { 0.0 });
        let c = analyze(&src);
        let notes = segment(&c);
        assert_eq!(notes.len(), 3, "{notes:?}");
        for (n, (want, start)) in notes.iter().zip([(48.0, 0.0), (52.0, 0.8), (55.0, 1.9)]) {
            assert!((n.center - want).abs() < 0.15, "{n:?}");
            assert!((n.start - start).abs() < 0.06, "{n:?}");
        }
    }

    #[test]
    fn moves_one_note_and_leaves_the_rest() {
        let src = voice(1.6, |t| if t < 0.8 { 48.0 } else { 52.0 });
        let c = analyze(&src);
        let mut notes = segment(&c);
        assert_eq!(notes.len(), 2);
        notes[0].shift = 2.0;
        let out = render(&src, &c, &notes);
        assert_eq!(out.frames(), src.frames());
        let c2 = analyze(&out);
        let m1 = mean_midi(&c2, 0.1, 0.7);
        let m2 = mean_midi(&c2, 0.9, 1.5);
        assert!((m1 - 50.0).abs() < 0.15, "first note now {m1}");
        assert!((m2 - 52.0).abs() < 0.1, "second note untouched {m2}");
        // Level kept.
        let rms = |d: &[f32]| (d.iter().map(|x| x * x).sum::<f32>() / d.len() as f32).sqrt();
        let lv = 20.0 * (rms(&out.data[4800..33600]) / rms(&src.data[4800..33600])).log10();
        assert!(lv.abs() < 1.5, "level {lv:.2} dB");
    }

    #[test]
    fn flatten_removes_vibrato() {
        // A3 with ±50 cent, 5.5 Hz vibrato.
        let src = voice(1.5, |t| 57.0 + 0.5 * (t * 5.5 * std::f32::consts::TAU).sin());
        let c = analyze(&src);
        let mut notes = segment(&c);
        assert_eq!(notes.len(), 1, "{notes:?}");
        let spread = |c: &PitchCurve| {
            let v: Vec<f32> = c.midi[20..130].iter().copied().filter(|m| *m > 0.0).collect();
            let mean = v.iter().sum::<f32>() / v.len() as f32;
            (v.iter().map(|m| (m - mean).powi(2)).sum::<f32>() / v.len() as f32).sqrt()
        };
        let before = spread(&c);
        notes[0].flatten = 1.0;
        let after = spread(&analyze(&render(&src, &c, &notes)));
        assert!(before > 0.3 && after < 0.1, "vibrato spread {before:.2} -> {after:.2} st");
    }

    #[test]
    fn no_edits_reproduces_the_input() {
        let src = voice(1.0, |t| if t < 0.5 { 50.0 } else { 0.0 });
        let c = analyze(&src);
        let out = render(&src, &c, &segment(&c));
        let err = src.data.iter().zip(&out.data).skip(2000).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(err < 0.02, "max diff {err}");
    }
}
