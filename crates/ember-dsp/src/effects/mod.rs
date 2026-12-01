//! Built-in effects. Each effect processes stereo buffers in place.
//!
//! `EffectParams` is the serializable description stored in a project;
//! `EffectRt` is the runtime state (buffers, filter memory) built from it.

pub mod clean;
pub mod comp;
pub mod deess;
pub mod delay;
pub mod ember_eq;
pub mod eq;
pub mod gate;
pub mod glitch;
pub mod limiter;
pub mod lofi;
pub mod ott;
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
pub use clean::{Clean, CleanParams};
pub use deess::{DeEss, DeEssParams};
pub use gate::{Gate, GateParams};
pub use glitch::{Glitch, GlitchParams};
pub use lofi::{LoFi, LoFiParams};
pub use ott::{Ott, OttParams};
pub use ember_eq::{BandKind, EmberEq, EmberEqParams, EqBand, SpectrumTap};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum EffectParams {
    Eq(EqParams),
    Comp(CompParams),
    Sat(SatParams),
    Reverb(ReverbParams),
    Delay(DelayParams),
    Limiter(LimiterParams),
    Tune(TuneParams),
    DeEss(DeEssParams),
    Gate(GateParams),
    Clean(CleanParams),
    Ott(OttParams),
    EmberEq(EmberEqParams),
    Glitch(GlitchParams),
    LoFi(LoFiParams),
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
    DeEss,
    Gate,
    Clean,
    Ott,
    EmberEq,
    Glitch,
    LoFi,
}

impl EffectKind {
    pub const ALL: [EffectKind; 14] = [
        EffectKind::Tune,
        EffectKind::Clean,
        EffectKind::Gate,
        EffectKind::DeEss,
        EffectKind::EmberEq,
        EffectKind::Eq,
        EffectKind::Comp,
        EffectKind::Ott,
        EffectKind::Sat,
        EffectKind::Reverb,
        EffectKind::Delay,
        EffectKind::Glitch,
        EffectKind::LoFi,
        EffectKind::Limiter,
    ];

    pub fn name(self) -> &'static str {
        match self {
            EffectKind::Eq => "EQ",
            EffectKind::Comp => "Compressor",
            EffectKind::Sat => "Saturator",
            EffectKind::Reverb => "Reverb",
            EffectKind::Delay => "Delay",
            EffectKind::Limiter => "Limiter",
            EffectKind::Tune => "Ember Tune",
            EffectKind::DeEss => "De-esser",
            EffectKind::Gate => "Gate",
            EffectKind::Clean => "Ember Clean",
            EffectKind::Ott => "Ember OTT",
            EffectKind::EmberEq => "Ember EQ",
            EffectKind::Glitch => "Ember Glitch",
            EffectKind::LoFi => "Ember Lo-Fi",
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
            EffectKind::DeEss => EffectParams::DeEss(Default::default()),
            EffectKind::Gate => EffectParams::Gate(Default::default()),
            EffectKind::Clean => EffectParams::Clean(Default::default()),
            EffectKind::Ott => EffectParams::Ott(Default::default()),
            EffectKind::EmberEq => EffectParams::EmberEq(Default::default()),
            EffectKind::Glitch => EffectParams::Glitch(Default::default()),
            EffectKind::LoFi => EffectParams::LoFi(Default::default()),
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
            EffectParams::DeEss(_) => EffectKind::DeEss,
            EffectParams::Gate(_) => EffectKind::Gate,
            EffectParams::Clean(_) => EffectKind::Clean,
            EffectParams::Ott(_) => EffectKind::Ott,
            EffectParams::EmberEq(_) => EffectKind::EmberEq,
            EffectParams::Glitch(_) => EffectKind::Glitch,
            EffectParams::LoFi(_) => EffectKind::LoFi,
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
    /// Song position of the block's first sample in beats (None = transport stopped).
    pub pos_beats: Option<f64>,
    /// Loop (start, end) in beats, where the position wraps.
    pub loop_beats: Option<(f64, f64)>,
}

pub enum EffectRt {
    Eq(Eq),
    Comp(Comp),
    Sat(Sat),
    Reverb(Reverb),
    Delay(Delay),
    Limiter(Limiter),
    Tune(Box<Tune>),
    DeEss(DeEss),
    Gate(Gate),
    Clean(Box<Clean>),
    Ott(Ott),
    EmberEq(Box<EmberEq>),
    Glitch(Box<Glitch>),
    LoFi(Box<LoFi>),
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
            EffectKind::DeEss => EffectRt::DeEss(DeEss::new(sr)),
            EffectKind::Gate => EffectRt::Gate(Gate::new(sr)),
            EffectKind::Clean => EffectRt::Clean(Box::new(Clean::new(sr))),
            EffectKind::Ott => EffectRt::Ott(Ott::new(sr)),
            EffectKind::EmberEq => EffectRt::EmberEq(Box::new(EmberEq::new(sr))),
            EffectKind::Glitch => EffectRt::Glitch(Box::new(Glitch::new(sr))),
            EffectKind::LoFi => EffectRt::LoFi(Box::new(LoFi::new(sr))),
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
            EffectRt::DeEss(_) => EffectKind::DeEss,
            EffectRt::Gate(_) => EffectKind::Gate,
            EffectRt::Clean(_) => EffectKind::Clean,
            EffectRt::Ott(_) => EffectKind::Ott,
            EffectRt::EmberEq(_) => EffectKind::EmberEq,
            EffectRt::Glitch(_) => EffectKind::Glitch,
            EffectRt::LoFi(_) => EffectKind::LoFi,
        }
    }

    /// Live spectrum published by this effect, if it has an analyzer.
    pub fn spectrum(&self) -> Option<std::sync::Arc<SpectrumTap>> {
        match self {
            EffectRt::EmberEq(e) => Some(e.tap()),
            _ => None,
        }
    }

    /// Delay this effect adds, in samples (used to line up recorded audio).
    pub fn latency(&self) -> usize {
        match self {
            EffectRt::Tune(t) => t.latency(),
            EffectRt::Clean(c) => c.latency(),
            _ => 0,
        }
    }

    /// Gain reduction for meters (compressor/limiter), else 0.
    pub fn gain_reduction_db(&self) -> f32 {
        match self {
            EffectRt::Comp(c) => c.gain_reduction_db(),
            EffectRt::Limiter(l) => l.gain_reduction_db(),
            EffectRt::DeEss(d) => d.gain_reduction_db(),
            EffectRt::Gate(g) => g.gain_reduction_db().min(24.0),
            EffectRt::Ott(o) => o.gain_reduction_db(),
            EffectRt::EmberEq(e) => e.gain_reduction_db(),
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
            (EffectRt::DeEss(e), EffectParams::DeEss(p)) => e.process(p, l, r),
            (EffectRt::Gate(e), EffectParams::Gate(p)) => e.process(p, l, r),
            (EffectRt::Clean(e), EffectParams::Clean(p)) => e.process(p, l, r),
            (EffectRt::Ott(e), EffectParams::Ott(p)) => e.process(p, l, r),
            (EffectRt::EmberEq(e), EffectParams::EmberEq(p)) => e.process(p, l, r),
            (EffectRt::Glitch(e), EffectParams::Glitch(p)) => e.process(p, ctx.bpm, ctx.pos_beats, ctx.loop_beats, l, r),
            (EffectRt::LoFi(e), EffectParams::LoFi(p)) => e.process(p, l, r),
            _ => {} // kind mismatch: engine rebuilds state on next sync
        }
    }
}
