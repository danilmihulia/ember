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

// ---- Audio clips ---------------------------------------------------------

fn dc_clip_project(f: impl FnOnce(&mut ember_engine::project::AudioClip)) -> Project {
    use std::sync::Arc;
    let mut p = Project::empty();
    p.bpm = 120.0; // 192 ticks/s, 1 bar = 2 s
    // 1 s of constant 0.5 at 44.1 kHz (engine runs at 48 kHz: resampled).
    let data = Arc::new(ember_dsp::sample::SampleData::mono(44100.0, vec![0.5; 44100]));
    let id = p.add_audio_clip("dc.wav".into(), data, 0, 384, 1);
    f(p.audio_clip_mut(id).unwrap());
    p
}

fn at(r: &ember_engine::render::Rendered, s: usize) -> f32 {
    r.left[s]
}

#[test]
fn audio_clip_plays_at_its_bar_resampled_and_routed() {
    let p = dc_clip_project(|_| {});
    assert_eq!(p.audio_clips[0].len, 192);
    assert_eq!(p.song_len_ticks(), 576);
    let r = render(&p, PlayMode::Song, 1, 0.0, 48000);
    assert_eq!(r.left.len(), 144000);
    assert!(r.left[..95990].iter().all(|x| x.abs() < 1e-6), "silent before the clip");
    let on = first_onset(&r.left, 0, 0.1).unwrap();
    assert!((on as i64 - 96000).abs() <= 2, "clip starts at {on}");
    assert!((at(&r, 120000) - 0.5).abs() < 1e-3, "unity gain, got {}", at(&r, 120000));
    assert!((r.right[120000] - 0.5).abs() < 1e-3);
    // Pattern mode does not play the arrangement.
    let r = render(&p, PlayMode::Pattern(p.patterns[0].id), 1, 0.0, 48000);
    assert!(r.left.iter().all(|x| x.abs() < 1e-6));
}

#[test]
fn audio_clip_gain_fades_trim_and_mute() {
    let r = render(&dc_clip_project(|c| c.gain_db = -6.0206), PlayMode::Song, 1, 0.0, 48000);
    assert!((at(&r, 120000) - 0.25).abs() < 1e-3);

    let r = render(&dc_clip_project(|c| c.fade_in = 0.5), PlayMode::Song, 1, 0.0, 48000);
    assert!((at(&r, 96000 + 12000) - 0.25).abs() < 2e-3, "half-way up the fade: {}", at(&r, 108000));
    assert!((at(&r, 96000 + 30000) - 0.5).abs() < 1e-3);

    let r = render(&dc_clip_project(|c| c.fade_out = 0.5), PlayMode::Song, 1, 0.0, 48000);
    assert!((at(&r, 144000 - 12000) - 0.25).abs() < 2e-3, "fade out: {}", at(&r, 132000));

    // Left trim by 0.5 s: the source runs out half-way through the clip.
    let r = render(&dc_clip_project(|c| c.offset = 0.5), PlayMode::Song, 1, 0.0, 48000);
    assert!((at(&r, 96000 + 20000) - 0.5).abs() < 1e-3);
    assert!(at(&r, 96000 + 26000).abs() < 1e-6);

    let r = render(&dc_clip_project(|c| c.mute = true), PlayMode::Song, 1, 0.0, 48000);
    assert!(r.left.iter().all(|x| x.abs() < 1e-6));

    // Routed into a muted insert -> silent.
    let mut p = dc_clip_project(|_| {});
    p.mixer[1].mute = true;
    let r = render(&p, PlayMode::Song, 1, 0.0, 48000);
    assert!(r.left.iter().all(|x| x.abs() < 1e-6));
}

