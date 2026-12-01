//! Warp: offline time-stretch (change length, keep pitch), pitch-shift (change
//! pitch, keep length) and tempo detection for audio clips.
//!
//! Two textbook stretch methods:
//! * **Tonal**: phase vocoder with identity phase locking (Laroche & Dolson, 1999)
//!   and phase reset on transients. Stereo keeps its image: the phase rotation
//!   is computed once on the sum and applied to both channels.
//! * **Beats**: the audio is cut at its onsets and every slice is played at the
//!   original speed from its new (stretched) start — drum hits stay untouched.
//!
//! Pitch-shift = stretch by the pitch ratio, then resample back to the length
//! (windowed-sinc resampler with anti-alias cutoff).
//!
//! Tempo: onset-strength envelope (spectral flux), comb autocorrelation over
//! 60–200 BPM; snapped to a whole number of beats of the clip length when close
//! (loops are cut to bars).

use crate::fft::{Fft, C32};
use crate::sample::SampleData;
use std::f32::consts::{PI, TAU};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WarpMode {
    /// Melodies, vocals, full mixes.
    #[default]
    Tonal,
    /// Drum loops: keeps every hit sharp.
    Beats,
}

impl WarpMode {
    pub const ALL: [WarpMode; 2] = [WarpMode::Tonal, WarpMode::Beats];
    pub fn name(self) -> &'static str {
        match self {
            WarpMode::Tonal => "Tonal",
            WarpMode::Beats => "Beats",
        }
    }
}

pub const MIN_STRETCH: f64 = 0.25;
pub const MAX_STRETCH: f64 = 4.0;

fn deinterleave(src: &SampleData) -> Vec<Vec<f32>> {
    let c = src.channels.max(1);
    let n = src.frames();
    (0..c.min(2)).map(|ch| (0..n).map(|i| src.data[i * c + ch]).collect()).collect()
}

fn interleave(ch: &[Vec<f32>], sr: f32) -> SampleData {
    let n = ch[0].len();
    let c = ch.len();
    let mut data = vec![0.0; n * c];
    for (k, x) in ch.iter().enumerate() {
        for i in 0..n {
            data[i * c + k] = x[i];
        }
    }
    SampleData { channels: c, sample_rate: sr, data }
}

/// Stretch `src` to `stretch` × its length and shift it by `semitones`.
/// `stretch` > 1 = longer/slower. The result is exactly `round(len × stretch)` frames.
pub fn warp(src: &SampleData, stretch: f64, semitones: f32, mode: WarpMode) -> SampleData {
    let stretch = stretch.clamp(MIN_STRETCH, MAX_STRETCH);
    let ratio = 2f64.powf(semitones as f64 / 12.0);
    if src.frames() < 2 || ((stretch - 1.0).abs() < 1e-5 && semitones.abs() < 1e-3) {
        return src.clone();
    }
    let sr = src.sample_rate;
    let ch = deinterleave(src);
    let s = stretch * ratio;
    let mut out = if (s - 1.0).abs() < 1e-5 {
        ch
    } else {
        match mode {
            WarpMode::Tonal => stretch_tonal(&ch, sr, s),
            WarpMode::Beats => stretch_beats(&ch, sr, s),
        }
    };
    if (ratio - 1.0).abs() > 1e-6 {
        out = out.iter().map(|x| resample(x, ratio)).collect();
    }
    let want = (src.frames() as f64 * stretch).round() as usize;
    for x in out.iter_mut() {
        x.resize(want, 0.0);
    }
    interleave(&out, sr)
}

#[inline]
fn princarg(p: f32) -> f32 {
    p - TAU * (p / TAU).round()
}

fn hann(n: usize) -> Vec<f32> {
    (0..n).map(|i| 0.5 - 0.5 * (TAU * i as f32 / n as f32).cos()).collect()
}

fn frame_size(sr: f32) -> usize {
    if sr > 64000.0 {
        8192
    } else {
        4096
    }
}

