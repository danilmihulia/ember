//! Mastering assistant: measures the mix and builds a master chain (Ember EQ for
//! tonal balance, a gentle glue compressor, the limiter) that lands the song on
//! a loudness target with true peaks under the ceiling. It renders the song a few
//! times, adjusting the limiter drive until the measured loudness matches.

use ember_dsp::effects::*;
use ember_dsp::filter::{Biquad, BiquadKind};
use ember_dsp::loudness::measure;

use crate::engine::PlayMode;
use crate::project::{FxSlot, Project};
use crate::render::render;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// Spotify / Apple Music / YouTube normalise to about -14 LUFS.
    Streaming,
    /// Typical loud rap / trap release.
    Loud,
    /// Club / DJ edits.
    Club,
}

impl Target {
    pub const ALL: [Target; 3] = [Target::Streaming, Target::Loud, Target::Club];
    pub fn lufs(self) -> f64 {
        match self {
            Target::Streaming => -14.0,
            Target::Loud => -9.0,
            Target::Club => -7.0,
        }
    }
    /// Limiter release: louder targets need faster recovery.
    pub fn release(self) -> f32 {
        match self {
            Target::Streaming => 80.0,
            Target::Loud => 25.0,
            Target::Club => 20.0,
        }
    }

    /// dB of peaks the clipper shaves off before the limiter.
    pub fn clip_db(self) -> f32 {
        match self {
            Target::Streaming => 0.0,
            Target::Loud => 2.0,
            Target::Club => 3.5,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Target::Streaming => "Streaming (-14 LUFS)",
            Target::Loud => "Loud rap (-9 LUFS)",
            Target::Club => "Club (-7 LUFS)",
        }
    }
}

pub const CEILING_DBTP: f32 = -1.0;

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub before_lufs: f64,
    pub before_tp: f32,
    pub after_lufs: f64,
    pub after_tp: f32,
    pub low_shelf_db: f32,
    pub high_shelf_db: f32,
    pub limiter_gain_db: f32,
    pub notes: Vec<String>,
}

/// Energy (dB) of the low (<150 Hz), mid and high (>5 kHz) parts of a signal.
fn balance(l: &[f32], r: &[f32], sr: f32) -> (f32, f32, f32) {
    let mut lp = Biquad::new();
    lp.set(BiquadKind::LowPass, sr, 150.0, 0.707, 0.0);
    let mut hp = Biquad::new();
    hp.set(BiquadKind::HighPass, sr, 5000.0, 0.707, 0.0);
    let (mut el, mut eh, mut et) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..l.len() {
        let m = (l[i] + r[i]) * 0.5;
        let a = lp.process(m) as f64;
        let b = hp.process(m) as f64;
        el += a * a;
        eh += b * b;
        et += (m as f64) * (m as f64);
    }
    let db = |e: f64| (10.0 * (e.max(1e-12)).log10()) as f32;
    (db(el), db(et), db(eh))
}

/// `gain`: total makeup gain. With `clip_db` > 0 the gain drives a clipper that
/// shaves peaks above `ceiling + clip_db`; the limiter then only catches the rest.
#[allow(clippy::too_many_arguments)]
fn master_chain(low: f32, high: f32, glue_thr: f32, clip_db: f32, gain: f32, ceiling: f32, release: f32) -> Vec<EffectParams> {
    let mut eq = EmberEqParams::default();
    eq.bands[0] = EqBand { on: true, kind: BandKind::LowCut, freq: 25.0, slope: 24, q: 0.707, ..Default::default() };
    eq.bands[1] = EqBand { on: low.abs() > 0.05, kind: BandKind::LowShelf, freq: 110.0, gain: low, q: 0.707, ..Default::default() };
    eq.bands[6] = EqBand { on: high.abs() > 0.05, kind: BandKind::HighShelf, freq: 8000.0, gain: high, q: 0.707, ..Default::default() };
    let mut chain = vec![
        EffectParams::EmberEq(eq),
        EffectParams::Comp(CompParams { threshold: glue_thr, ratio: 2.0, attack: 30.0, release: 150.0, knee: 8.0, makeup: 0.0, mix: 1.0, sidechain: None }),
    ];
    if clip_db > 0.0 {
        // Shaves the sharpest kick/808 peaks so the limiter works less (the usual loud-rap trick).
        let level = ceiling + clip_db;
        chain.push(EffectParams::Sat(SatParams { mode: SatMode::Clip, drive: gain - level, tone: 0.0, mix: 1.0, output: level }));
        chain.push(EffectParams::Limiter(LimiterParams { gain: 0.0, ceiling, release }));
    } else {
        chain.push(EffectParams::Limiter(LimiterParams { gain, ceiling, release }));
    }
    chain
}