#[test]
fn audio_clips_save_load_and_share_file_data() {
    let dir = std::env::temp_dir().join(format!("ember-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("loop.wav");
    let tone: Vec<f32> = (0..48000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    ember_engine::wav::write_wav(&wav, &tone, &tone, 48000).unwrap();
    let data = std::sync::Arc::new(ember_engine::wav::read_wav(&wav).unwrap());
    let mut p = Project::empty();
    p.add_audio_clip(wav.clone(), data.clone(), 0, 0, 1);
    p.add_audio_clip(wav.clone(), data, 1, 384, 2);
    let mut q = Project::from_json(&p.to_json()).unwrap();
    assert!(q.audio_clips.iter().all(|c| c.data.is_none()), "audio is not stored in the project file");
    assert!(q.resolve_samples().is_empty());
    let (a, b) = (q.audio_clips[0].data.clone().unwrap(), q.audio_clips[1].data.clone().unwrap());
    assert!(std::sync::Arc::ptr_eq(&a, &b), "one file loaded once");
    assert_eq!(a.frames(), 48000);
    // Old project files without audio clips still load.
    let old = p.to_json().replace("\"audio_clips\"", "\"_ignored\"");
    assert!(Project::from_json(&old).unwrap().audio_clips.is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

// ---- Recording support: loop region, count-in, metronome, monitoring -----

fn rim_song() -> (Project, u32) {
    use ember_engine::project::Clip;
    let mut p = Project::empty();
    p.bpm = 120.0; // 1 bar = 2 s = 96000 samples
    let rim = p.add_channel("Rim", Instrument::drum("rim"), 1);
    let pid = p.patterns[0].id;
    p.pattern_mut(pid).unwrap().toggle_step(rim, 0, 60);
    for bar in 0..4 {
        p.playlist.push(Clip { pattern: pid, track: 0, start: bar * 384, len: 384 });
    }
    p.resolve_samples();
    (p, rim)
}

fn run(e: &mut Engine, samples: usize) -> Vec<f32> {
    let mut l = vec![0.0; samples];
    let mut r = vec![0.0; samples];
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        e.render(cl, cr);
    }
    l
}

#[test]
fn loop_region_wraps_inside_the_song() {
    let (mut p, _) = rim_song();
    p.loop_region = Some((384, 768)); // bar 2 only
    let mut e = Engine::new(p, 48000.0);
    e.set_mode(PlayMode::Song);
    e.seek(384.0);
    e.play();
    let out = run(&mut e, 96000 * 2 + 1000);
    assert!(first_onset(&out, 0, 1e-4).unwrap() < 4);
    let again = first_onset(&out, 90000, 1e-4).unwrap();
    assert!((again as i64 - 96000).abs() <= 2, "looped back to bar 2 at {again}");
    assert!(e.position() >= 384.0 && e.position() < 768.0);
    // Stop returns to the loop start.
    e.stop();
    assert_eq!(e.position(), 384.0);
}

#[test]
fn recording_runs_past_the_song_end() {
    let (p, _) = rim_song(); // 4 bars = 8 s
    let mut e = Engine::new(p, 48000.0);
    e.set_mode(PlayMode::Song);
    e.set_recording(true);
    e.play();
    run(&mut e, 48000 * 9);
    assert!(e.position() > 4.0 * 384.0, "kept going: {}", e.position());
}

#[test]
fn count_in_delays_the_song_by_a_bar_with_clicks() {
    let (p, _) = rim_song();
    let mut silent = p.clone();
    silent.channels[0].mute = true;
    // With the rim muted, only clicks are heard during the count-in.
    let mut e = Engine::new(silent, 48000.0);
    e.set_mode(PlayMode::Song);
    e.play_with_count_in(1);
    assert!(e.counting_in());
    let out = run(&mut e, 96000);
    let beats: Vec<usize> = (0..4).map(|k| first_onset(&out, k * 24000, 1e-3).unwrap()).collect();
    for (k, b) in beats.iter().enumerate() {
        assert!((*b as i64 - k as i64 * 24000).abs() <= 256, "click {k} at {b}");
    }
    assert_eq!(e.position(), 0.0, "song has not moved during the count-in");
    // Then the song starts: the rim lands one bar (within one buffer) late.
    let mut e = Engine::new(p, 48000.0);
    e.set_mode(PlayMode::Song);
    e.play_with_count_in(1);
    let _ = run(&mut e, 96000);
    assert!(!e.counting_in());
    let out = run(&mut e, 2000);
    assert!(first_onset(&out, 0, 1e-4).unwrap() < 300);
}

#[test]
fn metronome_clicks_on_beats_only_when_enabled() {
    let mut p = Project::empty();
    p.bpm = 120.0;
    let pid = p.patterns[0].id;
    let mut e = Engine::new(p.clone(), 48000.0);
    e.set_mode(PlayMode::Pattern(pid));
    e.play();
    assert!(run(&mut e, 48000).iter().all(|x| x.abs() < 1e-6));
    let mut e = Engine::new(p, 48000.0);
    e.set_mode(PlayMode::Pattern(pid));
    e.set_metronome(true);
    e.play();
    let out = run(&mut e, 48000);
    assert!(first_onset(&out, 0, 1e-3).unwrap() < 4);
    let second = first_onset(&out, 20000, 1e-3).unwrap();
    assert!((second as i64 - 24000).abs() <= 2, "beat 2 at {second}");
    // Accent: bar downbeat is higher pitched, not louder; both audible.
    assert!(out.iter().fold(0.0f32, |m, x| m.max(x.abs())) < 0.35);
}

#[test]
fn input_monitoring_goes_through_the_track() {
    use ember_engine::project::InputSel;
    let mut p = Project::empty();
    p.mixer[2].input = InputSel::Right;
    p.mixer[2].monitor = true;
    let mut e = Engine::new(p.clone(), 48000.0);
    let inp_l = vec![0.9f32; 512];
    let inp_r = vec![0.25f32; 512];
    let (mut l, mut r) = (vec![0.0; 512], vec![0.0; 512]);
    e.render_io(&mut l, &mut r, &inp_l, &inp_r);
    assert!((l[400] - 0.25).abs() < 1e-3 && (r[400] - 0.25).abs() < 1e-3, "mono input 2 centered: {} {}", l[400], r[400]);
    // Monitor off -> nothing (even while armed).
    p.mixer[2].monitor = false;
    p.mixer[2].arm = true;
    let mut e = Engine::new(p, 48000.0);
    e.render_io(&mut l, &mut r, &inp_l, &inp_r);
    assert!(l.iter().all(|x| x.abs() < 1e-6));
}

#[test]
fn comping_picks_ranges_from_takes_with_short_fades() {
    use std::sync::Arc;
    let mut p = Project::empty();
    p.bpm = 120.0; // 192 ticks/s
    let take = |v: f32| Arc::new(ember_dsp::sample::SampleData::mono(48000.0, vec![v; 48000 * 2]));
    let a = p.add_audio_clip("a.wav".into(), take(0.2), 0, 0, 1);
    let b = p.add_audio_clip("b.wav".into(), take(0.6), 0, 0, 1);
    for (id, lane) in [(a, 0), (b, 1)] {
        let c = p.audio_clip_mut(id).unwrap();
        c.group = 7;
        c.lane = lane;
    }
    p.audio_clip_mut(a).unwrap().mute = true; // latest take (b) plays
    assert_eq!(p.group_lanes(7), 2);
    // Take A for the first second, B stays for the second.
    p.comp_select(7, 0, 0, 192);
    let r = render(&p, PlayMode::Song, 1, 0.0, 48000);
    assert!((r.left[24000] - 0.2).abs() < 1e-3, "first half from take A: {}", r.left[24000]);
    assert!((r.left[72000] - 0.6).abs() < 1e-3, "second half from take B: {}", r.left[72000]);
    // Exactly one clip audible at any time; boundary has a short dip, no overlap/click.
    let around: Vec<f32> = r.left[47000..49000].to_vec();
    assert!(around.iter().all(|x| *x <= 0.6 + 1e-3), "no doubled level at the seam");
    assert!(around.iter().any(|x| *x < 0.1), "short fade at the seam");
    // Re-comping the same range back to B removes A there.
    p.comp_select(7, 1, 0, 192);
    let r = render(&p, PlayMode::Song, 1, 0.0, 48000);
    assert!((r.left[24000] - 0.6).abs() < 1e-3);
    // Splits keep the audio continuous: offsets line up.
    let pieces: Vec<_> = p.audio_clips.iter().filter(|c| c.lane == 1).collect();
    for c in &pieces {
        assert!((c.offset - c.start as f64 / 192.0).abs() < 1e-9);
    }
    let r2 = Project::from_json(&p.to_json()).unwrap();
    assert_eq!(r2.audio_clips.iter().filter(|c| c.group == 7).count(), p.audio_clips.len());
}

#[test]
fn tune_on_a_vocal_track_keeps_it_on_the_beat() {
    use ember_dsp::effects::EffectKind;
    use std::sync::Arc;
    let mut p = Project::empty();
    p.bpm = 120.0;
    // A sung-ish tone (slightly sharp A) starting exactly on bar 2.
    let sr = 48000.0;
    let tone: Vec<f32> = (0..48000).map(|i| 0.4 * (i as f32 * 446.0 / sr * std::f32::consts::TAU).sin()).collect();
    p.add_audio_clip("vox.wav".into(), Arc::new(ember_dsp::sample::SampleData::mono(sr, tone)), 0, 384, 1);
    for kinds in [vec![EffectKind::Tune], vec![EffectKind::Clean], vec![EffectKind::Gate, EffectKind::Clean, EffectKind::Tune, EffectKind::DeEss]] {
        let mut q = p.clone();
        for k in &kinds {
            q.add_effect(1, *k);
        }
        let r = render(&q, PlayMode::Song, 1, 0.0, 48000);
        let on = first_onset(&r.left, 0, 0.05).unwrap();
        assert!((on as i64 - 96000).abs() < 300, "{kinds:?}: onset at {on} (expected ~96000)");
    }
}

#[test]
fn vocal_presets_are_clean_loud_and_on_the_beat() {
    use ember_dsp::effects::Scale;
    use ember_engine::presets::VocalPreset;
    use std::sync::Arc;
    let sr = 48000.0;
    // Vowel-ish "vocal": pulse train at 180 Hz with a phrase and a pause, plus light hiss.
    let mut ph = 0.0f32;
    let mut rng = ember_dsp::util::Rng::new(3);
    let vox: Vec<f32> = (0..(sr * 3.0) as usize)
        .map(|i| {
            let t = i as f32 / sr;
            ph += 180.0 / sr;
            let p = if ph >= 1.0 {
                ph -= 1.0;
                0.6
            } else {
                0.0
            };
            let on = (0.0..2.2).contains(&t);
            (if on { p } else { 0.0 }) + (rng.next_f32() - 0.5) * 0.002
        })
        .collect();
    for preset in VocalPreset::ALL {
        let mut p = Project::empty();
        p.bpm = 120.0;
        p.add_audio_clip("vox.wav".into(), Arc::new(ember_dsp::sample::SampleData::mono(sr, vox.clone())), 0, 384, 1);
        p.apply_vocal_preset(1, preset, 0, Scale::Minor);
        assert!(!p.mixer[1].effects.is_empty());
        let r = render(&p, PlayMode::Song, 1, 2.0, 48000);
        let peak = r.left.iter().chain(&r.right).fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(r.left.iter().all(|x| x.is_finite()), "{preset:?}");
        assert!(peak > 0.05 && peak < 1.5, "{preset:?}: peak {peak}");
        let on = first_onset(&r.left, 0, 0.02).unwrap();
        // The vowel's first pulse is at +266 samples; nothing may leak in before it.
        assert!((on as i64 - 96266).abs() < 64, "{preset:?}: onset at {on}");
        let pre = r.left[90000..96200].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(pre < 0.01, "{preset:?}: sound before the vocal ({pre})");
        // Survives save/load.
        let q = Project::from_json(&p.to_json()).unwrap();
        assert_eq!(q.mixer[1].effects.len(), p.mixer[1].effects.len());
    }
}

#[test]
fn pitch_edits_are_saved_and_rendered() {
    use ember_dsp::pitch_edit::{analyze, segment};
    let sr = 48000.0;
    // Pulse-train voice at A3 (220 Hz) for 1 s.
    let mut ph = 0.0f32;
    let vox: Vec<f32> = (0..48000)
        .map(|_| {
            ph += 220.0 / sr;
            if ph >= 1.0 {
                ph -= 1.0;
                0.5
            } else {
                0.0
            }
        })
        .collect();
    let dir = std::env::temp_dir().join(format!("ember-pitch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("vox.wav");
    ember_engine::wav::write_wav(&wav, &vox, &vox, 48000).unwrap();
    let data = std::sync::Arc::new(ember_engine::wav::read_wav(&wav).unwrap());
    let mut p = Project::empty();
    p.bpm = 120.0;
    let id = p.add_audio_clip(wav, data.clone(), 0, 0, 1);
    let mut notes = segment(&analyze(&data));
    assert_eq!(notes.len(), 1);
    notes[0].shift = 3.0; // A3 -> C4
    p.audio_clip_mut(id).unwrap().pitch_notes = notes;
    // Through a save/load round trip, then an offline render.
    let q = Project::from_json(&p.to_json()).unwrap();
    assert!(q.audio_clips[0].pitch_edited());
    let r = render(&q, PlayMode::Song, 1, 0.0, 48000);
    let out = ember_dsp::sample::SampleData::mono(sr, r.left[..48000].to_vec());
    let c = analyze(&out);
    let v: Vec<f32> = c.midi[10..90].iter().copied().filter(|m| *m > 0.0).collect();
    let mean = v.iter().sum::<f32>() / v.len() as f32;
    assert!((mean - 60.0).abs() < 0.15, "rendered pitch {mean}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn mastering_assistant_hits_the_loudness_target_under_the_ceiling() {
    use ember_engine::mastering::{assist, Target, CEILING_DBTP};
    let mut p = trap_demo();
    p.mixer[0].effects.clear(); // start from the bare mix
    for target in Target::ALL {
        let (chain, rep) = assist(&p, target);
        assert!(chain.len() >= 3);
        assert!((rep.after_lufs - target.lufs()).abs() < 0.5, "{target:?}: {:.2} LUFS ({rep:?})", rep.after_lufs);
        assert!(rep.after_tp <= CEILING_DBTP + 0.05, "{target:?}: true peak {:.2}", rep.after_tp);
        // Applying the chain to the project gives the same result in a normal render.
        let mut q = p.clone();
        q.mixer[0].effects = chain.into_iter().enumerate().map(|(i, params)| ember_engine::project::FxSlot { id: 5000 + i as u32, bypass: false, params }).collect();
        let r = render(&q, PlayMode::Song, 1, 1.0, 48000);
        let (l, tp) = ember_dsp::loudness::measure(&r.left, &r.right, 48000.0);
        assert!((l - target.lufs()).abs() < 0.5 && tp <= CEILING_DBTP + 0.05, "{l:.2} LUFS {tp:.2} dBTP");
    }
}

/// 4 bars of the demo beat (140 BPM) as a stereo 48 kHz sample.
fn demo_loop() -> (ember_dsp::sample::SampleData, f32) {
    let demo = trap_demo();
    let r = render(&demo, PlayMode::Song, 1, 0.0, 48000);
    let n = (16.0 * 60.0 / demo.bpm * 48000.0).round() as usize;
    let mut data = Vec::with_capacity(n * 2);
    for i in 0..n {
        data.push(r.left[i]);
        data.push(r.right[i]);
    }
    (ember_dsp::sample::SampleData { channels: 2, sample_rate: 48000.0, data }, demo.bpm)
}

#[test]
fn warp_fits_a_loop_to_the_project_tempo() {
    use ember_dsp::warp::{detect_bpm, onsets, WarpMode};
    use ember_engine::project::{ClipWarp, BAR_TICKS};
    use std::sync::Arc;
    let (lp, bpm0) = demo_loop();
    let got = detect_bpm(&lp).unwrap();
    assert!((got - bpm0).abs() < 0.2, "detected {got} for a {bpm0} BPM loop");
    let mono: Vec<f32> = lp.data.chunks(2).map(|f| (f[0] + f[1]) * 0.5).collect();
    let hits_in = onsets(&mono, 48000.0);
    assert!(hits_in.len() >= 16, "{} hits", hits_in.len());
    for (mode, tol) in [(WarpMode::Beats, 0.003), (WarpMode::Tonal, 0.015)] {
        for bpm in [100.0f32, 160.0] {
            let mut p = Project::empty();
            p.bpm = bpm;
            let id = p.add_audio_clip("loop.wav".into(), Arc::new(lp.clone()), 0, 0, 0);
            p.set_clip_warp(id, ClipWarp { on: true, mode, source_bpm: got, semitones: 0.0 });
            // 4 bars at any tempo.
            assert!((p.audio_clips[0].len as i64 - 4 * BAR_TICKS as i64).abs() <= 1, "len {}", p.audio_clips[0].len);
            let r = render(&p, PlayMode::Song, 1, 0.0, 48000);
            let out: Vec<f32> = r.left.iter().zip(&r.right).map(|(a, b)| (a + b) * 0.5).collect();
            let hits_out = onsets(&out, 48000.0);
            let s = (bpm0 / bpm) as f64;
            let mut missed = 0;
            for &h in &hits_in {
                let want = h as f64 * s / 48000.0;
                if !hits_out.iter().any(|&o| (o as f64 / 48000.0 - want).abs() < tol) {
                    missed += 1;
                }
            }
            // Onset detection itself is not perfect on a dense mix: allow a few misses.
            assert!(missed * 10 <= hits_in.len(), "{mode:?} at {bpm}: {missed} of {} hits off the grid", hits_in.len());
        }
    }
}

#[test]
fn split_warped_clip_plays_the_same() {
    use ember_dsp::warp::WarpMode;
    use ember_engine::project::ClipWarp;
    use std::sync::Arc;
    let (lp, bpm0) = demo_loop();
    let mut p = Project::empty();
    p.bpm = 120.0;
    let id = p.add_audio_clip("loop.wav".into(), Arc::new(lp), 0, 0, 0);
    p.set_clip_warp(id, ClipWarp { on: true, mode: WarpMode::Tonal, source_bpm: bpm0, semitones: 0.0 });
    let whole = render(&p, PlayMode::Song, 1, 0.0, 48000);
    let mid = p.audio_clips[0].len / 2 + 7;
    p.split_audio_clip(id, mid).unwrap();
    let split = render(&p, PlayMode::Song, 1, 0.0, 48000);
    let diff = whole.left.iter().zip(&split.left).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
    assert!(diff < 1e-4, "split changes the sound by {diff}");
}

#[test]
fn transpose_changes_pitch_not_timing_and_is_saved() {
    use ember_dsp::warp::WarpMode;
    use ember_engine::project::ClipWarp;
    use std::sync::Arc;
    let sr = 48000.0;
    let tone: Vec<f32> = (0..(2.0 * sr) as usize).map(|i| 0.5 * (std::f32::consts::TAU * 220.0 * i as f32 / sr).sin()).collect();
    let mut p = Project::empty();
    p.bpm = 120.0;
    let id = p.add_audio_clip("tone.wav".into(), Arc::new(ember_dsp::sample::SampleData::mono(sr, tone)), 0, 0, 0);
    let len = p.audio_clips[0].len;
    p.set_clip_warp(id, ClipWarp { on: false, mode: WarpMode::Tonal, source_bpm: 0.0, semitones: 7.0 });
    assert_eq!(p.audio_clips[0].len, len, "transpose keeps the length");
    let r = render(&p, PlayMode::Song, 1, 0.0, 48000);
    let seg = &r.left[24000..72000];
    let ups = seg.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32;
    let hz = ups / 1.0;
    let want = 220.0 * 2f32.powf(7.0 / 12.0);
    assert!((hz - want).abs() < 2.0, "{hz} Hz vs {want}");
    let q = Project::from_json(&p.to_json()).unwrap();
    assert_eq!(q.audio_clips[0].warp, p.audio_clips[0].warp);
}

#[test]
fn wave_synth_plays_in_a_pattern_with_tempo_synced_lfo() {
    use ember_dsp::instruments::wave::{presets, Lfo, LfoShape, ModDest, ModSlot, ModSource, WaveParams};
    use ember_engine::project::Note;
    for bpm in [140.0f32, 95.0] {
        let mut p = Project::empty();
        p.bpm = bpm;
        // LFO 1 (square, 1/8 note) gates the volume.
        let mut w = WaveParams::default();
        w.lfo[0] = Lfo { shape: LfoShape::Square, sync: true, beats: 0.5, retrig: true, hz: 1.0 };
        w.matrix[0] = ModSlot { source: ModSource::Lfo1, dest: ModDest::Volume, amount: 1.0 };
        w.amp_env.attack = 0.5;
        let ch = p.add_channel("Wave", Instrument::Wave(Box::new(w)), 0);
        let pid = p.patterns[0].id;
        p.pattern_mut(pid).unwrap().notes.entry(ch).or_default().push(Note { start: 0, len: 4 * 96, key: 60, vel: 1.0, slide: false });
        let q = Project::from_json(&p.to_json()).unwrap();
        assert!(matches!(q.channels[0].instrument, Instrument::Wave(_)), "saved and loaded");
        let r = render(&q, PlayMode::Pattern(pid), 1, 0.0, 48000);
        let win = 240;
        let env: Vec<f32> = r.left.chunks(win).map(|c| c.iter().fold(0.0f32, |m, v| m.max(v.abs()))).collect();
        let peak = env.iter().cloned().fold(0.0, f32::max);
        assert!(peak > 0.05, "plays");
        let rises: Vec<f32> = (1..env.len()).filter(|&i| env[i - 1] < 0.1 * peak && env[i] >= 0.1 * peak).map(|i| (i * win) as f32 / 48000.0).collect();
        let eighth = 30.0 / bpm;
        assert!(rises.len() >= 4, "{bpm}: {rises:?}");
        for w in rises.windows(2) {
            assert!((w[1] - w[0] - eighth).abs() < 0.012, "{bpm} BPM: gates every {:?}, want {eighth}", w[1] - w[0]);
        }
    }
    // Every preset survives a save/load round trip.
    for (name, w) in presets() {
        let mut p = Project::empty();
        p.add_channel(name, Instrument::Wave(Box::new(w.clone())), 0);
        let q = Project::from_json(&p.to_json()).unwrap();
        match &q.channels[0].instrument {
            Instrument::Wave(x) => assert_eq!(**x, w, "{name}"),
            _ => panic!(),
        }
    }
}

#[test]
fn glitch_follows_the_song_grid_and_loops() {
    use ember_dsp::effects::glitch::StepMode;
    use ember_dsp::effects::{EffectKind, EffectParams};
    use ember_dsp::instruments::synth::SynthParams;
    use ember_engine::project::Note;
    let mut p = Project::empty();
    p.bpm = 120.0; // 1/16 = 0.125 s = 6000 samples
    let t = p.add_mixer_track("Glitch");
    let mut sp = SynthParams::default();
    sp.amp_env.attack = 0.5;
    sp.amp_env.sustain = 1.0;
    let ch = p.add_channel("Pad", Instrument::Synth(sp), t);
    let pid = p.patterns[0].id;
    p.pattern_mut(pid).unwrap().notes.entry(ch).or_default().push(Note { start: 0, len: 384, key: 57, vel: 1.0, slide: false });
    let fx = p.add_effect(t, EffectKind::Glitch);
    let slot = p.mixer[t].effects.iter_mut().find(|f| f.id == fx).unwrap();
    if let EffectParams::Glitch(g) = &mut slot.params {
        for i in 4..8 {
            g.steps[i].mode = StepMode::Mute;
        }
    }
    let r = render(&p, PlayMode::Pattern(pid), 2, 0.0, 48000);
    let rms = |a: usize, b: usize| (r.left[a..b].iter().map(|v| v * v).sum::<f32>() / (b - a) as f32).sqrt();
    for lap in 0..2 {
        let o = lap * 16 * 6000;
        let open = rms(o + 1000, o + 23000);
        let muted = rms(o + 4 * 6000 + 500, o + 8 * 6000 - 100);
        let after = rms(o + 8 * 6000 + 1000, o + 12 * 6000);
        assert!(open > 0.02 && after > 0.02, "lap {lap}: plays ({open}, {after})");
        assert!(muted < open * 0.01, "lap {lap}: steps 5-8 muted ({muted} vs {open})");
    }
}

#[test]
fn chop_slices_a_loop_and_the_pattern_replays_it() {
    use ember_dsp::instruments::chop::{slice_by_transients, ChopParams};
    use ember_dsp::warp::onsets;
    use ember_engine::project::{ChopInstrument, SampleRef};
    let (lp, bpm0) = demo_loop();
    let dir = std::env::temp_dir().join(format!("ember_chop_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("loop.wav");
    let (l, r): (Vec<f32>, Vec<f32>) = lp.data.chunks(2).map(|f| (f[0], f[1])).unzip();
    ember_engine::wav::write_wav(&wav, &l, &r, 48000).unwrap();
    let mut p = Project::empty();
    p.bpm = bpm0;
    let slices = slice_by_transients(&lp, 0.5);
    assert!(slices.len() >= 12, "{} slices", slices.len());
    let ch = p.add_channel("Chop", Instrument::Chop(ChopInstrument { sample: Some(SampleRef::File(wav.clone())), params: ChopParams { slices, ..Default::default() }, data: None }), 0);
    assert!(p.resolve_samples().is_empty());
    let pid = p.patterns[0].id;
    let n = p.chop_to_pattern(ch, pid);
    assert!(n >= 12);
    // Saved and loaded with its slices and file.
    let mut q = Project::from_json(&p.to_json()).unwrap();
    assert!(q.resolve_samples().is_empty());
    let r = render(&q, PlayMode::Pattern(pid), 1, 0.0, 48000);
    let hits_in = onsets(&l, 48000.0);
    let hits_out = onsets(&r.left, 48000.0);
    let mut missed = 0;
    for h in &hits_in {
        if !hits_out.iter().any(|o| (*o as i64 - *h as i64).abs() < 48 * 4) {
            missed += 1;
        }
    }
    assert!(missed * 10 <= hits_in.len(), "{missed} of {} hits misplaced", hits_in.len());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn duplicated_audio_clip_plays_the_same_audio_later() {
    let mut p = dc_clip_project(|c| {
        c.offset = 0.25;
        c.len = 96;
        c.group = 5;
    });
    let id = p.audio_clips[0].id;
    let new = p.duplicate_audio_clip(id, 384 + 192).unwrap();
    let c = p.audio_clips.iter().find(|c| c.id == new).unwrap();
    assert_eq!((c.start, c.len, c.offset, c.group), (576, 96, 0.25, 0));
    assert!(c.data.is_some() && c.source.is_some(), "shares the loaded audio");
    let r = render(&p, PlayMode::Song, 1, 0.0, 48000);
    // 120 BPM: tick 576 = 3 s.
    assert!((r.left[3 * 48000 + 4000] - 0.5).abs() < 1e-3);
}

#[test]
fn send_feeds_a_reverb_bus_even_on_an_earlier_track() {
    let tail = |p: &Project| {
        let pid = p.patterns[0].id;
        let r = render(p, PlayMode::Pattern(pid), 1, 0.0, 48000);
        // Rim hit at 0; the dry sound is gone after 0.4 s, the reverb is not.
        r.left[19200..48000].iter().map(|x| x * x).sum::<f32>()
    };
    let mut p = Project::empty();
    p.bpm = 120.0;
    while p.mixer.len() < 4 {
        p.add_mixer_track("t");
    }
    let rim = p.add_channel("Rim", Instrument::drum("rim"), 3);
    let pid = p.patterns[0].id;
    p.pattern_mut(pid).unwrap().toggle_step(rim, 0, 60);
    let dry = tail(&p);
    // Bus on track 1, fed from track 3: track 3 must be processed first.
    let id = p.alloc_id();
    p.mixer[1].effects.push(ember_engine::project::FxSlot {
        id,
        bypass: false,
        params: ember_dsp::effects::EffectParams::Reverb(ember_dsp::effects::ReverbParams { mix: 1.0, ..Default::default() }),
    });
    assert!(p.set_send(3, 1, 0.0));
    assert!(!p.can_send(1, 3), "a send back would make a loop");
    assert!(!p.set_send(1, 3, 0.0));
    let wet = tail(&p);
    assert!(wet > dry * 100.0 + 1e-6, "reverb tail through the send: dry {dry} wet {wet}");
    // Soloing the source keeps its reverb bus audible.
    p.mixer[3].solo = true;
    let solo = tail(&p);
    assert!((solo - wet).abs() < wet * 0.01, "solo {solo} vs {wet}");
    // Save / load keeps the send.
    let q = Project::from_json(&p.to_json()).unwrap();
    assert_eq!(q.mixer[3].sends.len(), 1);
}

#[test]
fn removing_a_mixer_track_reroutes_everything() {
    let mut p = Project::empty();
    while p.mixer.len() < 5 {
        p.add_mixer_track("t");
    }
    let a = p.add_channel("A", Instrument::drum("rim"), 2);
    let b = p.add_channel("B", Instrument::drum("rim"), 4);
    let n = p.mixer.len();
    let bus = p.add_reverb_bus(Some(4));
    assert_eq!(bus, n, "the bus is added at the end");
    p.set_send(3, 2, -6.0);
    p.remove_mixer_track(2);
    let ch = |id| p.channels[p.channel_index(id).unwrap()].mixer_track;
    assert_eq!(ch(a), 0, "channel of the removed track goes to the master");
    assert_eq!(ch(b), 3, "later tracks shift down");
    assert!(p.mixer[2].sends.is_empty(), "send to the removed track is gone");
    assert_eq!(p.mixer[3].sends[0].to, bus - 1, "send to the bus follows it");
    assert_eq!(p.mixer_order(), (1..bus).collect::<Vec<_>>());
}

#[test]
fn stems_add_up_to_the_mix_before_the_master() {
    let mut p = trap_demo();
    let bus = p.add_reverb_bus(Some(2));
    assert!(bus > 2);
    // Reference: the full mix without the master chain.
    let mut dry = p.clone();
    dry.mixer[0].effects.clear();
    dry.mixer[0].volume_db = 0.0;
    let mix = render(&dry, PlayMode::Song, 1, 1.0, 48000);
    let mut calls = 0;
    let stems = ember_engine::render::render_stems(&p, PlayMode::Song, 1, 1.0, 48000, |_, _| calls += 1);
    assert_eq!(calls, p.mixer.len());
    assert!(stems.len() >= 3, "{} stems", stems.len());
    assert!(stems.iter().any(|s| s.track == bus), "the reverb bus is its own stem");
    let mut sum = vec![0f32; mix.left.len()];
    for s in &stems {
        assert_eq!(s.audio.left.len(), mix.left.len());
        for (a, b) in sum.iter_mut().zip(&s.audio.left) {
            *a += b;
        }
    }
    let err = sum.iter().zip(&mix.left).fold(0f32, |m, (a, b)| m.max((a - b).abs()));
    let peak = mix.left.iter().fold(0f32, |m, x| m.max(x.abs()));
    assert!(err < peak * 1e-3, "stems sum differs from the mix by {err} (peak {peak})");
    assert!(ember_engine::render::stem_file_name(&stems[0]).ends_with(".wav"));
}

#[test]
fn muted_playlist_row_is_silent_and_saved() {
    let mut p = trap_demo();
    let energy = |p: &Project| render(p, PlayMode::Song, 1, 0.0, 48000).left.iter().map(|x| x * x).sum::<f32>();
    let full = energy(&p);
    let used: Vec<usize> = p.playlist.iter().map(|c| c.track).collect();
    for &r in &used {
        p.row_mut(r).mute = true;
    }
    assert!(energy(&p) < full * 1e-6, "all rows muted -> silence");
    p.row_mut(used[0]).name = "Drums".into();
    let q = Project::from_json(&p.to_json()).unwrap();
    assert_eq!(q.row_name(used[0]), "Drums");
    assert!(q.row_muted(used[0]));
    assert_eq!(Project::empty().row_name(2), "Track 3");
    // Unmuting one row brings back only part of the song.
    p.row_mut(used[0]).mute = false;
    let part = energy(&p);
    assert!(part > 0.0 && part <= full * 1.01);
}

#[test]
fn duplicate_and_delete_patterns() {
    let mut p = trap_demo();
    let first = p.patterns[0].id;
    let n = p.patterns.len();
    let copy = p.duplicate_pattern(first).unwrap();
    assert_eq!(p.patterns.len(), n + 1);
    assert_eq!(p.patterns[1].id, copy, "copy right after the original");
    assert_eq!(p.patterns[1].notes, p.patterns[0].notes);
    assert_eq!(p.patterns[1].name, format!("{} 2", p.patterns[0].name));
    let clips = p.playlist.iter().filter(|c| c.pattern == first).count();
    assert!(clips > 0);
    let before = p.playlist.len();
    let next = p.remove_pattern(first).unwrap();
    assert_eq!(next, copy);
    assert_eq!(p.playlist.len(), before - clips, "its clips are gone too");
    let mut one = Project::empty();
    let only = one.patterns[0].id;
    assert!(one.remove_pattern(only).is_none(), "the last pattern stays");
}

#[test]
fn browser_preview_plays_once_at_the_right_speed() {
    let mut e = Engine::new(Project::empty(), 48000.0);
    // 0.1 s of DC at 24 kHz = 4800 output frames at 48 kHz.
    let s = std::sync::Arc::new(ember_dsp::sample::SampleData::mono(24000.0, vec![0.8; 2400]));
    e.preview(Some(s.clone()));
    let mut l = vec![0.0; 9600];
    let mut r = vec![0.0; 9600];
    e.render(&mut l, &mut r);
    let len = l.iter().rposition(|x| x.abs() > 1e-3).unwrap() + 1;
    assert!((len as i64 - 4800).abs() <= 4, "plays {len} frames");
    assert!((l[100] - 0.4).abs() < 1e-3, "-6 dB: {}", l[100]);
    assert_eq!(std::sync::Arc::strong_count(&s), 1, "engine let go of it when done");
    e.preview(Some(s));
    e.preview(None);
    let mut l = vec![0.0; 256];
    let mut r = vec![0.0; 256];
    e.render(&mut l, &mut r);
    assert!(l.iter().all(|x| *x == 0.0), "stop works");
}

#[test]
fn reads_flac_and_aiff_like_the_wav() {
    use ember_engine::wav::{is_audio_file, read_audio};
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let wav = read_audio(&dir.join("tone440.wav")).unwrap();
    assert_eq!((wav.channels, wav.sample_rate as u32, wav.frames()), (2, 44100, 11025));
    for f in ["tone440.flac", "tone440.aiff"] {
        let p = dir.join(f);
        assert!(is_audio_file(&p));
        let d = read_audio(&p).unwrap();
        assert_eq!((d.channels, d.sample_rate as u32), (2, 44100), "{f}");
        assert!(d.frames() >= 11025 && d.frames() < 11025 + 4096, "{f}: {} frames", d.frames());
        let err = wav.data.iter().zip(&d.data).fold(0f32, |m, (a, b)| m.max((a - b).abs()));
        assert!(err < 1e-4, "{f}: lossless, differs by {err}");
    }
    assert!(read_audio(&dir.join("missing.mp3")).is_err());
    assert!(!is_audio_file(std::path::Path::new("notes.txt")));
}

#[test]
fn imported_loops_get_warp_guessed() {
    use ember_engine::project::{bpm_from_name, guess_warp};
    assert_eq!(bpm_from_name("Drums 90 BPM"), Some(90.0));
    assert_eq!(bpm_from_name("loop_140bpm_Cmin"), Some(140.0));
    assert_eq!(bpm_from_name("keys-92.5-bpm"), Some(92.5));
    assert_eq!(bpm_from_name("808 kick"), None);
    assert_eq!(bpm_from_name("BPM test 3"), None);
    let (lp, bpm) = demo_loop();
    // Tempo from the name wins; drum words pick Beats mode.
    let w = guess_warp("Drum loop 100 BPM", &lp).unwrap();
    assert!(w.on && w.source_bpm == 100.0 && w.mode == ember_dsp::warp::WarpMode::Beats);
    // No tempo in the name: detected, and the loop is whole bars long.
    let w = guess_warp("my loop", &lp).unwrap();
    assert!((w.source_bpm - bpm).abs() < 1.0, "detected {}", w.source_bpm);
    assert_eq!(w.mode, ember_dsp::warp::WarpMode::Tonal);
    // A one-shot stays as it is.
    let shot = ember_dsp::sample::SampleData::mono(48000.0, vec![0.1; 24000]);
    assert!(guess_warp("kick 120 bpm", &shot).is_none());
    // Not whole bars: no guess.
    let n = lp.frames() * 7 / 10;
    let cut = ember_dsp::sample::SampleData { channels: 2, sample_rate: 48000.0, data: lp.data[..n * 2].to_vec() };
    assert!(guess_warp("my loop", &cut).is_none());
}

#[test]
fn song_key_is_saved_and_old_projects_have_none() {
    let mut p = Project::empty();
    assert_eq!(p.scale, ember_dsp::effects::Scale::Chromatic);
    p.key = 9;
    p.scale = ember_dsp::effects::Scale::Minor;
    let back = Project::from_json(&p.to_json()).unwrap();
    assert_eq!((back.key, back.scale), (9, ember_dsp::effects::Scale::Minor));
    // A project saved before keys existed opens with no scale.
    let mut v: serde_json::Value = serde_json::from_str(&p.to_json()).unwrap();
    v.as_object_mut().unwrap().remove("key");
    v.as_object_mut().unwrap().remove("scale");
    let old = Project::from_json(&v.to_string()).unwrap();
    assert_eq!((old.key, old.scale), (0, ember_dsp::effects::Scale::Chromatic));
}
