//! One-click vocal chains built only from Ember's own effects.
//! Starting points tuned for typical home-recorded vocals in rap / pop; every
//! value stays editable afterwards.

use ember_dsp::effects::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VocalPreset {
    RapLead,
    MelodicRap,
    Backing,
    AdLibs,
    CleanOnly,
}

impl VocalPreset {
    pub const ALL: [VocalPreset; 5] = [VocalPreset::RapLead, VocalPreset::MelodicRap, VocalPreset::Backing, VocalPreset::AdLibs, VocalPreset::CleanOnly];

    pub fn name(self) -> &'static str {
        match self {
            VocalPreset::RapLead => "Rap lead",
            VocalPreset::MelodicRap => "Melodic rap (tuned)",
            VocalPreset::Backing => "Backing vocals",
            VocalPreset::AdLibs => "Ad-libs",
            VocalPreset::CleanOnly => "Just clean it up",
        }
    }

    /// The effect chain, in order. `key`/`scale` go to Ember Tune.
    pub fn chain(self, key: u8, scale: Scale) -> Vec<EffectParams> {
        let gate = |thr: f32| EffectParams::Gate(GateParams { threshold: thr, ratio: 3.0, range: 18.0, ..Default::default() });
        let clean = |red: f32, breath: f32| EffectParams::Clean(CleanParams { reduction: red, sensitivity: 0.5, breath });
        let tune = |speed: f32, amount: f32| EffectParams::Tune(TuneParams { key, scale, speed, amount, humanize: 0.3, mix: 1.0 });
        let eq = |hp: f32, mud: f32, presence: f32, air: f32| {
            let mut p = EmberEqParams::default();
            p.bands[0] = EqBand { on: true, kind: BandKind::LowCut, freq: hp, slope: 24, q: 0.707, ..Default::default() };
            p.bands[2] = EqBand { on: true, kind: BandKind::Bell, freq: 300.0, gain: mud, q: 1.0, ..Default::default() };
            p.bands[4] = EqBand { on: true, kind: BandKind::Bell, freq: 3200.0, gain: presence, q: 0.8, ..Default::default() };
            // Harshness: cut 4.5 kHz only when it gets loud.
            p.bands[5] = EqBand { on: true, kind: BandKind::Bell, freq: 4500.0, gain: -4.0, q: 2.5, dynamic: true, threshold: -28.0, ..Default::default() };
            p.bands[6] = EqBand { on: true, kind: BandKind::HighShelf, freq: 10000.0, gain: air, q: 0.707, ..Default::default() };
            EffectParams::EmberEq(p)
        };
        let comp = |thr: f32, ratio: f32, att: f32, rel: f32, makeup: f32| EffectParams::Comp(CompParams { threshold: thr, ratio, attack: att, release: rel, knee: 6.0, makeup, mix: 1.0, sidechain: None });
        let deess = |thr: f32| EffectParams::DeEss(DeEssParams { freq: 6500.0, threshold: thr, range: 8.0, split: true, listen: false });
        let ott = |depth: f32| EffectParams::Ott(OttParams { depth, ..Default::default() });
        let sat = |mode: SatMode, drive: f32, mix: f32| EffectParams::Sat(SatParams { mode, drive, tone: 0.3, mix, output: -1.0 });
        let delay = |sync: DelaySync, fb: f32, mix: f32| EffectParams::Delay(DelayParams { sync, time_ms: 300.0, feedback: fb, ping_pong: true, high_cut: 5000.0, low_cut: 300.0, mix });
        let verb = |size: f32, mix: f32| EffectParams::Reverb(ReverbParams { size, damping: 0.6, width: 1.0, predelay: 25.0, low_cut: 300.0, mix });
        match self {
            VocalPreset::RapLead => vec![
                gate(-55.0),
                clean(10.0, 6.0),
                tune(40.0, 0.6),
                eq(90.0, -2.0, 3.0, 2.5),
                comp(-20.0, 4.0, 5.0, 80.0, 4.0),
                deess(-30.0),
                sat(SatMode::Tape, 3.0, 0.35),
                ott(0.2),
                delay(DelaySync::Eighth, 0.2, 0.07),
                verb(0.35, 0.08),
            ],
            VocalPreset::MelodicRap => vec![
                gate(-55.0),
                clean(10.0, 6.0),
                tune(5.0, 1.0),
                eq(100.0, -2.5, 2.5, 3.5),
                comp(-22.0, 4.0, 8.0, 100.0, 4.0),
                deess(-30.0),
                ott(0.25),
                delay(DelaySync::DottedEighth, 0.35, 0.15),
                verb(0.6, 0.18),
            ],
            VocalPreset::Backing => vec![
                clean(10.0, 10.0),
                tune(20.0, 0.9),
                eq(200.0, -3.0, 1.0, 4.0),
                comp(-26.0, 6.0, 10.0, 120.0, 2.0),
                deess(-34.0),
                verb(0.7, 0.3),
            ],
            VocalPreset::AdLibs => vec![
                gate(-50.0),
                clean(10.0, 6.0),
                tune(15.0, 0.9),
                eq(300.0, -2.0, 4.0, 1.0),
                comp(-22.0, 6.0, 3.0, 60.0, 5.0),
                sat(SatMode::Tube, 8.0, 0.6),
                ott(0.35),
                delay(DelaySync::Quarter, 0.4, 0.25),
                verb(0.55, 0.2),
            ],
            VocalPreset::CleanOnly => vec![gate(-55.0), clean(12.0, 8.0), deess(-30.0)],
        }
    }
}

impl crate::project::Project {
    /// Replace a mixer track's effects with a vocal chain.
    pub fn apply_vocal_preset(&mut self, track: usize, preset: VocalPreset, key: u8, scale: Scale) {
        let chain = preset.chain(key, scale);
        let ids: Vec<u32> = chain.iter().map(|_| self.alloc_id()).collect();
        if let Some(t) = self.mixer.get_mut(track) {
            t.effects = chain.into_iter().zip(ids).map(|(params, id)| crate::project::FxSlot { id, bypass: false, params }).collect();
        }
    }
}
