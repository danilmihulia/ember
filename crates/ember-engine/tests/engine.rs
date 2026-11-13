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
