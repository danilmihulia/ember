//! Band-limited oscillators using PolyBLEP (polynomial band-limited step),
//! a widely published public technique for alias reduction.

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Wave {
    Sine,
    Triangle,
    Saw,
    Square,
}

impl Wave {
    pub const ALL: [Wave; 4] = [Wave::Sine, Wave::Triangle, Wave::Saw, Wave::Square];
    pub fn name(self) -> &'static str {
        match self {
            Wave::Sine => "Sine",
            Wave::Triangle => "Triangle",
            Wave::Saw => "Saw",
            Wave::Square => "Square",
        }
    }
}

#[inline]
fn poly_blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let t = t / dt;
        t + t - t * t - 1.0
    } else if t > 1.0 - dt {
        let t = (t - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Osc {
    pub phase: f32,
    tri_state: f32,
}

impl Osc {
    pub fn with_phase(phase: f32) -> Self {
        Self { phase: phase.fract(), tri_state: 0.0 }
    }

    /// `dt` = frequency / sample_rate.
    #[inline]
    pub fn next(&mut self, wave: Wave, dt: f32) -> f32 {
        let dt = dt.clamp(0.0, 0.49);
        let t = self.phase;
        let out = match wave {
            Wave::Sine => (t * crate::util::TAU).sin(),
            Wave::Saw => 2.0 * t - 1.0 - poly_blep(t, dt),
            Wave::Square => {
                let mut v = if t < 0.5 { 1.0 } else { -1.0 };
                v += poly_blep(t, dt);
                v -= poly_blep((t + 0.5).fract(), dt);
                v
            }
            Wave::Triangle => {
                // Integrated band-limited square.
                let mut sq = if t < 0.5 { 1.0 } else { -1.0 };
                sq += poly_blep(t, dt);
                sq -= poly_blep((t + 0.5).fract(), dt);
                self.tri_state = dt * 4.0 * sq + (1.0 - dt * 0.5) * self.tri_state;
                self.tri_state
            }
        };
        self.phase += dt;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        out
    }
}
