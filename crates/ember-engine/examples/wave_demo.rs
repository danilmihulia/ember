//! Listening test for Ember Wave: every preset plays a short phrase at 140 BPM.
//! Writes renders/wave_<preset>.wav.
use ember_dsp::instruments::wave::presets;
use ember_engine::project::{Instrument, Note, Project};
use ember_engine::render::render;
use ember_engine::PlayMode;

fn main() {
    std::fs::create_dir_all("renders").unwrap();
    for (name, w) in presets() {
        let mut p = Project::empty();
        p.bpm = 140.0;
        let ch = p.add_channel(name, Instrument::Wave(Box::new(w.clone())), 0);
        let pid = p.patterns[0].id;
        p.pattern_mut(pid).unwrap().steps = 32;
        let low = name.contains("bass");
        // C minor phrase (bass an octave+ lower); chords for pads/keys.
        let base: u8 = if low { 36 } else { 60 };
        let phrase: [(u32, u32, i8); 6] = [(0, 6, 0), (6, 2, 3), (8, 8, 7), (16, 4, 10), (20, 4, 8), (24, 8, 7)];
        let notes = p.pattern_mut(pid).unwrap().notes.entry(ch).or_default();
        for (st, len, off) in phrase {
            notes.push(Note { start: st * 24, len: len * 24, key: (base as i8 + off) as u8, vel: 0.85, slide: w.mono && st > 0 });
            if name.contains("pad") || name.contains("Organ") {
                notes.push(Note { start: st * 24, len: len * 24, key: (base as i8 + off + 3) as u8, vel: 0.7, slide: false });
                notes.push(Note { start: st * 24, len: len * 24, key: (base as i8 + off + 7) as u8, vel: 0.7, slide: false });
            }
        }
        let r = render(&p, PlayMode::Pattern(pid), 1, 1.5, 48000);
        let (lufs, tp) = ember_dsp::loudness::measure(&r.left, &r.right, 48000.0);
        let file = format!("renders/wave_{}.wav", name.to_lowercase().replace(' ', "_"));
        ember_engine::wav::write_wav(std::path::Path::new(&file), &r.left, &r.right, 48000).unwrap();
        println!("{file}: {lufs:.1} LUFS, {tp:.1} dBTP");
    }
}