/// Phase vocoder with identity phase locking and transient phase reset.
fn stretch_tonal(ch: &[Vec<f32>], sr: f32, s: f64) -> Vec<Vec<f32>> {
    let n = frame_size(sr);
    let hs = n / 4;
    let nb = n / 2 + 1;
    let len = ch[0].len();
    let out_len = (len as f64 * s).round() as usize;
    let fft = Fft::new(n);
    let win = hann(n);
    let nc = ch.len();
    let mut out = vec![vec![0.0f32; out_len + n]; nc];
    let mut norm = vec![0.0f32; out_len + n];

    let mut spec = vec![vec![C32::default(); n]; nc];
    let mut mag = vec![0.0f32; nb];
    let mut prev_mag = vec![0.0f32; nb];
    let mut ana = vec![0.0f32; nb];
    let mut prev_ana = vec![0.0f32; nb];
    let mut syn = vec![0.0f32; nb];
    let mut prev_syn = vec![0.0f32; nb];
    let mut peaks: Vec<usize> = Vec::with_capacity(nb);
    let mut flux_avg = 0.0f32;
    let mut prev_center: i64 = 0;
    let half = (n / 2) as i64;
    let frames = (out_len + n / 2) / hs + 1;

    for m in 0..=frames {
        let syn_center = (m * hs) as i64;
        let center = (syn_center as f64 / s).round() as i64;
        let ha = (center - prev_center).max(1) as f32;
        // Analysis.
        for c in 0..nc {
            for i in 0..n {
                let idx = center - half + i as i64;
                let v = if idx >= 0 && (idx as usize) < len { ch[c][idx as usize] } else { 0.0 };
                spec[c][i] = C32 { re: v * win[i], im: 0.0 };
            }
            fft.forward(&mut spec[c]);
        }
        let mut total = 0.0f32;
        let mut flux = 0.0f32;
        for k in 0..nb {
            let mut re = 0.0;
            let mut im = 0.0;
            let mut a = 0.0;
            for c in spec.iter() {
                re += c[k].re;
                im += c[k].im;
                a += c[k].norm_sqr().sqrt();
            }
            // Phase of the sum; fall back to the first channel when L ≈ -R.
            ana[k] = if re * re + im * im > 1e-6 * a * a { im.atan2(re) } else { spec[0][k].im.atan2(spec[0][k].re) };
            mag[k] = a;
            total += a;
            flux += (a - prev_mag[k]).max(0.0);
        }
        let rel = if total > 1e-6 { flux / total } else { 0.0 };
        let transient = m == 0 || (rel > 0.35 && rel > 2.5 * flux_avg && total > 1e-3);
        flux_avg = 0.8 * flux_avg + 0.2 * rel;

        if transient {
            syn.copy_from_slice(&ana);
        } else {
            peaks.clear();
            for k in 2..nb - 2 {
                let v = mag[k];
                if v > mag[k - 1] && v >= mag[k + 1] && v > mag[k - 2] && v >= mag[k + 2] {
                    peaks.push(k);
                }
            }
            if peaks.is_empty() {
                peaks.push(1);
            }
            for &k in &peaks {
                let omega = TAU * k as f32 / n as f32;
                let dphi = princarg(ana[k] - prev_ana[k] - omega * ha);
                let inst = omega + dphi / ha;
                syn[k] = princarg(prev_syn[k] + inst * hs as f32);
            }
            // Every other bin follows its nearest peak (keeps the peak's shape intact).
            let mut pi = 0;
            for k in 0..nb {
                while pi + 1 < peaks.len() && (peaks[pi + 1] as i64 - k as i64).abs() < (peaks[pi] as i64 - k as i64).abs() {
                    pi += 1;
                }
                let p = peaks[pi];
                if k != p {
                    syn[k] = princarg(syn[p] + ana[k] - ana[p]);
                }
            }
        }
        // Synthesis: rotate every channel by the same amount.
        for c in 0..nc {
            for k in 0..nb {
                let rot = syn[k] - ana[k];
                let (sn, cs) = rot.sin_cos();
                let v = spec[c][k];
                spec[c][k] = C32 { re: v.re * cs - v.im * sn, im: v.re * sn + v.im * cs };
            }
            for k in 1..n / 2 {
                let v = spec[c][k];
                spec[c][n - k] = C32 { re: v.re, im: -v.im };
            }
            spec[c][0].im = 0.0;
            spec[c][n / 2].im = 0.0;
            fft.inverse(&mut spec[c]);
            for i in 0..n {
                let o = syn_center - half + i as i64;
                if o >= 0 && (o as usize) < out_len {
                    out[c][o as usize] += spec[c][i].re * win[i];
                    if c == 0 {
                        norm[o as usize] += win[i] * win[i];
                    }
                }
            }
        }
        std::mem::swap(&mut prev_ana, &mut ana);
        std::mem::swap(&mut prev_syn, &mut syn);
        std::mem::swap(&mut prev_mag, &mut mag);
        prev_center = center;
    }
    for c in out.iter_mut() {
        c.truncate(out_len);
        for (v, w) in c.iter_mut().zip(&norm) {
            *v /= w.max(0.1);
        }
    }
    out
}

