//! Listening test for Ember Glitch: the demo beat through every pattern
//! (on the master). Writes renders/glitch_<pattern>.wav.
use ember_dsp::effects::glitch::patterns;
use ember_dsp::effects::EffectParams;
use ember_engine::demo::trap_demo;
use ember_engine::project::FxSlot;
use ember_engine::render::render;
use ember_engine::PlayMode;

fn main() {
    std::fs::create_dir_all("renders").unwrap();
    for (name, g) in patterns() {
        let mut p = trap_demo();
        let id = p.alloc_id();
        p.mixer[0].effects.insert(0, FxSlot { id, bypass: false, params: EffectParams::Glitch(g) });
        let r = render(&p, PlayMode::Song, 1, 1.0, 48000);
        let n = r.left.len().min(48000 * 14);
        let file = format!("renders/glitch_{}.wav", name.to_lowercase().replace([' ', '-'], "_"));
        ember_engine::wav::write_wav(std::path::Path::new(&file), &r.left[..n], &r.right[..n], 48000).unwrap();
        let (lufs, tp) = ember_dsp::loudness::measure(&r.left[..n], &r.right[..n], 48000.0);
        println!("{file}: {lufs:.1} LUFS, {tp:.1} dBTP");
    }
}
