//! Demo project: a short trap beat in C minor that exercises every built-in
//! instrument and effect (hat rolls, 808 slides, sidechain, delay, reverb, limiter).

use ember_dsp::effects::{CompParams, DelayParams, DelaySync, EffectKind, EffectParams, EqParams, LimiterParams, ReverbParams, SatMode, SatParams};
use ember_dsp::env::AdsrParams;
use ember_dsp::instruments::{bass808::Bass808Params, synth::SynthParams};
use ember_dsp::osc::Wave;

use crate::project::{Clip, Instrument, Note, Project, BAR_TICKS, STEP_TICKS};

fn note(step: f32, len_steps: f32, key: u8, vel: f32) -> Note {
    Note {
        start: (step * STEP_TICKS as f32) as u32,
        len: ((len_steps * STEP_TICKS as f32) as u32).max(1),
        key,
        vel,
        slide: false,
    }
}

fn set_fx(p: &mut Project, track: usize, slot: u32, params: EffectParams) {
    if let Some(s) = p.mixer[track].effects.iter_mut().find(|s| s.id == slot) {
        s.params = params;
    }
}

pub fn trap_demo() -> Project {
    let mut p = Project::empty();
    p.name = "Ember Demo — Night Drive".into();
    p.bpm = 140.0;
    p.swing = 0.0;
    p.key = 0; // C minor
    p.scale = ember_dsp::effects::Scale::Minor;
    p.mixer[1].name = "Kick".into();
    p.mixer[2].name = "Clap".into();
    p.mixer[3].name = "Hats".into();
    p.mixer[4].name = "808".into();
    p.mixer[5].name = "Melody".into();

    let kick = p.add_channel("Kick", Instrument::drum("kick"), 1);
    let clap = p.add_channel("Clap", Instrument::drum("clap"), 2);
    let hat = p.add_channel("Hat", Instrument::drum("hat"), 3);
    let ohat = p.add_channel("Open Hat", Instrument::drum("open_hat"), 3);
    let bass = p.add_channel(
        "808",
        Instrument::Bass808(Bass808Params { decay: 1800.0, drive: 0.45, glide: 60.0, ..Default::default() }),
        4,
    );
    let lead = p.add_channel(
        "Bell",
        Instrument::Synth(SynthParams {
            osc1: Wave::Triangle,
            osc2: Wave::Sine,
            osc2_semi: 12.0,
            osc2_fine: 0.0,
            osc_mix: 0.35,
            unison: 2,
            detune: 8.0,
            cutoff: 3000.0,
            resonance: 0.1,
            env_amount: 1.5,
            filter_env: AdsrParams { attack: 1.0, decay: 250.0, sustain: 0.0, release: 200.0 },
            amp_env: AdsrParams { attack: 1.0, decay: 450.0, sustain: 0.0, release: 300.0 },
            gain_db: -5.0,
            ..Default::default()
        }),
        5,
    );
    for c in p.channels.iter_mut() {
        if c.id == hat || c.id == ohat {
            if let Instrument::Drum(d) = &mut c.instrument {
                d.params.choke_group = 1;
                d.params.gain_db = if c.id == hat { -6.0 } else { -8.0 };
            }
        }
    }

    // Patterns (2 bars each = 32 steps).
    let drums = p.patterns[0].id;
    p.patterns[0].name = "Drums".into();
    let bass_pat = p.add_pattern("808");
    let melody = p.add_pattern("Melody");
    for pat in p.patterns.iter_mut() {
        pat.steps = 32;
    }

    {
        let d = p.pattern_mut(drums).unwrap();
        d.notes.insert(kick, [0.0, 7.0, 10.0, 16.0, 23.0, 26.0, 29.0].iter().map(|&s| note(s, 1.0, 60, 1.0)).collect());
        d.notes.insert(clap, [8.0, 24.0].iter().map(|&s| note(s, 1.0, 60, 0.9)).collect());
        let mut hats = vec![];
        for s in (0..32).step_by(2) {
            if s == 14 || s == 30 {
                continue;
            }
            hats.push(note(s as f32, 1.0, 60, if s % 4 == 0 { 0.9 } else { 0.6 }));
        }
        // Rolls: 1/32 at the end of bar 1, triplet 1/16 at the end of bar 2.
        for i in 0..4 {
            hats.push(note(12.0 + i as f32 * 0.5, 0.5, 60, 0.45 + i as f32 * 0.1));
        }
        for i in 0..6 {
            hats.push(note(26.0 + i as f32 * (2.0 / 3.0), 0.5, 60, 0.4 + i as f32 * 0.08));
        }
        hats.sort_by_key(|n| n.start);
        d.notes.insert(hat, hats);
        d.notes.insert(ohat, vec![note(14.0, 2.0, 60, 0.7), note(30.0, 2.0, 60, 0.7)]);
    }
    {
        let b = p.pattern_mut(bass_pat).unwrap();
        let mut n = vec![
            note(0.0, 6.0, 36, 1.0),
            note(7.0, 3.0, 36, 0.9),
            note(10.0, 6.0, 43, 0.9), // slide up to G
            note(16.0, 6.0, 39, 1.0), // Eb
            note(23.0, 3.0, 39, 0.9),
            note(26.0, 6.0, 34, 0.9), // slide down to Bb
        ];
        n[2].slide = true;
        n[5].slide = true;
        // Overlap into the slid notes so the 808 glides instead of retriggering.
        n[1].len += STEP_TICKS;
        n[4].len += STEP_TICKS;
        b.notes.insert(bass, n);
    }
    {
        let m = p.pattern_mut(melody).unwrap();
        // C minor bell motif: C Eb G Bb / G F Eb D
        let line = [
            (0.0, 72), (2.0, 75), (4.0, 79), (6.0, 82), (8.0, 79), (11.0, 77), (14.0, 75),
            (16.0, 72), (18.0, 75), (20.0, 79), (22.0, 84), (24.0, 82), (27.0, 79), (30.0, 74),
        ];
        m.notes.insert(lead, line.iter().map(|&(s, k)| note(s, 2.0, k, 0.8)).collect());
    }

    // Arrangement: 2 bars melody intro, then 8 bars full beat.
    let two_bars = 2 * BAR_TICKS;
    p.playlist.push(Clip { pattern: melody, track: 0, start: 0, len: 10 * BAR_TICKS });
    p.playlist.push(Clip { pattern: drums, track: 1, start: two_bars, len: 8 * BAR_TICKS });
    p.playlist.push(Clip { pattern: bass_pat, track: 2, start: two_bars, len: 8 * BAR_TICKS });

    // Mixer effects.
    let s = p.add_effect(4, EffectKind::Sat);
    set_fx(&mut p, 4, s, EffectParams::Sat(SatParams { mode: SatMode::Tape, drive: 4.0, tone: 0.1, mix: 0.7, output: -2.0 }));
    let s = p.add_effect(4, EffectKind::Comp);
    set_fx(
        &mut p,
        4,
        s,
        EffectParams::Comp(CompParams { threshold: -24.0, ratio: 6.0, attack: 1.0, release: 90.0, sidechain: Some(1), ..Default::default() }),
    );
    let s = p.add_effect(5, EffectKind::Delay);
    set_fx(&mut p, 5, s, EffectParams::Delay(DelayParams { sync: DelaySync::DottedEighth, feedback: 0.4, mix: 0.25, ..Default::default() }));
    let s = p.add_effect(5, EffectKind::Reverb);
    set_fx(&mut p, 5, s, EffectParams::Reverb(ReverbParams { size: 0.75, mix: 0.3, ..Default::default() }));
    let s = p.add_effect(2, EffectKind::Reverb);
    set_fx(&mut p, 2, s, EffectParams::Reverb(ReverbParams { size: 0.4, mix: 0.15, ..Default::default() }));
    let s = p.add_effect(3, EffectKind::Eq);
    set_fx(&mut p, 3, s, EffectParams::Eq(EqParams { hp_on: true, hp_freq: 400.0, ..Default::default() }));
    let s = p.add_effect(0, EffectKind::Limiter);
    set_fx(&mut p, 0, s, EffectParams::Limiter(LimiterParams { gain: 3.0, ceiling: -0.5, release: 60.0 }));
    p.mixer[4].volume_db = -2.0;
    p.mixer[5].volume_db = -2.0;
    p
}