/// Onset-strength envelope: log-magnitude spectral flux, one value per `hop`.
fn novelty(x: &[f32], hop: usize, n: usize) -> Vec<f32> {
    let fft = Fft::new(n);
    let win = hann(n);
    let nb = n / 2 + 1;
    let mut prev = vec![0.0f32; nb];
    let mut buf = vec![C32::default(); n];
    let frames = x.len() / hop + 1;
    let mut out = Vec::with_capacity(frames);
    for f in 0..frames {
        // Frame ends at f*hop + hop: it "hears" what happened up to the hop.
        let start = (f * hop + hop) as i64 - n as i64;
        for i in 0..n {
            let idx = start + i as i64;
            let v = if idx >= 0 && (idx as usize) < x.len() { x[idx as usize] } else { 0.0 };
            buf[i] = C32 { re: v * win[i], im: 0.0 };
        }
        fft.forward(&mut buf);
        let mut fl = 0.0;
        for k in 0..nb {
            let m = (1.0 + 1000.0 * buf[k].norm_sqr().sqrt()).ln();
            fl += (m - prev[k]).max(0.0);
            prev[k] = m;
        }
        out.push(fl);
    }
    out
}

fn mono(ch: &[Vec<f32>]) -> Vec<f32> {
    let k = 1.0 / ch.len() as f32;
    (0..ch[0].len()).map(|i| ch.iter().map(|c| c[i]).sum::<f32>() * k).collect()
}

/// Sample positions where hits start (attack onsets).
pub fn onsets(x: &[f32], sr: f32) -> Vec<usize> {
    onsets_with(x, sr, 0.5)
}

/// Like [`onsets`], with a sensitivity 0..1 (higher finds quieter hits).
pub fn onsets_with(x: &[f32], sr: f32, sensitivity: f32) -> Vec<usize> {
    let s = sensitivity.clamp(0.0, 1.0);
    let rel_k = 2.0 - s;
    let abs_k = 0.4 * (1.0 - s) * (1.0 - s);
    let hop = 256usize;
    let nov = novelty(x, hop, 1024);
    let min_gap = (0.05 * sr / hop as f32) as usize;
    let mut out = vec![];
    let mut last: Option<usize> = None;
    let w = 8usize;
    let max_all = nov.iter().cloned().fold(0.0f32, f32::max);
    if max_all <= 0.0 {
        return out;
    }
    let peak_all = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let quiet = 0.03 * (1.0 - s) * peak_all;
    for f in 0..nov.len().saturating_sub(1) {
        let lo = f.saturating_sub(w);
        let hi = (f + w + 1).min(nov.len());
        let mean = nov[lo..hi].iter().sum::<f32>() / (hi - lo) as f32;
        let v = nov[f];
        let before = if f == 0 { 0.0 } else { nov[f - 1] };
        let is_peak = v >= before && v > nov[f + 1] && v == nov[lo..hi].iter().cloned().fold(0.0, f32::max);
        if is_peak && v > rel_k * mean && v > abs_k * max_all && last.is_none_or(|l| f - l >= min_gap) {
            // The attack is inside [f*hop, f*hop + hop); find where the level jumps.
            let a = (f * hop).saturating_sub(hop);
            let b = ((f + 1) * hop + hop).min(x.len());
            let peak = x[a..b].iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let first = x[a..b].iter().position(|v| v.abs() > 0.2 * peak).unwrap_or(0);
            // Ignore "hits" that are only noise in a fading tail.
            if peak < quiet {
                continue;
            }
            let back = (0.002 * sr) as usize;
            out.push((a + first).saturating_sub(back));
            last = Some(f);
        }
    }
    out
}

