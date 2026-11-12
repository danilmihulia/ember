//! "Ember Heat": saturation / distortion with several curves.

use crate::filter::OnePole;
use crate::util::db_to_gain;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SatMode {
    /// Smooth symmetric (tanh).
    Tape,
    /// Asymmetric, adds even harmonics.
    Tube,
    /// Hard clipper.
    Clip,
    /// Wavefolder for aggressive 808s.
    Fold,
}

impl SatMode {
    pub const ALL: [SatMode; 4] = [SatMode::Tape, SatMode::Tube, SatMode::Clip, SatMode::Fold];
    pub fn name(self) -> &'static str {
        match self {
            SatMode::Tape => "Tape",
            SatMode::Tube => "Tube",
            SatMode::Clip => "Clip",
            SatMode::Fold => "Fold",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SatParams {
    pub mode: SatMode,
    /// dB of input gain
    pub drive: f32,
    /// 0..1 post-lowpass amount (1 = darkest)
    pub tone: f32,
    pub mix: f32,
    pub output: f32,
}

impl Default for SatParams {
    fn default() -> Self {
        Self { mode: SatMode::Tape, drive: 6.0, tone: 0.2, mix: 1.0, output: -3.0 }
    }
}

pub struct Sat {
    lp: [OnePole; 2],
    dc: [(f32, f32); 2],
}

impl Default for Sat {
    fn default() -> Self {
        Self::new()
    }
}

impl Sat {
    pub fn new() -> Self {
        Self { lp: [OnePole::default(); 2], dc: [(0.0, 0.0); 2] }
    }

    #[inline]
    fn shape(mode: SatMode, x: f32) -> f32 {
        match mode {
            SatMode::Tape => x.tanh(),
            SatMode::Tube => {
                let y = if x >= 0.0 { x.tanh() } else { (x * 0.6).tanh() / 0.6 * 0.8 };
                y.clamp(-1.5, 1.5)
            }
            SatMode::Clip => x.clamp(-1.0, 1.0),
            SatMode::Fold => (x * std::f32::consts::FRAC_PI_2).sin(),
        }
    }

    pub fn process(&mut self, p: &SatParams, l: &mut [f32], r: &mut [f32]) {
        let drive = db_to_gain(p.drive);
        let out = db_to_gain(p.output);
        let mix = p.mix.clamp(0.0, 1.0);
        let coef = p.tone.clamp(0.0, 0.98);
        for (ch, buf) in [l, r].into_iter().enumerate() {
            for x in buf.iter_mut() {
                let dry = *x;
                let mut y = Self::shape(p.mode, dry * drive);
                y = self.lp[ch].process(y, coef);
                // DC blocker (asymmetric curves create offset).
                let (px, py) = self.dc[ch];
                let d = y - px + 0.995 * py;
                self.dc[ch] = (y, d);
                *x = dry * (1.0 - mix) + d * out * mix;
            }
        }
    }
}
