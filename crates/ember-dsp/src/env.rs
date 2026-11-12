//! Envelopes.

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AdsrParams {
    /// milliseconds
    pub attack: f32,
    /// milliseconds
    pub decay: f32,
    /// 0..1
    pub sustain: f32,
    /// milliseconds
    pub release: f32,
}

impl Default for AdsrParams {
    fn default() -> Self {
        Self { attack: 2.0, decay: 200.0, sustain: 0.7, release: 150.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

/// ADSR with linear attack and exponential decay/release
/// (exponential segments reach ~-80 dB at the stated time).
#[derive(Clone, Copy, Debug)]
pub struct Adsr {
    stage: Stage,
    level: f32,
}

impl Default for Adsr {
    fn default() -> Self {
        Self { stage: Stage::Idle, level: 0.0 }
    }
}

const EXP_TARGET: f32 = 9.21; // ln(10000) -> -80 dB

impl Adsr {
    pub fn gate_on(&mut self) {
        self.stage = Stage::Attack;
    }

    pub fn gate_off(&mut self) {
        if self.stage != Stage::Idle {
            self.stage = Stage::Release;
        }
    }

    pub fn is_active(&self) -> bool {
        self.stage != Stage::Idle
    }

    pub fn is_released(&self) -> bool {
        matches!(self.stage, Stage::Release | Stage::Idle)
    }

    pub fn level(&self) -> f32 {
        self.level
    }

    pub fn kill(&mut self) {
        self.stage = Stage::Idle;
        self.level = 0.0;
    }

    #[inline]
    pub fn next(&mut self, p: &AdsrParams, sr: f32) -> f32 {
        match self.stage {
            Stage::Idle => {}
            Stage::Attack => {
                let step = 1.0 / (p.attack.max(0.05) * 0.001 * sr);
                self.level += step;
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                let c = (-EXP_TARGET / (p.decay.max(1.0) * 0.001 * sr)).exp();
                let s = p.sustain.clamp(0.0, 1.0);
                self.level = s + (self.level - s) * c;
                if self.level - s < 1e-4 {
                    self.level = s;
                    self.stage = Stage::Sustain;
                }
            }
            Stage::Sustain => {
                self.level = p.sustain.clamp(0.0, 1.0);
                if self.level <= 0.0 {
                    self.stage = Stage::Idle;
                }
            }
            Stage::Release => {
                let c = (-EXP_TARGET / (p.release.max(1.0) * 0.001 * sr)).exp();
                self.level *= c;
                if self.level < 1e-4 {
                    self.level = 0.0;
                    self.stage = Stage::Idle;
                }
            }
        }
        self.level
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adsr_cycle() {
        let sr = 48000.0;
        let p = AdsrParams { attack: 10.0, decay: 50.0, sustain: 0.5, release: 50.0 };
        let mut e = Adsr::default();
        e.gate_on();
        for _ in 0..480 {
            e.next(&p, sr);
        }
        assert!(e.level() > 0.95);
        for _ in 0..4800 {
            e.next(&p, sr);
        }
        assert!((e.level() - 0.5).abs() < 0.01);
        e.gate_off();
        for _ in 0..4800 {
            e.next(&p, sr);
        }
        assert!(!e.is_active());
    }
}
