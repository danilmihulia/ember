//! Render the built-in demo beat: `cargo run -p ember-engine --example render_demo -- out.wav`
use ember_engine::{demo::trap_demo, render::render_to_wav, PlayMode};

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| "ember-demo.wav".into());
    let p = trap_demo();
    let t = std::time::Instant::now();
    let r = render_to_wav(&p, PlayMode::Song, 1, std::path::Path::new(&path)).expect("render");
    let secs = r.left.len() as f32 / r.sample_rate as f32;
    let peak = r.left.iter().chain(&r.right).fold(0f32, |a, &b| a.max(b.abs()));
    println!("{path}: {secs:.1}s audio rendered in {:.2}s, peak {:.2} dBFS", t.elapsed().as_secs_f32(), 20.0 * peak.log10());
}