/// Slice at onsets; each slice plays at its own speed from its stretched start.
fn stretch_beats(ch: &[Vec<f32>], sr: f32, s: f64) -> Vec<Vec<f32>> {
    let len = ch[0].len();
    let out_len = (len as f64 * s).round() as usize;
    let mut cuts = vec![0usize];
    for o in onsets(&mono(ch), sr) {
        if o > *cuts.last().unwrap() + (0.01 * sr) as usize {
            cuts.push(o);
        }
    }
    cuts.push(len);
    let fade_out = (0.008 * sr) as usize;
    let fade_in = (0.0005 * sr) as usize;
    let mut out = vec![vec![0.0f32; out_len]; ch.len()];
    for w in cuts.windows(2) {
        let (a, a2) = (w[0], w[1]);
        let b = ((a as f64 * s).round() as usize).min(out_len);
        let b2 = ((a2 as f64 * s).round() as usize).min(out_len);
        let room = b2 - b;
        let in_len = a2 - a;
        if room == 0 || in_len == 0 {
            continue;
        }
        // Slowing down leaves a gap before the next hit: keep the sound going by
        // playing the end of the slice back and forth (sustained 808s, pads), so
        // there is no hole. Speeding up cuts the slice short.
        let tail = (in_len / 2).min((0.15 * sr) as usize).max(1);
        let src_at = |i: usize| -> usize {
            if i < in_len {
                a + i
            } else {
                let m = (i - in_len) % (2 * tail);
                if m < tail {
                    a2 - 1 - m
                } else {
                    a2 - tail + (m - tail)
                }
            }
        };
        let fo = if room != in_len { fade_out.min(room / 2) } else { 0 };
        for (c, x) in ch.iter().enumerate() {
            for i in 0..room {
                let mut g = 1.0;
                if a > 0 && i < fade_in {
                    g *= i as f32 / fade_in as f32;
                }
                if fo > 0 && i + fo >= room {
                    g *= (room - i) as f32 / fo as f32;
                }
                out[c][b + i] += x[src_at(i)] * g;
            }
        }
    }
    out
}

/// Read `x` at speed `ratio` (output length = len / ratio), with anti-aliasing.
fn resample(x: &[f32], ratio: f64) -> Vec<f32> {
    let out_len = (x.len() as f64 / ratio).round() as usize;
    let fc = (1.0 / ratio).min(1.0) as f32;
    let half = (16.0 / fc).ceil() as i64;
    let mut out = Vec::with_capacity(out_len);
    for j in 0..out_len {
        let pos = j as f64 * ratio;
        let i0 = pos.floor() as i64;
        let frac = (pos - i0 as f64) as f32;
        let mut acc = 0.0;
        for k in (-half + 1)..=half {
            let idx = i0 + k;
            if idx < 0 || idx as usize >= x.len() {
                continue;
            }
            let d = k as f32 - frac;
            let t = fc * d;
            let sinc = if t.abs() < 1e-6 { 1.0 } else { (PI * t).sin() / (PI * t) };
            let w = 0.5 + 0.5 * (PI * d / half as f32).cos();
            acc += x[idx as usize] * fc * sinc * w;
        }
        out.push(acc);
    }
    out
}

