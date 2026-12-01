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
    p.apply_vocal_preset(7, ember_engine::presets::VocalPreset::RapLead, 0, ember_dsp::effects::Scale::Minor);
    p.loop_region = Some((2 * BAR_TICKS, 4 * BAR_TICKS));
    // A synthetic sung phrase with Ember Pitch edits (note 2 moved up, note 3 flattened).
    let sr = 48000.0f32;
    let mut ph = 0.0f32;
    let sung: Vec<f32> = (0..(sr * 3.0) as usize)
        .map(|i| {
            let t = i as f32 / sr;
            let m = if t < 0.7 { 60.3 } else if t < 1.4 { 62.6 } else if t < 1.6 { 0.0 } else { 63.0 + 0.45 * (t * 5.5 * std::f32::consts::TAU).sin() };
            if m == 0.0 {
                return 0.0;
            }
            ph += 440.0 * 2f32.powf((m - 69.0) / 12.0) / sr;
            if ph >= 1.0 {
                ph -= 1.0;
                0.4
            } else {
                0.0
            }
        })
        .collect();
    let sung_wav = dir.join("sung_phrase.wav");
    ember_engine::wav::write_wav(&sung_wav, &sung, &sung, 48000).unwrap();
    let sung_data = Arc::new(ember_engine::wav::read_wav(&sung_wav).unwrap());
    let vid = p.add_audio_clip(sung_wav, sung_data.clone(), row + 4, 10 * BAR_TICKS, 7);
    let mut notes = ember_dsp::pitch_edit::segment(&ember_dsp::pitch_edit::analyze(&sung_data));
    if notes.len() >= 3 {
        notes[0].shift = (notes[0].center).round() - notes[0].center;
        notes[1].shift = 63.0 - notes[1].center;
        notes[2].flatten = 1.0;
    }
    p.audio_clip_mut(vid).unwrap().pitch_notes = notes;
    // A drum loop made at 100 BPM, warped to the project tempo (Beats mode).
    {
        let mut slow = ember_engine::demo::trap_demo();
        slow.bpm = 100.0;
        let drums = slow.patterns.iter().find(|x| x.name.contains("Drum")).map(|x| x.id).unwrap_or(slow.patterns[0].id);
        let r = render(&slow, PlayMode::Pattern(drums), 2, 0.0, 48000);
        let n = (8.0 * 60.0 / 100.0 * 48000.0) as usize;
        let wav = dir.join("drum_loop_100bpm.wav");
        ember_engine::wav::write_wav(&wav, &r.left[..n], &r.right[..n], 48000).unwrap();
        let d = Arc::new(ember_engine::wav::read_wav(&wav).unwrap());
        let bpm = ember_dsp::warp::detect_bpm(&d).unwrap_or(100.0);
        let id = p.add_audio_clip(wav, d, row + 5, 12 * BAR_TICKS, 0);
        p.set_clip_warp(id, ember_engine::project::ClipWarp { on: true, mode: ember_dsp::warp::WarpMode::Beats, source_bpm: bpm, semitones: 0.0 });
        let c = p.audio_clip_mut(id).unwrap();
        c.gain_db = -8.0;
        c.name = "Drum loop 100 BPM".into();
    }
    p.playlist_rows = p.playlist_rows.max(row + 7);
    // Ember EQ on the 808: tighten the low end, tame boom with a dynamic band.
    {
        use ember_dsp::effects::{BandKind, EffectParams, EmberEqParams, EqBand};
        let mut e = EmberEqParams::default();
        e.bands[0] = EqBand { on: true, kind: BandKind::LowCut, freq: 28.0, slope: 48, q: 0.707, ..Default::default() };
        e.bands[2] = EqBand { on: true, kind: BandKind::Bell, freq: 70.0, gain: -4.0, q: 1.4, dynamic: true, threshold: -18.0, ..Default::default() };
        e.bands[4] = EqBand { on: true, kind: BandKind::Bell, freq: 900.0, gain: 3.0, q: 1.2, ..Default::default() };
        e.bands[7] = EqBand { on: true, kind: BandKind::HighCut, freq: 6000.0, slope: 24, q: 0.707, ..Default::default() };
        let id = p.alloc_id();
        p.mixer[4].effects.insert(0, ember_engine::project::FxSlot { id, bypass: false, params: EffectParams::EmberEq(e) });
    }
    // An Ember Wave channel (wavetable synth) with the wobble bass preset.
    {
        let w = ember_dsp::instruments::wave::presets().into_iter().find(|(n, _)| *n == "Wobble bass").unwrap().1;
        p.add_channel("Wave wobble", ember_engine::project::Instrument::Wave(Box::new(w)), 0);
    }
    // Ember Glitch on the drum bus with the "Chopped" pattern.
    {
        let g = ember_dsp::effects::glitch::patterns().into_iter().find(|(n, _)| *n == "Chopped").unwrap().1;
        let id = p.alloc_id();
        p.mixer[1].effects.push(ember_engine::project::FxSlot { id, bypass: false, params: ember_dsp::effects::EffectParams::Glitch(g) });
    }
    // Ember Lo-Fi on the melody bus ("Dusty vinyl").
    {
        let l = ember_dsp::effects::lofi::presets().into_iter().find(|(n, _)| *n == "Dusty vinyl").unwrap().1;
        let id = p.alloc_id();
        p.mixer[5].effects.push(ember_engine::project::FxSlot { id, bypass: false, params: ember_dsp::effects::EffectParams::LoFi(l) });
    }
    // Ember Chop: the melody bounce sliced at its notes.
    {
        let mut sl = ember_dsp::instruments::chop::slice_by_transients(&data, 0.5);
        ember_dsp::instruments::chop::snap_to_zero(&data, &mut sl);
        let ci = ember_engine::project::ChopInstrument { sample: Some(ember_engine::project::SampleRef::File(dir.join("melody_bounce.wav"))), params: ember_dsp::instruments::chop::ChopParams { slices: sl, ..Default::default() }, data: None };
        p.add_channel("Melody chop", ember_engine::project::Instrument::Chop(ci), 0);
        p.resolve_samples();
    }
    // Name the playlist rows after what plays on them.
    for r in 0..p.playlist_rows {
        let name = p.playlist.iter().find(|c| c.track == r).and_then(|c| p.pattern(c.pattern)).map(|pt| pt.name.clone())
            .or_else(|| p.audio_clips.iter().find(|c| c.track == r).map(|c| c.name.trim_end_matches(char::is_numeric).trim().trim_end_matches("take").trim().to_string()));
        if let Some(n) = name {
            p.row_mut(r).name = n;
        }
    }
    // Shared reverb bus fed by the vocal and the melody.
    let bus = p.add_reverb_bus(Some(7));
    p.set_send(5, bus, -14.0);
    let out = dir.join("audio_demo.ember");
    p.save(&out).unwrap();
    let check = render(&p, PlayMode::Song, 1, 0.0, 48000);
    let peak = check.left.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    println!("saved {} (song peak {peak:.3})", out.display());
}
