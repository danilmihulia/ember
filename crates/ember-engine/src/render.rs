//! Offline (faster than realtime) rendering.

use crate::engine::{Engine, PlayMode};
use crate::project::Project;

pub struct Rendered {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    pub sample_rate: u32,
}

/// Render the song arrangement (or a looped pattern) plus a reverb/delay tail.
pub fn render(project: &Project, mode: PlayMode, loops: u32, tail_seconds: f32, sample_rate: u32) -> Rendered {
    let mut p = project.clone();
    p.resolve_samples();
    p.render_pitch_edits();
    let len_ticks = match mode {
        PlayMode::Song => p.song_len_ticks() as f64,
        PlayMode::Pattern(id) => p.pattern(id).map(|x| x.len_ticks()).unwrap_or(0) as f64 * loops.max(1) as f64,
    };
    let seconds = len_ticks / p.ticks_per_second();
    let mut engine = Engine::new(p, sample_rate as f32);
    engine.set_mode(mode);
    engine.play();
    let music = (seconds * sample_rate as f64).round() as usize;
    let tail = (tail_seconds.max(0.0) * sample_rate as f32) as usize;
    let mut left = vec![0.0; music + tail];
    let mut right = vec![0.0; music + tail];
    engine.render(&mut left[..music], &mut right[..music]);
    engine.pause(); // stop sequencing, let notes release
    engine.render(&mut left[music..], &mut right[music..]);
    Rendered { left, right, sample_rate }
}

pub fn render_to_wav(project: &Project, mode: PlayMode, loops: u32, path: &std::path::Path) -> Result<Rendered, String> {
    let r = render(project, mode, loops, 2.0, 48000);
    crate::wav::write_wav(path, &r.left, &r.right, r.sample_rate)?;
    Ok(r)
}
