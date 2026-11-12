//! Built-in drum kit, synthesized entirely by code at startup.
//! No third-party samples: every sound here is generated from oscillators
//! and noise, so the kit is clean-room and costs zero bytes on disk.

use crate::filter::{Biquad, BiquadKind};
use crate::sample::SampleData;
use crate::util::{Rng, TAU};

pub const KIT_SR: f32 = 48000.0;

/// Names of all built-in sounds, used as stable IDs in project files.
pub const BUILTIN: [&str; 8] = ["kick", "snare", "clap", "hat", "open_hat", "rim", "perc", "808_hit"];

pub fn builtin(name: &str) -> Option<SampleData> {
    let mut s = match name {
        "kick" => kick(),
        "snare" => snare(),
        "clap" => clap(),
        "hat" => hat(0.045),
        "open_hat" => hat(0.38),
        "rim" => rim(),
        "perc" => perc(),
        "808_hit" => hit808(),
        _ => return None,
    };
    s.normalize(0.9);
    Some(s)
}

fn buf(seconds: f32) -> Vec<f32> {
    vec![0.0; (seconds * KIT_SR) as usize]
}

/// exp decay that reaches -60 dB at `t60` seconds.
#[inline]
fn decay(t: f32, t60: f32) -> f32 {
    (-6.9 * t / t60).exp()
}

fn kick() -> SampleData {
    let mut d = buf(0.6);
    let mut phase = 0.0f32;
    for (i, x) in d.iter_mut().enumerate() {
        let t = i as f32 / KIT_SR;
        let f = 48.0 + 160.0 * (-t / 0.035).exp();
        phase += f / KIT_SR;
        let body = (phase * TAU).sin() * decay(t, 0.55);
        let click = if t < 0.004 { (1.0 - t / 0.004) * 0.6 } else { 0.0 };
        *x = (body * 1.6).tanh() + click;
    }
    SampleData::mono(KIT_SR, d)
}

fn snare() -> SampleData {
    let mut d = buf(0.35);
    let mut rng = Rng::new(7);
    let mut hp = Biquad::new();
    hp.set(BiquadKind::HighPass, KIT_SR, 1800.0, 0.7, 0.0);
    for (i, x) in d.iter_mut().enumerate() {
        let t = i as f32 / KIT_SR;
        let tone = ((t * 185.0 * TAU).sin() * 0.7 + (t * 330.0 * TAU).sin() * 0.3) * decay(t, 0.12);
        let noise = hp.process(rng.next_f32()) * decay(t, 0.25);
        *x = tone * 0.8 + noise;
    }
    SampleData::mono(KIT_SR, d)
}

fn clap() -> SampleData {
    let mut d = buf(0.4);
    let mut rng = Rng::new(99);
    let mut bp = Biquad::new();
    bp.set(BiquadKind::Peak, KIT_SR, 1200.0, 1.2, 18.0);
    let mut hp = Biquad::new();
    hp.set(BiquadKind::HighPass, KIT_SR, 700.0, 0.7, 0.0);
    for (i, x) in d.iter_mut().enumerate() {
        let t = i as f32 / KIT_SR;
        // Three quick bursts then a tail: the shape of many hands.
        let bursts = [0.0f32, 0.011, 0.022];
        let mut env = 0.0f32;
        for &b in &bursts {
            if t >= b && t < b + 0.011 {
                env = env.max(decay(t - b, 0.012));
            }
        }
        if t >= 0.033 {
            env = env.max(decay(t - 0.033, 0.28) * 0.8);
        }
        *x = hp.process(bp.process(rng.next_f32())) * env;
    }
    SampleData::mono(KIT_SR, d)
}

fn hat(t60: f32) -> SampleData {
    let mut d = buf(t60 + 0.05);
    // Six detuned square waves give the classic metallic hat character.
    let freqs = [205.3f32, 304.4, 369.6, 522.7, 540.0, 800.0];
    let mut hp = Biquad::new();
    hp.set(BiquadKind::HighPass, KIT_SR, 7000.0, 0.8, 0.0);
    let mut hp2 = Biquad::new();
    hp2.set(BiquadKind::HighPass, KIT_SR, 7000.0, 0.8, 0.0);
    let mut rng = Rng::new(3);
    for (i, x) in d.iter_mut().enumerate() {
        let t = i as f32 / KIT_SR;
        let mut s = 0.0;
        for f in freqs {
            s += if (t * f * 1.7).fract() < 0.5 { 1.0 } else { -1.0 };
        }
        s = s / 6.0 + rng.next_f32() * 0.3;
        *x = hp2.process(hp.process(s)) * decay(t, t60);
    }
    SampleData::mono(KIT_SR, d)
}

fn rim() -> SampleData {
    let mut d = buf(0.08);
    let mut rng = Rng::new(11);
    for (i, x) in d.iter_mut().enumerate() {
        let t = i as f32 / KIT_SR;
        *x = ((t * 1700.0 * TAU).sin() * 0.8 + rng.next_f32() * 0.3) * decay(t, 0.03);
    }
    SampleData::mono(KIT_SR, d)
}

fn perc() -> SampleData {
    let mut d = buf(0.3);
    let mut phase = 0.0f32;
    for (i, x) in d.iter_mut().enumerate() {
        let t = i as f32 / KIT_SR;
        let f = 320.0 + 120.0 * (-t / 0.02).exp();
        phase += f / KIT_SR;
        *x = (phase * TAU).sin() * decay(t, 0.18);
    }
    SampleData::mono(KIT_SR, d)
}

/// A long tuned 808 one-shot (root C2 = key 36) for sampler-style 808s.
fn hit808() -> SampleData {
    let mut d = buf(2.0);
    let mut phase = 0.0f32;
    let f0 = 65.41; // C2
    for (i, x) in d.iter_mut().enumerate() {
        let t = i as f32 / KIT_SR;
        let f = f0 * (1.0 + 1.0 * (-t / 0.03).exp());
        phase += f / KIT_SR;
        *x = ((phase * TAU).sin() * 2.0).tanh() * decay(t, 1.9);
    }
    SampleData::mono(KIT_SR, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_builtins_render() {
        for name in BUILTIN {
            let s = builtin(name).unwrap();
            assert!(s.frames() > 1000, "{name}");
            let p = s.peak();
            assert!((p - 0.9).abs() < 1e-3, "{name} peak {p}");
            assert!(s.data.iter().all(|x| x.is_finite()), "{name}");
        }
    }
}
