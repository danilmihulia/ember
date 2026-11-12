//! "Ember EQ": high-pass + low shelf + two peaks + high shelf.

use crate::filter::{Biquad, BiquadKind};

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct EqParams {
    pub hp_on: bool,
    pub hp_freq: f32,
    pub low_freq: f32,
    pub low_gain: f32,
    pub mid1_freq: f32,
    pub mid1_gain: f32,
    pub mid1_q: f32,
    pub mid2_freq: f32,
    pub mid2_gain: f32,
    pub mid2_q: f32,
    pub high_freq: f32,
    pub high_gain: f32,
}

impl Default for EqParams {
    fn default() -> Self {
        Self {
            hp_on: false,
            hp_freq: 30.0,
            low_freq: 100.0,
            low_gain: 0.0,
            mid1_freq: 500.0,
            mid1_gain: 0.0,
            mid1_q: 1.0,
            mid2_freq: 2500.0,
            mid2_gain: 0.0,
            mid2_q: 1.0,
            high_freq: 8000.0,
            high_gain: 0.0,
        }
    }
}

pub struct Eq {
    sr: f32,
    last: Option<EqParams>,
    // [band][channel]
    bands: [[Biquad; 2]; 5],
}

impl Eq {
    pub fn new(sr: f32) -> Self {
        Self { sr, last: None, bands: [[Biquad::new(); 2]; 5] }
    }

    fn update(&mut self, p: &EqParams) {
        if self.last.as_ref() == Some(p) {
            return;
        }
        let sr = self.sr;
        let specs = [
            (BiquadKind::HighPass, p.hp_freq, 0.707, 0.0),
            (BiquadKind::LowShelf, p.low_freq, 0.707, p.low_gain),
            (BiquadKind::Peak, p.mid1_freq, p.mid1_q, p.mid1_gain),
            (BiquadKind::Peak, p.mid2_freq, p.mid2_q, p.mid2_gain),
            (BiquadKind::HighShelf, p.high_freq, 0.707, p.high_gain),
        ];
        for (b, (kind, f, q, g)) in specs.into_iter().enumerate() {
            for ch in 0..2 {
                self.bands[b][ch].set(kind, sr, f, q, g);
            }
        }
        self.last = Some(*p);
    }

    pub fn process(&mut self, p: &EqParams, l: &mut [f32], r: &mut [f32]) {
        self.update(p);
        let active = [
            p.hp_on,
            p.low_gain.abs() > 0.01,
            p.mid1_gain.abs() > 0.01,
            p.mid2_gain.abs() > 0.01,
            p.high_gain.abs() > 0.01,
        ];
        for (b, on) in active.into_iter().enumerate() {
            if !on {
                continue;
            }
            let [fl, fr] = &mut self.bands[b];
            for x in l.iter_mut() {
                *x = fl.process(*x);
            }
            for x in r.iter_mut() {
                *x = fr.process(*x);
            }
        }
    }
}
