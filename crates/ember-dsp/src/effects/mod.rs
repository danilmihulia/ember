//! Built-in effects. Each effect processes stereo buffers in place.
//!
//! `EffectParams` is the serializable description stored in a project;
//! `EffectRt` is the runtime state (buffers, filter memory) built from it.

pub mod comp;
pub mod delay;
pub mod eq;
pub mod limiter;
pub mod reverb;
pub mod sat;
pub mod tune;

pub use comp::{Comp, CompParams};
pub use delay::{Delay, DelayParams, DelaySync};
pub use eq::{Eq, EqParams};
pub use limiter::{Limiter, LimiterParams};
pub use reverb::{Reverb, ReverbParams};
pub use sat::{Sat, SatMode, SatParams};
pub use tune::{Scale, Tune, TuneParams};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum EffectParams {
    Eq(EqParams),
    Comp(CompParams),
    Sat(SatParams),
    Reverb(ReverbParams),
    Delay(DelayParams),
    Limiter(LimiterParams),
    Tune(TuneParams),
}

/// Stable discriminant, used to check whether runtime state can be reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectKind {
    Eq,
    Comp,
    Sat,
    Reverb,
    Delay,
    Limiter,
    Tune,
}

impl EffectKind {
    pub const ALL: [EffectKind; 7] =
        [EffectKind::Tune, EffectKind::Eq, EffectKind::Comp, EffectKind::Sat, EffectKind::Reverb, EffectKind::Delay, EffectKind::Limiter];

    pub fn name(self) -> &'static str {
        match self {
            EffectKind::Eq => "EQ",
            EffectKind::Comp => "Compressor",
            EffectKind::Sat => "Saturator",
            EffectKind::Reverb => "Reverb",
            EffectKind::Delay => "Delay",
            EffectKind::Limiter => "Limiter",
            EffectKind::Tune => "Ember Tune",
        }
    }

    pub fn default_params(self) -> EffectParams {
        match self {
            EffectKind::Eq => EffectParams::Eq(Default::default()),
            EffectKind::Comp => EffectParams::Comp(Default::default()),
            EffectKind::Sat => EffectParams::Sat(Default::default()),
            EffectKind::Reverb => EffectParams::Reverb(Default::default()),
            EffectKind::Delay => EffectParams::Delay(Default::default()),
            EffectKind::Limiter => EffectParams::Limiter(Default::default()),
            EffectKind::Tune => EffectParams::Tune(Default::default()),
        }
    }
}

impl EffectParams {
    pub fn kind(&self) -> EffectKind {
        match self {
            EffectParams::Eq(_) => EffectKind::Eq,
            EffectParams::Comp(_) => EffectKind::Comp,
            EffectParams::Sat(_) => EffectKind::Sat,
            EffectParams::Reverb(_) => EffectKind::Reverb,
            EffectParams::Delay(_) => EffectKind::Delay,
            EffectParams::Limiter(_) => EffectKind::Limiter,
            EffectParams::Tune(_) => EffectKind::Tune,
        }
    }

    /// Mixer track used as sidechain key, if any.
    pub fn sidechain(&self) -> Option<usize> {
        match self {
            EffectParams::Comp(c) => c.sidechain,
            _ => None,
        }
    }
}

/// Context passed to every effect for one block.
pub struct FxContext<'a> {
    pub bpm: f32,
    pub sidechain: Option<(&'a [f32], &'a [f32])>,
}

pub enum EffectRt {
    Eq(Eq),
    Comp(Comp),
    Sat(Sat),
    Reverb(Reverb),
    Delay(Delay),
    Limiter(Limiter),
    Tune(Box<Tune>),
}

impl EffectRt {
    /// Allocates (reverb/delay buffers). Call outside the audio callback when possible.
    pub fn new(kind: EffectKind, sr: f32) -> Self {
        match kind {
            EffectKind::Eq => EffectRt::Eq(Eq::new(sr)),
            EffectKind::Comp => EffectRt::Comp(Comp::new(sr)),
            EffectKind::Sat => EffectRt::Sat(Sat::new()),
            EffectKind::Reverb => EffectRt::Reverb(Reverb::new(sr)),
            EffectKind::Delay => EffectRt::Delay(Delay::new(sr)),
            EffectKind::Limiter => EffectRt::Limiter(Limiter::new(sr)),
            EffectKind::Tune => EffectRt::Tune(Box::new(Tune::new(sr))),
        }
    }

    pub fn kind(&self) -> EffectKind {
        match self {
            EffectRt::Eq(_) => EffectKind::Eq,
            EffectRt::Comp(_) => EffectKind::Comp,
            EffectRt::Sat(_) => EffectKind::Sat,
            EffectRt::Reverb(_) => EffectKind::Reverb,
            EffectRt::Delay(_) => EffectKind::Delay,
            EffectRt::Limiter(_) => EffectKind::Limiter,
            EffectRt::Tune(_) => EffectKind::Tune,
        }
    }

    /// Delay this effect adds, in samples (used to line up recorded audio).
    pub fn latency(&self) -> usize {
        match self {
            EffectRt::Tune(t) => t.latency(),
            _ => 0,
        }
    }

    /// Gain reduction for meters (compressor/limiter), else 0.
    pub fn gain_reduction_db(&self) -> f32 {
        match self {
            EffectRt::Comp(c) => c.gain_reduction_db(),
            EffectRt::Limiter(l) => l.gain_reduction_db(),
            _ => 0.0,
        }
    }

    pub fn process(&mut self, p: &EffectParams, ctx: &FxContext, l: &mut [f32], r: &mut [f32]) {
        match (self, p) {
            (EffectRt::Eq(e), EffectParams::Eq(p)) => e.process(p, l, r),
            (EffectRt::Comp(e), EffectParams::Comp(p)) => e.process(p, l, r, ctx.sidechain),
            (EffectRt::Sat(e), EffectParams::Sat(p)) => e.process(p, l, r),
            (EffectRt::Reverb(e), EffectParams::Reverb(p)) => e.process(p, l, r),
            (EffectRt::Delay(e), EffectParams::Delay(p)) => e.process(p, ctx.bpm, l, r),
            (EffectRt::Limiter(e), EffectParams::Limiter(p)) => e.process(p, l, r),
            (EffectRt::Tune(e), EffectParams::Tune(p)) => e.process(p, l, r),
            _ => {} // kind mismatch: engine rebuilds state on next sync
        }
    }
}