fn with_master(p: &Project, chain: &[EffectParams]) -> Project {
    let mut q = p.clone();
    if let Some(m) = q.mixer.first_mut() {
        m.effects = chain.iter().enumerate().map(|(i, params)| FxSlot { id: 900_000 + i as u32, bypass: false, params: params.clone() }).collect();
    }
    q
}

/// Build a master chain for `target`. Renders at 48 kHz; takes a few song lengths of CPU.
pub fn assist(project: &Project, target: Target) -> (Vec<EffectParams>, Report) {
    let sr = 48000u32;
    let mut rep = Report::default();
    // 1. The mix as it is, without any master processing.
    let dry = with_master(project, &[]);
    let r = render(&dry, PlayMode::Song, 1, 1.0, sr);
    let (lufs, tp) = measure(&r.left, &r.right, sr as f32);
    rep.before_lufs = lufs;
    rep.before_tp = tp;
    if !lufs.is_finite() {
        rep.notes.push("The song is silent — nothing to master.".into());
        return (vec![], rep);
    }
    // 2. Tonal balance against a broad hip-hop / pop reference: lows about 4 dB under
    //    the full mix energy, highs about 16 dB under. Correct at most ±2 dB, gently.
    let (lo, all, hi) = balance(&r.left, &r.right, sr as f32);
    let low = ((all - 4.0) - lo).clamp(-2.0, 2.0) * 0.5;
    let high = ((all - 16.0) - hi).clamp(-2.0, 2.0) * 0.5;
    rep.low_shelf_db = low;
    rep.high_shelf_db = high;
    if lo > all - 1.5 {
        rep.notes.push("The low end is very heavy: check the 808 / kick levels in the mix.".into());
    }
    if hi < all - 24.0 {
        rep.notes.push("The mix is dull: brighten vocals or hats in the mix rather than only here.".into());
    }
    // 3. Glue compressor ~2 dB on loud parts; 4. limiter drive found by measuring.
    let glue = (lufs as f32 + 6.0).min(-6.0);
    let clip_db = target.clip_db();
    let mut gain = (target.lufs() - lufs) as f32;
    let mut ceiling = CEILING_DBTP - 0.3;
    let mut out = (lufs, tp);
    for _ in 0..8 {
        let chain = master_chain(low, high, glue, clip_db, gain.clamp(0.0, 24.0), ceiling, target.release());
        let r = render(&with_master(project, &chain), PlayMode::Song, 1, 1.0, sr);
        out = measure(&r.left, &r.right, sr as f32);
        let miss = (target.lufs() - out.0) as f32;
        let tp_over = out.1 - CEILING_DBTP;
        if miss.abs() < 0.3 && tp_over <= 0.0 {
            break;
        }
        if tp_over > 0.0 {
            ceiling -= tp_over + 0.1;
        }
        gain += miss;
        if gain > 24.0 {
            break;
        }
    }
    let gain = gain.clamp(0.0, 24.0);
    rep.limiter_gain_db = gain;
    rep.after_lufs = out.0;
    rep.after_tp = out.1;
    if gain > 12.0 {
        rep.notes.push(format!("The limiter has to push {gain:.0} dB: the mix is quiet. Raising levels in the mix first will sound cleaner."));
    }
    if (target.lufs() - out.0) > 0.5 {
        rep.notes.push(format!("Could not reach {:.0} LUFS without crushing the sound; stopped at {:.1}.", target.lufs(), out.0));
    }
    (master_chain(low, high, glue, clip_db, gain, ceiling, target.release()), rep)
}
