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
    p.render_clip_edits();
    render_prepared(p, mode, loops, tail_seconds, sample_rate, None)
}

fn render_prepared(p: Project, mode: PlayMode, loops: u32, tail_seconds: f32, sample_rate: u32, stem: Option<usize>) -> Rendered {
    let len_ticks = match mode {
        PlayMode::Song => p.song_len_ticks() as f64,
        PlayMode::Pattern(id) => p.pattern(id).map(|x| x.len_ticks()).unwrap_or(0) as f64 * loops.max(1) as f64,
    };
    let seconds = len_ticks / p.ticks_per_second();
    let mut engine = Engine::new(p, sample_rate as f32);
    engine.set_stem(stem);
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

/// One exported stem.
pub struct Stem {
    /// Mixer track (0 = sounds routed straight to the master).
    pub track: usize,
    pub name: String,
    pub audio: Rendered,
}

/// Render every mixer track that makes sound as its own stereo file: after
/// the track's effects and fader, without the master chain, so the stems
/// added together give the mix as it enters the master. Silent tracks are
/// skipped. `progress(done, total)` is called after each track.
pub fn render_stems(project: &Project, mode: PlayMode, loops: u32, tail_seconds: f32, sample_rate: u32, mut progress: impl FnMut(usize, usize)) -> Vec<Stem> {
    let mut p = project.clone();
    p.resolve_samples();
    p.render_clip_edits();
    if let Some(m) = p.mixer.first_mut() {
        m.effects.clear();
        m.volume_db = 0.0;
        m.pan = 0.0;
        m.mute = false;
    }
    let total = p.mixer.len();
    let mut out = vec![];
    for t in 0..total {
        let audio = render_prepared(p.clone(), mode, loops, tail_seconds, sample_rate, Some(t));
        let peak = audio.left.iter().chain(&audio.right).fold(0f32, |m, x| m.max(x.abs()));
        if peak > 1e-5 {
            let name = if t == 0 { "Master direct".to_string() } else { p.mixer[t].name.clone() };
            out.push(Stem { track: t, name, audio });
        }
        progress(t + 1, total);
    }
    out
}

/// File-name-safe version of a stem: "03 Vox.wav".
pub fn stem_file_name(stem: &Stem) -> String {
    let clean: String = stem.name.chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' { c } else { '_' }).collect();
    format!("{:02} {}.wav", stem.track, clean.trim())
}
