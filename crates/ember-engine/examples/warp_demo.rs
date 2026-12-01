//! Listening test for warp: the demo beat (140 BPM) fitted to other tempos and
//! transposed. Writes renders/warp_*.wav.
use std::sync::Arc;

use ember_dsp::warp::{detect_bpm, WarpMode};
use ember_engine::demo::trap_demo;
use ember_engine::project::{ClipWarp, Project};
use ember_engine::render::render;
use ember_engine::PlayMode;

fn main() {
    let demo = trap_demo();
    let r = render(&demo, PlayMode::Song, 1, 0.0, 48000);
    let n = (16.0 * 60.0 / demo.bpm * 48000.0).round() as usize;
    let data: Vec<f32> = (0..n).flat_map(|i| [r.left[i], r.right[i]]).collect();
    let lp = Arc::new(ember_dsp::sample::SampleData { channels: 2, sample_rate: 48000.0, data });
    let bpm0 = detect_bpm(&lp).unwrap_or(demo.bpm);
    println!("detected {bpm0} BPM (demo is {})", demo.bpm);
    std::fs::create_dir_all("renders").unwrap();
    let cases = [("original", 140.0, WarpMode::Tonal, 0.0), ("100bpm_tonal", 100.0, WarpMode::Tonal, 0.0), ("100bpm_beats", 100.0, WarpMode::Beats, 0.0), ("170bpm_beats", 170.0, WarpMode::Beats, 0.0), ("plus3_semitones", 140.0, WarpMode::Tonal, 3.0)];
    for (name, bpm, mode, semi) in cases {
        let mut p = Project::empty();
        p.bpm = bpm;
        let id = p.add_audio_clip("loop.wav".into(), lp.clone(), 0, 0, 0);
        p.set_clip_warp(id, ClipWarp { on: true, mode, source_bpm: bpm0, semitones: semi });
        let t = std::time::Instant::now();
        let out = render(&p, PlayMode::Song, 1, 0.0, 48000);
        let path = format!("renders/warp_{name}.wav");
        ember_engine::wav::write_wav(std::path::Path::new(&path), &out.left, &out.right, 48000).unwrap();
        let (lufs, tp) = ember_dsp::loudness::measure(&out.left, &out.right, 48000.0);
        println!("{path}: {:.1} s, {lufs:.1} LUFS, {tp:.1} dBTP, rendered in {:.2} s", out.left.len() as f32 / 48000.0, t.elapsed().as_secs_f32());
    }
}
