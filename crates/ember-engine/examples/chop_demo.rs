//! Listening test for Ember Chop: the demo beat sliced at its hits, replayed
//! as-is, flipped (slices rearranged) and pitched down. Writes renders/chop_*.wav.
use ember_dsp::instruments::chop::{slice_by_transients, snap_to_zero, ChopParams};
use ember_engine::demo::trap_demo;
use ember_engine::project::{ChopInstrument, Instrument, Note, Project, SampleRef};
use ember_engine::render::render;
use ember_engine::PlayMode;

fn main() {
    std::fs::create_dir_all("renders").unwrap();
    let demo = trap_demo();
    let r = render(&demo, PlayMode::Song, 1, 0.0, 48000);
    let n = (16.0 * 60.0 / demo.bpm * 48000.0) as usize;
    let wav = std::path::PathBuf::from("renders/chop_source.wav");
    ember_engine::wav::write_wav(&wav, &r.left[..n], &r.right[..n], 48000).unwrap();
    let data = ember_engine::wav::read_wav(&wav).unwrap();
    let mut slices = slice_by_transients(&data, 0.5);
    snap_to_zero(&data, &mut slices);
    println!("{} slices", slices.len());
    for (name, pitch, flip) in [("replay", 0.0f32, false), ("flip", 0.0, true), ("pitched_down", -4.0, true)] {
        let mut p = Project::empty();
        p.bpm = if pitch < 0.0 { demo.bpm * 2f32.powf(pitch / 12.0) } else { demo.bpm };
        let ch = p.add_channel("Chop", Instrument::Chop(ChopInstrument { sample: Some(SampleRef::File(wav.clone())), params: ChopParams { slices: slices.clone(), pitch, ..Default::default() }, data: None }), 0);
        p.resolve_samples();
        let pid = p.patterns[0].id;
        p.chop_to_pattern(ch, pid);
        if flip {
            // Classic flip: keep the rhythm, shuffle which slice plays where.
            let notes = p.pattern_mut(pid).unwrap().notes.get_mut(&ch).unwrap();
            let k = notes.len();
            let order: Vec<u8> = (0..k).map(|i| notes[(i * 7 + 3) % k].key).collect();
            for (nt, key) in notes.iter_mut().zip(order) {
                *nt = Note { key, ..*nt };
            }
        }
        let out = render(&p, PlayMode::Pattern(pid), 2, 0.5, 48000);
        let file = format!("renders/chop_{name}.wav");
        ember_engine::wav::write_wav(std::path::Path::new(&file), &out.left, &out.right, 48000).unwrap();
        println!("{file}");
    }
}
