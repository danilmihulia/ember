//! "Ember Space": Schroeder/Moorer-style reverb (parallel lowpass-feedback
//! combs into series allpasses). The topology and tunings follow the public
//! domain "Freeverb" design by Jezar at Dreampoint; this is our own code.

use crate::filter::{Biquad, BiquadKind};
use crate::util::undenorm;

const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASSES: [usize; 4] = [556, 441, 341, 225];
const SPREAD: usize = 23;
const MAX_PREDELAY_MS: f32 = 200.0;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ReverbParams {
    /// 0..1
    pub size: f32,
    /// 0..1
    pub damping: f32,
    /// 0..1 stereo width
    pub width: f32,
    /// ms
    pub predelay: f32,
    /// Hz, high-pass on the wet signal (keeps lows clean)
    pub low_cut: f32,
    /// 0..1 wet amount
    pub mix: f32,
}

impl Default for ReverbParams {
    fn default() -> Self {
        Self { size: 0.6, damping: 0.5, width: 1.0, predelay: 15.0, low_cut: 250.0, mix: 0.25 }
    }
}

struct Comb {
    buf: Vec<f32>,
    idx: usize,
    store: f32,
}

impl Comb {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len.max(1)], idx: 0, store: 0.0 }
    }
    #[inline]
    fn process(&mut self, x: f32, feedback: f32, damp: f32) -> f32 {
        let out = self.buf[self.idx];
        self.store = undenorm(out * (1.0 - damp) + self.store * damp);
        self.buf[self.idx] = x + self.store * feedback;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }
}

struct Allpass {
    buf: Vec<f32>,
    idx: usize,
}

impl Allpass {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len.max(1)], idx: 0 }
    }
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let b = self.buf[self.idx];
        let out = b - x;
        self.buf[self.idx] = undenorm(x + b * 0.5);
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }
}

pub struct Reverb {
    sr: f32,
    combs: [Vec<Comb>; 2],
    allpasses: [Vec<Allpass>; 2],
    pre: Vec<f32>,
    pre_idx: usize,
    hp: [Biquad; 2],
    last_low_cut: f32,
}

impl Reverb {
    pub fn new(sr: f32) -> Self {
        let scale = sr / 44100.0;
        let s = |n: usize| ((n as f32) * scale) as usize;
        let mk = |off: usize| -> (Vec<Comb>, Vec<Allpass>) {
            (
                COMBS.iter().map(|&n| Comb::new(s(n + off))).collect(),
                ALLPASSES.iter().map(|&n| Allpass::new(s(n + off))).collect(),
            )
        };
        let (cl, al) = mk(0);
        let (cr, ar) = mk(SPREAD);
        Self {
            sr,
            combs: [cl, cr],
            allpasses: [al, ar],
            pre: vec![0.0; (MAX_PREDELAY_MS * 0.001 * sr) as usize + 1],
            pre_idx: 0,
            hp: [Biquad::new(); 2],
            last_low_cut: -1.0,
        }
    }

    pub fn process(&mut self, p: &ReverbParams, l: &mut [f32], r: &mut [f32]) {
        if p.low_cut != self.last_low_cut {
            for h in self.hp.iter_mut() {
                h.set(BiquadKind::HighPass, self.sr, p.low_cut, 0.707, 0.0);
            }
            self.last_low_cut = p.low_cut;
        }
        let feedback = 0.7 + p.size.clamp(0.0, 1.0) * 0.28;
        let damp = p.damping.clamp(0.0, 1.0) * 0.4;
        let width = p.width.clamp(0.0, 1.0);
        let wet = p.mix.clamp(0.0, 1.0);
        let dry = 1.0 - wet * 0.5; // keep perceived loudness steady
        let w1 = wet * (width * 0.5 + 0.5);
        let w2 = wet * ((1.0 - width) * 0.5);
        let pre_len = self.pre.len();
        let pre_d = ((p.predelay.clamp(0.0, MAX_PREDELAY_MS) * 0.001 * self.sr) as usize).min(pre_len - 1);
        for i in 0..l.len() {
            let input = (l[i] + r[i]) * 0.015; // input gain as in the classic design
            self.pre[self.pre_idx] = input;
            let read = (self.pre_idx + pre_len - pre_d) % pre_len;
            let x = self.pre[read];
            self.pre_idx = (self.pre_idx + 1) % pre_len;
            let mut outs = [0f32; 2];
            for ch in 0..2 {
                let mut acc = 0.0;
                for c in self.combs[ch].iter_mut() {
                    acc += c.process(x, feedback, damp);
                }
                for a in self.allpasses[ch].iter_mut() {
                    acc = a.process(acc);
                }
                outs[ch] = self.hp[ch].process(acc);
            }
            let (ol, or) = (outs[0], outs[1]);
            l[i] = l[i] * dry + ol * w1 + or * w2;
            r[i] = r[i] * dry + or * w1 + ol * w2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impulse_has_tail_and_stays_finite() {
        let sr = 48000.0;
        let p = ReverbParams { mix: 1.0, predelay: 0.0, ..Default::default() };
        let mut rv = Reverb::new(sr);
        let mut l = vec![0.0; 48000];
        let mut r = vec![0.0; 48000];
        l[0] = 1.0;
        r[0] = 1.0;
        rv.process(&p, &mut l, &mut r);
        let tail: f32 = l[12000..24000].iter().map(|x| x.abs()).sum();
        assert!(tail > 0.01, "tail {tail}");
        assert!(l.iter().all(|x| x.is_finite() && x.abs() < 2.0));
    }
}