/// Tempo of a loop or song, if it has a beat. Octave errors (70 vs 140) are
/// possible; the UI offers ×2 / ÷2.
pub fn detect_bpm(src: &SampleData) -> Option<f32> {
    let sr = src.sample_rate;
    let x = mono(&deinterleave(src));
    let secs = x.len() as f32 / sr;
    if secs < 1.0 {
        return None;
    }
    let hop = 512usize;
    let fr = sr / hop as f32;
    let mut nov = novelty(&x, hop, 2048);
    let mean = nov.iter().sum::<f32>() / nov.len() as f32;
    for v in nov.iter_mut() {
        *v = (*v - mean).max(0.0);
    }
    // Smooth (~±25 ms) so tempo peaks are broad enough for the scan.
    let raw = nov.clone();
    for (i, v) in nov.iter_mut().enumerate() {
        let lo = i.saturating_sub(2);
        let hi = (i + 3).min(raw.len());
        *v = raw[lo..hi].iter().sum::<f32>() / (hi - lo) as f32;
    }
    let ac = |lag: f32| -> f32 {
        let l0 = lag.floor() as usize;
        let t = lag - l0 as f32;
        let mut s = 0.0;
        for i in 0..nov.len().saturating_sub(l0 + 1) {
            s += nov[i] * (nov[i + l0] * (1.0 - t) + nov[i + l0 + 1] * t);
        }
        s / (nov.len() - l0).max(1) as f32
    };
    let energy = ac(0.0);
    if energy <= 0.0 {
        return None;
    }
    let mut best = (0.0f32, 0.0f32);
    let mut bpm = 60.0f32;
    while bpm <= 200.0 {
        let lag = 60.0 * fr / bpm;
        // Comb: a real beat repeats at 1, 2, 3 and 4 beats alike.
        let score = (1..=4).map(|k| ac(k as f32 * lag)).sum::<f32>();
        if score > best.1 {
            best = (bpm, score);
        }
        bpm += 0.25;
    }
    if best.1 < 0.2 * energy {
        return None;
    }
    // Half / double time is ambiguous; report it in the 80–170 range (×2 / ÷2 in the UI).
    let mut bpm = best.0;
    while bpm < 80.0 {
        bpm *= 2.0;
    }
    while bpm >= 170.0 {
        bpm /= 2.0;
    }
    // Loops are cut to whole beats: prefer the exact BPM that makes it so.
    let beats = (bpm * secs / 60.0).round();
    if beats >= 2.0 {
        let exact = beats * 60.0 / secs;
        if (exact - bpm).abs() / bpm < 0.04 {
            bpm = exact;
        }
    }
    Some((bpm * 100.0).round() / 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, secs: f32, sr: f32) -> Vec<f32> {
        (0..(secs * sr) as usize).map(|i| 0.5 * (TAU * hz * i as f32 / sr).sin()).collect()
    }

    /// Frequency by counting zero crossings in the middle part.
    fn freq(x: &[f32], sr: f32) -> f32 {
        let a = x.len() / 4;
        let b = 3 * x.len() / 4;
        let mut first = None;
        let mut last = 0;
        let mut count = 0;
        for i in a..b {
            if x[i - 1] < 0.0 && x[i] >= 0.0 {
                let t = i;
                if first.is_none() {
                    first = Some(t);
                } else {
                    count += 1;
                }
                last = t;
            }
        }
        count as f32 * sr / (last - first.unwrap()) as f32
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn tonal_stretch_keeps_pitch_and_level() {
        let sr = 48000.0;
        let x = sine(440.0, 2.0, sr);
        for s in [0.6, 1.5, 2.0] {
            let y = warp(&SampleData::mono(sr, x.clone()), s, 0.0, WarpMode::Tonal);
            assert_eq!(y.frames(), (x.len() as f64 * s).round() as usize);
            let f = freq(&y.data, sr);
            assert!((f - 440.0).abs() < 1.0, "stretch {s}: {f} Hz");
            let mid = &y.data[y.data.len() / 4..3 * y.data.len() / 4];
            let r = rms(mid) / rms(&x);
            assert!((r - 1.0).abs() < 0.05, "stretch {s}: level ×{r}");
        }
    }

    #[test]
    fn pitch_shift_keeps_length() {
        let sr = 44100.0;
        let x = sine(220.0, 2.0, sr);
        for (semi, mode) in [(7.0f32, WarpMode::Tonal), (-5.0, WarpMode::Tonal), (12.0, WarpMode::Tonal)] {
            let y = warp(&SampleData::mono(sr, x.clone()), 1.0, semi, mode);
            assert_eq!(y.frames(), x.len());
            let want = 220.0 * 2f32.powf(semi / 12.0);
            let f = freq(&y.data, sr);
            assert!((f - want).abs() < want * 0.005, "{semi:+} st ({mode:?}): {f} vs {want}");
        }
    }

    fn click_train(bpm: f32, beats: usize, sr: f32) -> Vec<f32> {
        let step = (60.0 / bpm * sr) as usize;
        let mut x = vec![0.0f32; step * beats];
        for b in 0..beats {
            // Short decaying noise-ish burst (a "hit").
            for i in 0..(0.03 * sr) as usize {
                let env = (-(i as f32) / (0.006 * sr)).exp();
                x[b * step + i] = env * if (i / 3) % 2 == 0 { 0.8 } else { -0.8 };
            }
        }
        x
    }

    fn hit_times(x: &[f32], sr: f32) -> Vec<f32> {
        onsets(x, sr).iter().map(|&o| o as f32 / sr).collect()
    }

    #[test]
    fn stretched_hits_land_on_the_new_grid() {
        let sr = 48000.0;
        let x = click_train(100.0, 8, sr);
        let s = 100.0 / 120.0; // 100 BPM loop played at 120
        for mode in WarpMode::ALL {
            let y = warp(&SampleData::mono(sr, x.clone()), s, 0.0, mode);
            let t = hit_times(&y.data, sr);
            assert_eq!(t.len(), 8, "{mode:?}: {t:?}");
            for (b, t) in t.iter().enumerate() {
                let want = b as f32 * 0.5;
                let tol = if mode == WarpMode::Beats { 0.003 } else { 0.015 };
                assert!((t - want).abs() < tol, "{mode:?} hit {b}: {t} vs {want}");
            }
            // Beats mode leaves the hit itself untouched.
            if mode == WarpMode::Beats {
                let step = (0.5 * sr) as usize;
                let o = onsets(&y.data, sr)[3];
                let peak_in = x[(60.0 / 100.0 * sr) as usize * 3..][..2000].iter().fold(0.0f32, |m, v| m.max(v.abs()));
                let peak_out = y.data[o..o + 2000].iter().fold(0.0f32, |m, v| m.max(v.abs()));
                assert!((peak_out - peak_in).abs() < 0.02, "{peak_out} vs {peak_in}");
                let _ = step;
            }
        }
    }

    #[test]
    fn stereo_image_is_kept() {
        let sr = 48000.0;
        let l = sine(330.0, 1.5, sr);
        let r: Vec<f32> = l.iter().map(|v| v * 0.5).collect();
        let mut data = vec![];
        for i in 0..l.len() {
            data.push(l[i]);
            data.push(r[i]);
        }
        let src = SampleData { channels: 2, sample_rate: sr, data };
        let y = warp(&src, 1.3, 2.0, WarpMode::Tonal);
        let n = y.frames();
        let (mut el, mut er, mut cross) = (0.0f64, 0.0f64, 0.0f64);
        for i in n / 4..3 * n / 4 {
            let (a, b) = (y.data[2 * i] as f64, y.data[2 * i + 1] as f64);
            el += a * a;
            er += b * b;
            cross += a * b;
        }
        let corr = cross / (el * er).sqrt();
        assert!(corr > 0.999, "L/R stay in phase: {corr}");
        assert!(((er / el).sqrt() - 0.5).abs() < 0.01, "balance {}", (er / el).sqrt());
    }

    fn drum_loop(bpm: f32, bars: usize, sr: f32) -> Vec<f32> {
        let beat = 60.0 / bpm * sr;
        let len = (beat * 4.0 * bars as f32) as usize;
        let mut x = vec![0.0f32; len];
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 9) as f32 / (1u32 << 23) as f32 * 2.0 - 1.0
        };
        for e in 0..bars * 8 {
            let at = (e as f32 * beat / 2.0) as usize;
            let kick = e % 8 == 0 || e % 8 == 5;
            let snare = e % 8 == 2 || e % 8 == 6;
            for i in 0..(0.2 * sr) as usize {
                if at + i >= len {
                    break;
                }
                let t = i as f32 / sr;
                let mut v = 0.15 * noise() * (-t / 0.02).exp(); // hat on every 8th
                if kick {
                    v += 0.8 * (TAU * (50.0 + 100.0 * (-t / 0.03).exp()) * t).sin() * (-t / 0.15).exp();
                }
                if snare {
                    v += 0.5 * noise() * (-t / 0.06).exp();
                }
                x[at + i] += v;
            }
        }
        x
    }

    #[test]
    fn detects_loop_tempo() {
        let sr = 44100.0;
        for bpm in [90.0f32, 128.0, 145.0] {
            let x = drum_loop(bpm, 4, sr);
            let got = detect_bpm(&SampleData::mono(sr, x)).expect("has a beat");
            assert!((got - bpm).abs() < 0.3, "{bpm}: got {got}");
        }
        assert_eq!(detect_bpm(&SampleData::mono(sr, vec![0.0; 44100 * 3])), None);
    }
}
