//! Make a demo project with audio clips: renders the demo's melody pattern to a
//! WAV and places it on the playlist (trimmed, faded, split).
//! Run: cargo run -p ember-engine --example audio_demo -- <out-dir>

use std::sync::Arc;

use ember_engine::project::BAR_TICKS;
use ember_engine::render::render;
use ember_engine::PlayMode;

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "renders".into()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut p = ember_engine::demo::trap_demo();
    let melody = p.patterns.iter().find(|x| x.name.contains("Melody")).map(|x| x.id).unwrap_or(p.patterns[0].id);
    let r = render(&p, PlayMode::Pattern(melody), 2, 1.0, 48000);
    let wav = dir.join("melody_bounce.wav");
    ember_engine::wav::write_wav(&wav, &r.left, &r.right, 48000).unwrap();
    let data = Arc::new(ember_engine::wav::read_wav(&wav).unwrap());
    let row = p.playlist.iter().map(|c| c.track).max().unwrap_or(0) + 1;
    let a = p.add_audio_clip(wav.clone(), data.clone(), row, 2 * BAR_TICKS, 5);
    let b = p.add_audio_clip(wav.clone(), data.clone(), row + 1, 6 * BAR_TICKS, 6);
    if let Some(c) = p.audio_clip_mut(a) {
        c.fade_in = 0.4;
        c.gain_db = -3.0;
    }
    if let Some(c) = p.audio_clip_mut(b) {
        c.offset = 1.0;
        c.len /= 2;
        c.fade_out = 0.8;
    }
    // Three "takes" of the bounce, comped: take 1, then take 3, then take 2.
    let trow = row + 2;
    let group = p.alloc_id();
    let wav = dir.join("melody_bounce.wav");
    for lane in 0..3u32 {
        let id = p.add_audio_clip(wav.clone(), data.clone(), trow, 2 * BAR_TICKS, 7);
        let c = p.audio_clip_mut(id).unwrap();
        c.group = group;
        c.lane = lane;
        c.gain_db = -2.0 * lane as f32;
        c.name = format!("Vox take {}", lane + 1);
        c.mute = lane != 2;
    }
    p.comp_select(group, 0, 2 * BAR_TICKS, 3 * BAR_TICKS);
    p.comp_select(group, 1, 4 * BAR_TICKS, 5 * BAR_TICKS);
    p.playlist_rows = p.playlist_rows.max(trow + 2);
    p.mixer[7].name = "Vox".into();
    let tune = p.add_effect(7, ember_dsp::effects::EffectKind::Tune);
    let _ = tune;
    p.add_effect(7, ember_dsp::effects::EffectKind::Comp);
    p.loop_region = Some((2 * BAR_TICKS, 4 * BAR_TICKS));
    let out = dir.join("audio_demo.ember");
    p.save(&out).unwrap();
    let check = render(&p, PlayMode::Song, 1, 0.0, 48000);
    let peak = check.left.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    println!("saved {} (song peak {peak:.3})", out.display());
}
