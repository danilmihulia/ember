//! Listening test for Ember Tune: a synthetic "voice" sliding between notes with
//! vibrato, rendered dry, hard-tuned (robot) and naturally tuned.
//! Run: cargo run --release -p ember-engine --example tune_demo -- <out-dir>

use ember_dsp::effects::tune::{Scale, Tune, TuneParams};
use ember_dsp::filter::{Biquad, BiquadKind};

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "renders".into()));
    std::fs::create_dir_all(&dir).unwrap();
    let sr = 48000.0f32;
    let n = (sr * 6.0) as usize;
    // Melody in C minor, sung slightly off and sliding: C4 Eb4 F4 G4 F4 Eb4 (each 1 s).
    let notes = [60.0f32, 63.0, 65.0, 67.0, 65.0, 63.0];
    let mut ph = 0.0f32;
    let (mut f1, mut f2, mut f3) = (Biquad::default(), Biquad::default(), Biquad::default());
    f1.set(BiquadKind::Peak, sr, 650.0, 5.0, 20.0);
    f2.set(BiquadKind::Peak, sr, 1100.0, 5.0, 16.0);
    f3.set(BiquadKind::Peak, sr, 2600.0, 6.0, 10.0);
    let mut cur = notes[0] - 0.4;
    let dry: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / sr;
            let target = notes[(t as usize).min(5)] + 0.3 * ((t * 0.7).sin()); // drifting intonation
            cur += (target - cur) * 0.0004; // lazy slides between notes
            let vib = 0.25 * (t * 5.5 * std::f32::consts::TAU).sin();
            let hz = 440.0 * 2f32.powf((cur + vib - 69.0) / 12.0);
            ph += hz / sr;
            let pulse = if ph >= 1.0 {
                ph -= 1.0;
                1.0
            } else {
                0.0
            };
            let env = (t * 8.0).min(1.0) * ((6.0 - t) * 8.0).clamp(0.0, 1.0);
            f3.process(f2.process(f1.process(pulse))) * 0.25 * env
        })
        .collect();
    let write = |name: &str, x: &[f32]| ember_engine::wav::write_wav(&dir.join(name), x, x, sr as u32).unwrap();
    write("tune_0_dry.wav", &dry);
    for (name, speed) in [("tune_1_hard_robot.wav", 0.0f32), ("tune_2_natural.wav", 60.0)] {
        let mut t = Tune::new(sr);
        let p = TuneParams { key: 0, scale: Scale::Minor, speed, ..Default::default() };
        let mut l = dry.clone();
        let mut r = dry.clone();
        for (a, b) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            t.process(&p, a, b);
        }
        write(name, &l);
    }
    // Noisy "home recording": hiss, a breath in each pause, a harsh "s" at each phrase start.
    let mut rng = ember_dsp::util::Rng::new(1);
    let mut hp = Biquad::default();
    hp.set(BiquadKind::HighPass, sr, 5500.0, 0.707, 0.0);
    let mut bp = Biquad::default();
    bp.set(BiquadKind::LowPass, sr, 3000.0, 0.5, 0.0);
    let lead = sr as usize; // 1 s of room tone first
    let noisy: Vec<f32> = (0..n + lead)
        .map(|i| {
            let t = i as f32 / sr - 1.0;
            let hiss = (rng.next_f32() * 2.0 - 1.0) * 0.006;
            let phrase_t = t.rem_euclid(2.0);
            let voice = if t >= 0.0 && phrase_t < 1.6 { dry[(t * sr) as usize % n] } else { 0.0 };
            let breath = if t >= 0.0 && (1.7..1.95).contains(&phrase_t) { bp.process(rng.next_f32() * 2.0 - 1.0) * 0.05 } else { 0.0 };
            let ess = if t >= 0.0 && phrase_t < 0.12 { hp.process(rng.next_f32() * 2.0 - 1.0) * 0.25 } else { 0.0 };
            voice + hiss + breath + ess
        })
        .collect();
    write("clean_0_noisy.wav", &noisy);
    let mut l = noisy.clone();
    let mut r = noisy.clone();
    let mut clean = ember_dsp::effects::Clean::new(sr);
    let mut deess = ember_dsp::effects::DeEss::new(sr);
    let cp = ember_dsp::effects::CleanParams { reduction: 18.0, sensitivity: 0.5, breath: 12.0 };
    let dp = ember_dsp::effects::DeEssParams { threshold: -32.0, ..Default::default() };
    for (a, b) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        clean.process(&cp, a, b);
        deess.process(&dp, a, b);
    }
    write("clean_1_cleaned.wav", &l);
    println!("wrote {}/tune_*.wav and clean_*.wav", dir.display());
}
