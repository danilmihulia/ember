use ember_engine::demo::trap_demo;
use ember_engine::project::{Instrument, Project, STEP_TICKS};
use ember_engine::render::render;
use ember_engine::{Engine, PlayMode};

fn first_onset(buf: &[f32], from: usize, thresh: f32) -> Option<usize> {
    buf[from..].iter().position(|x| x.abs() > thresh).map(|i| i + from)
}

#[test]
fn steps_land_sample_accurate() {
    let mut p = Project::empty();
    p.bpm = 120.0;
    let rim = p.add_channel("Rim", Instrument::drum("rim"), 1);
    let pid = p.patterns[0].id;
    p.pattern_mut(pid).unwrap().toggle_step(rim, 0, 60);
    p.pattern_mut(pid).unwrap().toggle_step(rim, 4, 60);
    let r = render(&p, PlayMode::Pattern(pid), 1, 0.0, 48000);
    // 120 bpm: one 1/16 step = 0.125 s = 6000 samples; step 4 = 24000.
    let a = first_onset(&r.left, 0, 1e-4).unwrap();
    let b = first_onset(&r.left, 20000, 1e-4).unwrap();
    assert!(a < 4, "first hit at {a}");
    assert!((b as i64 - 24000).abs() <= 2, "second hit at {b}");
}

#[test]
fn pattern_loops() {
    let mut p = Project::empty();
    p.bpm = 120.0;
    let rim = p.add_channel("Rim", Instrument::drum("rim"), 1);
    let pid = p.patterns[0].id;
    p.pattern_mut(pid).unwrap().toggle_step(rim, 0, 60);
    let r = render(&p, PlayMode::Pattern(pid), 2, 0.0, 48000);
    // Pattern = 16 steps = 2 s = 96000 samples.
    let b = first_onset(&r.left, 90000, 1e-4).unwrap();
    assert!((b as i64 - 96000).abs() <= 2, "loop hit at {b}");
}

#[test]
fn demo_renders_loud_clean_and_limited() {
    let p = trap_demo();
    let r = render(&p, PlayMode::Song, 1, 1.0, 48000);
    let secs = r.left.len() as f32 / 48000.0;
    assert!(secs > 15.0 && secs < 20.0, "length {secs}");
    let peak = r.left.iter().chain(&r.right).fold(0f32, |a, &b| a.max(b.abs()));
    let rms = (r.left.iter().map(|x| x * x).sum::<f32>() / r.left.len() as f32).sqrt();
    assert!(peak <= 0.95, "peak {peak} must respect limiter ceiling");
    assert!(rms > 0.05, "rms {rms} too quiet");
    assert!(r.left.iter().all(|x| x.is_finite()));
}

#[test]
fn project_swap_keeps_runtime() {
    let p = trap_demo();
    let mut e = Engine::new(p.clone(), 48000.0);
    e.set_mode(PlayMode::Song);
    e.play();
    let mut l = vec![0.0; 48000];
    let mut r = vec![0.0; 48000];
    e.render(&mut l, &mut r);
    let mut q = p.clone();
    q.bpm = 150.0;
    q.channels[0].volume_db = -10.0;
    let _old = e.set_project(Box::new(q));
    e.render(&mut l, &mut r);
    assert!(e.is_playing());
    assert!(l.iter().all(|x| x.is_finite()));
}

#[test]
fn json_roundtrip_demo() {
    let p = trap_demo();
    let mut q = Project::from_json(&p.to_json()).unwrap();
    assert!(q.resolve_samples().is_empty());
    assert_eq!(q.channels.len(), p.channels.len());
    assert_eq!(q.playlist.len(), 3);
    let _ = STEP_TICKS;
}

#[test]
fn prepared_update_needs_no_engine_allocation() {
    use ember_dsp::effects::EffectKind;
    use ember_engine::Update;
    let mut p = trap_demo();
    p.resolve_samples();
    let mut e = Engine::new(p.clone(), 48000.0);
    let base = e.rt_allocs();
    e.set_mode(PlayMode::Song);
    e.play();
    let mut l = vec![0.0; 4800];
    let mut r = vec![0.0; 4800];
    e.render(&mut l, &mut r);
    // Add a channel and two effects, remove one channel: all prepared off-thread.
    let mut q = p.clone();
    q.add_channel("Perc", Instrument::drum("perc"), 6);
    q.add_effect(6, EffectKind::Reverb);
    q.add_effect(1, EffectKind::Delay);
    let removed = q.channels[1].id;
    q.remove_channel(removed);
    q.resolve_samples();
    let upd = Update::new(q.clone(), Some(&p), 48000.0);
    let back = e.apply(upd);
    assert_eq!(e.rt_allocs(), base, "engine allocated runtime objects itself");
    assert_eq!(back.old_project().channels.len(), p.channels.len());
    e.render(&mut l, &mut r);
    assert!(l.iter().all(|x| x.is_finite()));
    // A stale/mismatched update still works (falls back to allocating).
    let mut z = q.clone();
    z.add_effect(2, EffectKind::Sat);
    let stale = Update::new(z, Some(&p), 48000.0); // diffed against an old snapshot
    e.apply(stale);
    e.render(&mut l, &mut r);
    assert!(l.iter().all(|x| x.is_finite()));
}

#[test]
fn demo_is_sane_at_any_sample_rate() {
    for sr in [44100u32, 48000, 88200, 96000, 192000] {
        let r = render(&trap_demo(), PlayMode::Song, 1, 0.5, sr);
        let peak = r.left.iter().chain(&r.right).fold(0f32, |a, &b| a.max(b.abs()));
        let rms = (r.left.iter().map(|x| x * x).sum::<f32>() / r.left.len() as f32).sqrt();
        let secs = r.left.len() as f32 / sr as f32;
        assert!(peak <= 0.95 && rms > 0.05, "sr {sr}: peak {peak} rms {rms}");
        assert!((secs - 17.64).abs() < 0.05, "sr {sr}: length {secs}");
        assert!(r.left.iter().all(|x| x.is_finite()), "sr {sr}");
    }
}
