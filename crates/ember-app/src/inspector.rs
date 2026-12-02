//! Right-hand inspector: instrument parameters for the selected channel,
//! or the effect chain of the selected mixer track.

use eframe::egui::{self, RichText};
use ember_dsp::effects::{CompParams, DelayParams, DelaySync, EffectKind, EffectParams, EqParams, LimiterParams, ReverbParams, SatMode, SatParams};
use ember_dsp::env::AdsrParams;
use ember_dsp::instruments::{bass808::Bass808Params, drum::DrumParams, synth::SynthParams};
use ember_dsp::osc::Wave;
use ember_engine::project::{Instrument, SampleRef};

use crate::app::{EmberApp, Selection};
use crate::theme;
use crate::widgets::{param, param_int, param_log, toggle};

pub fn show(app: &mut EmberApp, ui: &mut egui::Ui) {
    match app.selection {
        Selection::Channel(id) => channel(app, ui, id),
        Selection::Track(t) => track(app, ui, t),
        Selection::Audio(id) => audio_clip(app, ui, id),
    }
}

fn audio_clip(app: &mut EmberApp, ui: &mut egui::Ui, id: u32) {
    let Some(c) = app.project.audio_clips.iter().find(|c| c.id == id).cloned() else {
        ui.label("Clip removed.");
        return;
    };
    let mut c2 = c.clone();
    heading(ui, "Audio clip");
    ui.horizontal(|ui| {
        ui.label("Name");
        ui.text_edit_singleline(&mut c2.name);
    });
    ui.label(RichText::new(c.file.display().to_string()).small().color(theme::TEXT_DIM));
    if c.data.is_none() {
        ui.label(RichText::new("File not found — move it back or re-import.").color(theme::BAD));
    }
    let tps = app.project.ticks_per_second();
    let clip_secs = (c.len as f64 / tps) as f32;
    ui.label(RichText::new(format!("Length {clip_secs:.2} s · source {:.2} s · starts {:.2} s into the file", c.source_seconds(), c.offset)).small().color(theme::TEXT_DIM));
    let mut changed = c2.name != c.name;
    changed |= param(ui, "Gain", &mut c2.gain_db, -36.0..=12.0, " dB");
    let max_fade = clip_secs.max(0.01);
    changed |= param(ui, "Fade in", &mut c2.fade_in, 0.0..=max_fade, " s");
    changed |= param(ui, "Fade out", &mut c2.fade_out, 0.0..=max_fade, " s");
    changed |= toggle(ui, "Mute", &mut c2.mute);
    ui.horizontal(|ui| {
        ui.label("Mixer");
        let names: Vec<String> = app.project.mixer.iter().enumerate().map(|(i, m)| if i == 0 { "Master".to_string() } else { format!("{i}: {}", m.name) }).collect();
        let cur = names.get(c2.mixer_track).cloned().unwrap_or_default();
        egui::ComboBox::from_id_salt("clip_mixer").selected_text(cur).show_ui(ui, |ui| {
            for (i, n) in names.iter().enumerate() {
                if ui.selectable_label(c2.mixer_track == i, n).clicked() {
                    c2.mixer_track = i;
                    changed = true;
                }
            }
        });
    });
    let warp = warp_panel(app, ui, &c);
    ui.add_space(8.0);
    let mut remove = false;
    ui.horizontal(|ui| {
        if ui.button("Open mixer track").clicked() {
            app.selection = Selection::Track(c2.mixer_track);
        }
        if ui.button("Remove clip").clicked() {
            remove = true;
        }
    });
    if remove {
        app.checkpoint();
        app.project.audio_clips.retain(|x| x.id != id);
        app.selection = Selection::Track(0);
        app.touch();
        return;
    }
    if changed {
        app.edit(9000 + id as u64, move |p| {
            if let Some(x) = p.audio_clip_mut(id) {
                *x = c2;
            }
        });
    }
    if let Some(w) = warp {
        app.edit(19000 + id as u64, move |p| p.set_clip_warp(id, w));
    }
}

/// Warp: fit the clip to the project tempo, transpose. Returns new settings if changed.
fn warp_panel(app: &mut EmberApp, ui: &mut egui::Ui, c: &ember_engine::project::AudioClip) -> Option<ember_engine::project::ClipWarp> {
    use ember_dsp::warp::{detect_bpm, WarpMode};
    ui.add_space(6.0);
    ui.label(RichText::new("Warp").strong());
    let mut w = c.warp;
    let detect = |c: &ember_engine::project::AudioClip| c.source.as_ref().and_then(|s| detect_bpm(s));
    let mut msg = None;
    if toggle(ui, "Follow project tempo", &mut w.on) && w.on && w.source_bpm <= 0.0 {
        match detect(c) {
            Some(b) => w.source_bpm = b,
            None => {
                w.on = false;
                msg = Some("No clear beat found: type the clip's BPM, then switch Warp on.".to_string());
            }
        }
    }
    ui.horizontal(|ui| {
        ui.label("Clip BPM");
        ui.add(egui::DragValue::new(&mut w.source_bpm).range(0.0..=300.0).speed(0.05).max_decimals(2));
        if ui.button("Detect").on_hover_text("Find the tempo of the audio").clicked() {
            match detect(c) {
                Some(b) => w.source_bpm = b,
                None => msg = Some("No clear beat found in this audio.".to_string()),
            }
        }
        if ui.small_button("×2").clicked() {
            w.source_bpm *= 2.0;
        }
        if ui.small_button("÷2").clicked() {
            w.source_bpm /= 2.0;
        }
    });
    ui.horizontal(|ui| {
        ui.label("Mode");
        egui::ComboBox::from_id_salt("clip_warp_mode").selected_text(w.mode.name()).show_ui(ui, |ui| {
            for m in WarpMode::ALL {
                ui.selectable_value(&mut w.mode, m, m.name());
            }
        });
    });
    ui.label(RichText::new(match w.mode {
        WarpMode::Tonal => "Tonal: melodies, vocals, full songs.",
        WarpMode::Beats => "Beats: drum loops — every hit stays sharp.",
    }).small().color(theme::TEXT_DIM));
    param(ui, "Transpose", &mut w.semitones, -12.0..=12.0, " st");
    ui.horizontal(|ui| {
        if ui.small_button("Round").on_hover_text("Whole semitones").clicked() {
            w.semitones = w.semitones.round();
        }
        if ui.small_button("Reset").clicked() {
            w.semitones = 0.0;
        }
    });
    let bpm = app.project.bpm;
    let s = c.stretch(bpm);
    if w.on && w.source_bpm > 0.0 {
        let speed = 1.0 / s;
        ui.label(RichText::new(format!("{:.2} BPM -> {:.2} BPM (×{speed:.3} speed, pitch kept)", w.source_bpm, bpm)).small().color(theme::TEXT_DIM));
    }
    if app.pitch.is_rendering(c.id) {
        ui.label(RichText::new("Rendering…").small().color(theme::ACCENT));
    }
    if let Some(m) = msg {
        app.status = m;
    }
    w.semitones = (w.semitones * 100.0).round() / 100.0;
    (w != c.warp).then_some(w)
}

/// Loudness readout + mastering assistant (master track only).
fn master_panel(app: &mut EmberApp, ui: &mut egui::Ui) {
    use ember_engine::mastering::{assist, Target};
    // Finished assistant job?
    if let Some(rx) = &app.master_job {
        if let Ok((chain, rep, target)) = rx.try_recv() {
            app.master_job = None;
            if !chain.is_empty() {
                app.checkpoint();
                let ids: Vec<u32> = chain.iter().map(|_| app.project.alloc_id()).collect();
                app.project.mixer[0].effects = chain.into_iter().zip(ids).map(|(params, id)| ember_engine::project::FxSlot { id, bypass: false, params }).collect();
                app.touch();
            }
            app.status = format!("Mastered for {}: {:.1} LUFS, true peak {:.1} dBTP", target.name(), rep.after_lufs, rep.after_tp);
            app.master_report = Some((rep, target));
        }
    }
    egui::Frame::new().fill(theme::SURFACE).corner_radius(4.0).inner_margin(6.0).show(ui, |ui| {
        ui.label(RichText::new("Loudness").strong());
        if let Some(a) = &app.audio {
            let sh = a.shared();
            let v = |x: f32| if x.is_finite() && x > -70.0 { format!("{x:.1}") } else { "—".into() };
            egui::Grid::new("lufs_grid").num_columns(4).spacing([10.0, 2.0]).show(ui, |ui| {
                ui.label(RichText::new("Momentary").small().color(theme::TEXT_DIM));
                ui.label(RichText::new("Short-term").small().color(theme::TEXT_DIM));
                ui.label(RichText::new("Integrated").small().color(theme::TEXT_DIM));
                ui.label(RichText::new("True peak").small().color(theme::TEXT_DIM));
                ui.end_row();
                for x in [sh.lufs[0].get(), sh.lufs[1].get(), sh.lufs[2].get()] {
                    ui.label(RichText::new(format!("{} LUFS", v(x))).monospace());
                }
                let tp = sh.true_peak.get();
                ui.label(RichText::new(format!("{} dBTP", v(tp))).monospace().color(if tp > -1.0 { theme::WARN } else { theme::TEXT }));
                ui.end_row();
            });
            ui.label(RichText::new("Integrated counts from when you press Play. Streaming plays songs at about -14 LUFS.").small().color(theme::TEXT_DIM));
        }
        ui.add_space(4.0);
        ui.label(RichText::new("Mastering assistant").strong());
        if app.master_job.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Listening to the whole song and building the master chain…");
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                for t in Target::ALL {
                    if ui.button(t.name()).on_hover_text("Replaces the master effects with EQ + glue compressor + (clipper) + limiter, tuned to this loudness. Undo: Cmd+Z").clicked() {
                        let mut p = app.project.clone();
                        p.resolve_samples();
                        let (tx, rx) = std::sync::mpsc::channel();
                        std::thread::spawn(move || {
                            let (chain, rep) = assist(&p, t);
                            let _ = tx.send((chain, rep, t));
                        });
                        app.master_job = Some(rx);
                    }
                }
            });
        }
        if let Some((r, t)) = &app.master_report {
            ui.label(RichText::new(format!(
                "{}: {:.1} -> {:.1} LUFS, true peak {:.1} -> {:.1} dBTP · low {:+.1} dB, high {:+.1} dB",
                t.name(),
                r.before_lufs,
                r.after_lufs,
                r.before_tp,
                r.after_tp,
                r.low_shelf_db,
                r.high_shelf_db
            ))
            .small()
            .color(theme::GOOD));
            for n in &r.notes {
                ui.label(RichText::new(format!("• {n}")).small().color(theme::WARN));
            }
        }
    });
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).strong().color(theme::ACCENT));
}

fn channel(app: &mut EmberApp, ui: &mut egui::Ui, id: u32) {
    let Some(ci) = app.project.channel_index(id) else { return };
    let mut ch = app.project.channels[ci].clone();
    let before = format!("{:?}", (&ch.name, &ch.step_key, &ch.pan));
    heading(ui, "Channel");
    ui.horizontal(|ui| {
        ui.label("Name");
        ui.text_edit_singleline(&mut ch.name);
    });
    param(ui, "Pan", &mut ch.pan, -1.0..=1.0, "");
    param_int(ui, "Step key", &mut ch.step_key, 0..=127);
    let mut changed = format!("{:?}", (&ch.name, &ch.step_key, &ch.pan)) != before;

    let mut load_file = false;
    let mut chop_act = crate::chop_editor::Action::None;
    match &mut ch.instrument {
        Instrument::Chop(ci) => {
            let (c, a) = crate::chop_editor::show(ui, ci);
            changed |= c;
            chop_act = a;
        }
        Instrument::Synth(p) => changed |= synth_ui(ui, p),
        Instrument::Bass808(p) => changed |= bass_ui(ui, p),
        Instrument::Wave(p) => changed |= crate::wave_editor::show(ui, p, adsr_ui),
        Instrument::Drum(d) => {
            heading(ui, "Ember Drum (sampler)");
            ui.horizontal(|ui| {
                ui.label("Sound");
                let mut pick: Option<SampleRef> = None;
                egui::ComboBox::from_id_salt("sample").selected_text(d.sample.label()).show_ui(ui, |ui| {
                    for n in ember_dsp::kit::BUILTIN {
                        if ui.selectable_label(d.sample == SampleRef::Builtin(n.into()), n).clicked() {
                            pick = Some(SampleRef::Builtin(n.into()));
                        }
                    }
                });
                if let Some(s) = pick {
                    d.sample = s;
                    d.data = None;
                    changed = true;
                }
                if ui.button("Load sound…").on_hover_text("WAV, MP3, FLAC, OGG or AIFF").clicked() {
                    load_file = true;
                }
            });
            changed |= drum_ui(ui, &mut d.params);
        }
    }
    match chop_act {
        crate::chop_editor::Action::None => {}
        crate::chop_editor::Action::Audition(key) => app.preview(id, key, true),
        crate::chop_editor::Action::ToPattern => {
            app.checkpoint();
            let pat = app.current_pattern;
            let n = app.project.chop_to_pattern(id, pat);
            app.touch();
            app.status = format!("{n} slices written to the pattern — open the Piano Roll to rearrange");
        }
        crate::chop_editor::Action::Load => {
            if let Some(path) = rfd::FileDialog::new().add_filter("Audio", &ember_engine::wav::AUDIO_EXTENSIONS).pick_file() {
                match ember_engine::wav::read_audio(&path) {
                    Ok(data) => {
                        if let Instrument::Chop(ci) = &mut ch.instrument {
                            ci.params.slices = ember_dsp::instruments::chop::slice_by_transients(&data, 0.5);
                            ember_dsp::instruments::chop::snap_to_zero(&data, &mut ci.params.slices);
                            ci.sample = Some(SampleRef::File(path.clone()));
                            ci.data = Some(std::sync::Arc::new(data));
                        }
                        ch.name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                        changed = true;
                        app.status = format!("Loaded and sliced {}", path.display());
                    }
                    Err(e) => app.status = format!("Could not load sample: {e}"),
                }
            }
        }
    }
    if load_file {
        if let Some(path) = rfd::FileDialog::new().add_filter("Audio", &ember_engine::wav::AUDIO_EXTENSIONS).pick_file() {
            match ember_engine::wav::read_audio(&path) {
                Ok(data) => {
                    if let Instrument::Drum(d) = &mut ch.instrument {
                        d.sample = SampleRef::File(path.clone());
                        d.data = Some(std::sync::Arc::new(data));
                    }
                    if ch.name.is_empty() || ember_dsp::kit::BUILTIN.iter().any(|b| ch.name.replace(' ', "_") == *b) {
                        ch.name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    }
                    changed = true;
                    app.status = format!("Loaded {}", path.display());
                }
                Err(e) => app.status = format!("Could not load sample: {e}"),
            }
        }
    }
    if changed {
        app.edit(1000 + id as u64, |p| {
            if let Some(i) = p.channel_index(id) {
                p.channels[i] = ch;
                p.resolve_samples();
            }
        });
    }
}

fn wave_combo(ui: &mut egui::Ui, id: &str, w: &mut Wave) -> bool {
    let before = *w;
    egui::ComboBox::from_id_salt(id).selected_text(w.name()).width(90.0).show_ui(ui, |ui| {
        for x in Wave::ALL {
            ui.selectable_value(w, x, x.name());
        }
    });
    *w != before
}

fn adsr_ui(ui: &mut egui::Ui, label: &str, e: &mut AdsrParams) -> bool {
    ui.label(RichText::new(label).color(theme::TEXT_DIM));
    let mut c = false;
    c |= param_log(ui, "Attack", &mut e.attack, 0.1..=4000.0, " ms");
    c |= param_log(ui, "Decay", &mut e.decay, 1.0..=8000.0, " ms");
    c |= param(ui, "Sustain", &mut e.sustain, 0.0..=1.0, "");
    c |= param_log(ui, "Release", &mut e.release, 1.0..=8000.0, " ms");
    c
}

fn synth_ui(ui: &mut egui::Ui, p: &mut SynthParams) -> bool {
    let mut c = false;
    heading(ui, "Ember Synth");
    ui.horizontal(|ui| {
        ui.label("Osc 1");
        c |= wave_combo(ui, "osc1", &mut p.osc1);
        ui.label("Osc 2");
        c |= wave_combo(ui, "osc2", &mut p.osc2);
    });
    c |= param(ui, "Osc 2 semi", &mut p.osc2_semi, -24.0..=24.0, " st");
    c |= param(ui, "Osc 2 fine", &mut p.osc2_fine, -100.0..=100.0, " ct");
    c |= param(ui, "Osc mix", &mut p.osc_mix, 0.0..=1.0, "");
    c |= param_int(ui, "Unison", &mut p.unison, 1..=5);
    c |= param(ui, "Detune", &mut p.detune, 0.0..=60.0, " ct");
    heading(ui, "Filter");
    c |= param_log(ui, "Cutoff", &mut p.cutoff, 40.0..=18000.0, " Hz");
    c |= param(ui, "Resonance", &mut p.resonance, 0.0..=1.0, "");
    c |= param(ui, "Env amount", &mut p.env_amount, -4.0..=6.0, " oct");
    c |= param(ui, "Key track", &mut p.key_track, 0.0..=1.0, "");
    c |= adsr_ui(ui, "Filter envelope", &mut p.filter_env);
    heading(ui, "Amp");
    c |= adsr_ui(ui, "Amp envelope", &mut p.amp_env);
    c |= toggle(ui, "Mono / legato", &mut p.mono);
    c |= param_log(ui, "Glide", &mut p.glide, 1.0..=1000.0, " ms");
    c |= param(ui, "Gain", &mut p.gain_db, -36.0..=6.0, " dB");
    c
}

fn bass_ui(ui: &mut egui::Ui, p: &mut Bass808Params) -> bool {
    let mut c = false;
    heading(ui, "Ember 808");
    c |= param(ui, "Tune", &mut p.tune, -12.0..=12.0, " st");
    c |= param(ui, "Punch", &mut p.punch_semis, 0.0..=36.0, " st");
    c |= param_log(ui, "Punch time", &mut p.punch_ms, 1.0..=200.0, " ms");
    c |= param_log(ui, "Decay", &mut p.decay, 50.0..=8000.0, " ms");
    c |= param_log(ui, "Release", &mut p.release, 1.0..=2000.0, " ms");
    c |= param(ui, "Drive", &mut p.drive, 0.0..=1.0, "");
    c |= param_log(ui, "Tone", &mut p.tone, 100.0..=18000.0, " Hz");
    c |= param_log(ui, "Glide", &mut p.glide, 1.0..=1000.0, " ms");
    c |= toggle(ui, "Glide on overlapping notes", &mut p.legato_glide);
    c |= param(ui, "Gain", &mut p.gain_db, -36.0..=6.0, " dB");
    c
}

fn drum_ui(ui: &mut egui::Ui, p: &mut DrumParams) -> bool {
    let mut c = false;
    c |= param(ui, "Gain", &mut p.gain_db, -36.0..=12.0, " dB");
    c |= param(ui, "Pitch", &mut p.pitch, -24.0..=24.0, " st");
    c |= toggle(ui, "Follow note pitch", &mut p.key_track);
    c |= param_int(ui, "Root key", &mut p.root_key, 0..=127);
    c |= param_log(ui, "Attack", &mut p.attack, 0.0..=200.0, " ms");
    c |= param(ui, "Length", &mut p.length, 0.01..=1.0, "");
    c |= param_log(ui, "Fade", &mut p.fade, 1.0..=2000.0, " ms");
    c |= toggle(ui, "Reverse", &mut p.reverse);
    c |= param_int(ui, "Choke group", &mut p.choke_group, 0..=8);
    c
}

fn track(app: &mut EmberApp, ui: &mut egui::Ui, ti: usize) {
    let Some(t) = app.project.mixer.get(ti).cloned() else { return };
    let mut t2 = t.clone();
    heading(ui, if ti == 0 { "Master" } else { "Mixer track" });
    ui.horizontal(|ui| {
        ui.label("Name");
        ui.text_edit_singleline(&mut t2.name);
    });
    let mut changed = t2.name != t.name;
    if ti == 0 {
        master_panel(app, ui);
    }
    if ti > 0 {
        ui.add_space(4.0);
        egui::Frame::new().fill(theme::SURFACE).corner_radius(4.0).inner_margin(6.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Record").strong());
                egui::ComboBox::from_id_salt("track_input").selected_text(t2.input.name()).show_ui(ui, |ui| {
                    for sel in ember_engine::project::InputSel::ALL {
                        if ui.selectable_label(t2.input == sel, sel.name()).clicked() {
                            t2.input = sel;
                            changed = true;
                        }
                    }
                });
            });
            if t2.input != ember_engine::project::InputSel::None {
                ui.horizontal(|ui| {
                    let arm = egui::Button::new(RichText::new("Arm").strong().color(if t2.arm { theme::TEXT } else { theme::BAD })).fill(if t2.arm { theme::BAD } else { theme::SURFACE_HI });
                    if ui.add(arm).on_hover_text("Record this input when you press Rec").clicked() {
                        t2.arm = !t2.arm;
                        changed = true;
                    }
                    if ui.selectable_label(t2.monitor, "Monitor").on_hover_text("Hear the input through this track's effects. Use headphones to avoid feedback.").clicked() {
                        t2.monitor = !t2.monitor;
                        changed = true;
                    }
                    let (l, r) = t2.input.pick(app.rec.input_level.0, app.rec.input_level.1);
                    crate::widgets::meter(ui, egui::vec2(60.0, 14.0), l, r);
                });
                match &app.audio {
                    Some(a) if a.has_input() => {
                        let name = a.input_name.clone().unwrap_or_default();
                        ui.label(RichText::new(format!("From: {name}")).small().color(theme::TEXT_DIM));
                    }
                    Some(a) => {
                        let why = a.input_error.clone().unwrap_or_else(|| "starting input…".into());
                        ui.label(RichText::new(why).small().color(theme::WARN));
                    }
                    None => {}
                }
            }
        });
    }
    if ti > 0 {
        let mut pick = None;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("vocal_preset").selected_text("Load vocal chain…").width(200.0).show_ui(ui, |ui| {
                for v in ember_engine::presets::VocalPreset::ALL {
                    if ui.selectable_label(false, v.name()).clicked() {
                        pick = Some(v);
                    }
                }
            })
            .response
            .on_hover_text("Replaces this track's effects with a ready vocal chain (undo: Cmd+Z)");
        });
        if let Some(v) = pick {
            // Keep the key/scale of an Ember Tune already on the track; otherwise the song key
            // from the piano roll (chromatic when none is set: safe in any key).
            let (key, scale) = t
                .effects
                .iter()
                .find_map(|f| match &f.params {
                    ember_dsp::effects::EffectParams::Tune(tp) => Some((tp.key, tp.scale)),
                    _ => None,
                })
                .unwrap_or((app.project.key, app.project.scale));
            app.checkpoint();
            app.project.apply_vocal_preset(ti, v, key, scale);
            app.status = format!("Loaded vocal chain \"{}\" — set the song key in Ember Tune", v.name());
            app.touch();
            return;
        }
    }
    let mut structural: Option<Box<dyn FnOnce(&mut ember_engine::project::MixerTrack)>> = None;
    let n = t2.effects.len();
    let track_names: Vec<String> = app.project.mixer.iter().enumerate().map(|(i, m)| format!("{i}: {}", m.name)).collect();
    let sr = app.audio.as_ref().map(|a| a.sample_rate as f32).unwrap_or(48000.0);
    let spectra: Vec<Option<[f32; ember_dsp::effects::ember_eq::SPECTRUM_BINS]>> =
        t2.effects.iter().map(|s| app.audio.as_ref().and_then(|a| a.spectrum(s.id)).map(|t| t.read())).collect();
    for i in 0..n {
        let slot = &mut t2.effects[i];
        ui.add_space(6.0);
        egui::Frame::new().fill(theme::SURFACE).corner_radius(4.0).inner_margin(6.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(slot.params.kind().name()).strong());
                let mut on = !slot.bypass;
                if ui.checkbox(&mut on, "on").changed() {
                    slot.bypass = !on;
                    changed = true;
                }
                if i > 0 && ui.small_button("Up").clicked() {
                    structural = Some(Box::new(move |m| m.effects.swap(i, i - 1)));
                }
                if i + 1 < n && ui.small_button("Down").clicked() {
                    structural = Some(Box::new(move |m| m.effects.swap(i, i + 1)));
                }
                if ui.small_button("Remove").clicked() {
                    structural = Some(Box::new(move |m| {
                        m.effects.remove(i);
                    }));
                }
            });
            changed |= effect_ui(ui, i, &mut slot.params, &track_names, ti, spectra[i], sr);
        });
    }
    ui.add_space(8.0);
    let mut add: Option<EffectKind> = None;
    egui::ComboBox::from_id_salt("add_fx").selected_text("+ Add effect").show_ui(ui, |ui| {
        for k in EffectKind::ALL {
            if ui.selectable_label(false, k.name()).clicked() {
                add = Some(k);
            }
        }
    });
    if let Some(k) = add {
        app.checkpoint();
        app.project.add_effect(ti, k);
        return;
    }
    if let Some(f) = structural {
        app.checkpoint();
        f(&mut app.project.mixer[ti]);
        return;
    }
    if changed {
        app.edit(5000 + ti as u64, move |p| {
            if let Some(m) = p.mixer.get_mut(ti) {
                *m = t2;
            }
        });
    }
}

fn lofi_ui(ui: &mut egui::Ui, p: &mut ember_dsp::effects::LoFiParams) -> bool {
    use ember_dsp::effects::lofi::{presets, NoiseKind};
    let mut c = false;
    ui.horizontal(|ui| {
        ui.label("Preset");
        egui::ComboBox::from_id_salt("lofi_preset").selected_text("Load…").width(130.0).show_ui(ui, |ui| {
            for (name, pp) in presets() {
                if ui.selectable_label(false, name).clicked() {
                    *p = pp;
                    c = true;
                }
            }
        });
    });
    c |= param(ui, "Amount", &mut p.amount, 0.0..=1.0, "");
    ui.label(RichText::new("Noise").color(theme::TEXT_DIM));
    ui.horizontal(|ui| {
        for k in NoiseKind::ALL {
            c |= ui.selectable_value(&mut p.noise_kind, k, k.name()).changed();
        }
    });
    c |= param(ui, "Noise", &mut p.noise, 0.0..=1.0, "");
    c |= param(ui, "Crackle", &mut p.crackle, 0.0..=1.0, "");
    c |= toggle(ui, "Noise only while music plays", &mut p.noise_follow);
    ui.label(RichText::new("Wobble").color(theme::TEXT_DIM));
    c |= param(ui, "Wow", &mut p.wow, 0.0..=1.0, "");
    c |= param(ui, "Flutter", &mut p.flutter, 0.0..=1.0, "");
    ui.label(RichText::new("Tape & digital").color(theme::TEXT_DIM));
    c |= param(ui, "Drive", &mut p.drive, 0.0..=1.0, "");
    c |= param(ui, "Dropouts", &mut p.dropout, 0.0..=1.0, "");
    c |= param(ui, "Bits", &mut p.bits, 2.0..=16.0, "");
    c |= param_log(ui, "Sample rate", &mut p.rate, 1000.0..=48000.0, " Hz");
    ui.label(RichText::new("Tone").color(theme::TEXT_DIM));
    c |= param_log(ui, "Low cut", &mut p.low_cut, 20.0..=1000.0, " Hz");
    c |= param_log(ui, "High cut", &mut p.high_cut, 1000.0..=20000.0, " Hz");
    c |= param(ui, "Mix", &mut p.mix, 0.0..=1.0, "");
    c |= param(ui, "Output", &mut p.output, -18.0..=12.0, " dB");
    c
}

fn effect_ui(ui: &mut egui::Ui, idx: usize, p: &mut EffectParams, tracks: &[String], this_track: usize, spectrum: Option<[f32; ember_dsp::effects::ember_eq::SPECTRUM_BINS]>, sr: f32) -> bool {
    let mut c = false;
    ui.push_id(idx, |ui| match p {
        EffectParams::EmberEq(e) => c = crate::eq_editor::show(ui, e, spectrum, sr),
        EffectParams::Glitch(e) => c = crate::glitch_editor::show(ui, e),
        EffectParams::LoFi(e) => c = lofi_ui(ui, e),
        EffectParams::Eq(e) => c = eq_ui(ui, e),
        EffectParams::Comp(e) => c = comp_ui(ui, e, tracks, this_track),
        EffectParams::Sat(e) => c = sat_ui(ui, e),
        EffectParams::Reverb(e) => c = reverb_ui(ui, e),
        EffectParams::Delay(e) => c = delay_ui(ui, e),
        EffectParams::Limiter(e) => c = limiter_ui(ui, e),
        EffectParams::Tune(e) => c = tune_ui(ui, e),
        EffectParams::DeEss(e) => {
            c |= param_log(ui, "Frequency", &mut e.freq, 2000.0..=14000.0, " Hz");
            c |= param(ui, "Threshold", &mut e.threshold, -60.0..=0.0, " dB");
            c |= param(ui, "Range", &mut e.range, 0.0..=24.0, " dB");
            c |= toggle(ui, "Split band (only the highs)", &mut e.split);
            c |= toggle(ui, "Listen (hear the esses)", &mut e.listen);
        }
        EffectParams::Gate(e) => {
            c |= param(ui, "Threshold", &mut e.threshold, -80.0..=0.0, " dB");
            c |= param(ui, "Ratio", &mut e.ratio, 1.0..=20.0, ":1");
            c |= param(ui, "Range", &mut e.range, 0.0..=80.0, " dB");
            c |= param_log(ui, "Attack", &mut e.attack, 0.05..=50.0, " ms");
            c |= param_log(ui, "Hold", &mut e.hold, 1.0..=500.0, " ms");
            c |= param_log(ui, "Release", &mut e.release, 5.0..=2000.0, " ms");
            c |= param_log(ui, "Detector HP", &mut e.sidechain_hp, 20.0..=2000.0, " Hz");
            ui.label(RichText::new("Ratio 2–4 = gentle expander, 20 = hard gate").small().color(theme::TEXT_DIM));
        }
        EffectParams::Ott(e) => {
            c |= param(ui, "Depth", &mut e.depth, 0.0..=1.0, "");
            c |= param_log(ui, "Time", &mut e.time, 0.1..=4.0, "x");
            c |= param(ui, "Upward", &mut e.upward, 0.0..=1.0, "");
            c |= param(ui, "Downward", &mut e.downward, 0.0..=1.0, "");
            c |= param(ui, "Low", &mut e.low_gain, -12.0..=12.0, " dB");
            c |= param(ui, "Mid", &mut e.mid_gain, -12.0..=12.0, " dB");
            c |= param(ui, "High", &mut e.high_gain, -12.0..=12.0, " dB");
            c |= param(ui, "In", &mut e.in_gain, -12.0..=12.0, " dB");
            c |= param(ui, "Out", &mut e.out_gain, -12.0..=12.0, " dB");
        }
        EffectParams::Clean(e) => {
            c |= param(ui, "Noise reduction", &mut e.reduction, 0.0..=30.0, " dB");
            c |= param(ui, "Sensitivity", &mut e.sensitivity, 0.0..=1.0, "");
            c |= param(ui, "Breath reduction", &mut e.breath, 0.0..=30.0, " dB");
            ui.label(RichText::new("Learns the noise by itself from pauses. A second of silence before singing helps.").small().color(theme::TEXT_DIM));
        }
    });
    c
}

fn eq_ui(ui: &mut egui::Ui, e: &mut EqParams) -> bool {
    let mut c = false;
    c |= toggle(ui, "High-pass", &mut e.hp_on);
    c |= param_log(ui, "HP freq", &mut e.hp_freq, 20.0..=2000.0, " Hz");
    c |= param_log(ui, "Low freq", &mut e.low_freq, 30.0..=500.0, " Hz");
    c |= param(ui, "Low gain", &mut e.low_gain, -18.0..=18.0, " dB");
    c |= param_log(ui, "Mid 1 freq", &mut e.mid1_freq, 80.0..=8000.0, " Hz");
    c |= param(ui, "Mid 1 gain", &mut e.mid1_gain, -18.0..=18.0, " dB");
    c |= param(ui, "Mid 1 Q", &mut e.mid1_q, 0.2..=8.0, "");
    c |= param_log(ui, "Mid 2 freq", &mut e.mid2_freq, 200.0..=16000.0, " Hz");
    c |= param(ui, "Mid 2 gain", &mut e.mid2_gain, -18.0..=18.0, " dB");
    c |= param(ui, "Mid 2 Q", &mut e.mid2_q, 0.2..=8.0, "");
    c |= param_log(ui, "High freq", &mut e.high_freq, 1000.0..=18000.0, " Hz");
    c |= param(ui, "High gain", &mut e.high_gain, -18.0..=18.0, " dB");
    c
}

fn comp_ui(ui: &mut egui::Ui, e: &mut CompParams, tracks: &[String], this_track: usize) -> bool {
    let mut c = false;
    c |= param(ui, "Threshold", &mut e.threshold, -60.0..=0.0, " dB");
    c |= param(ui, "Ratio", &mut e.ratio, 1.0..=20.0, ":1");
    c |= param_log(ui, "Attack", &mut e.attack, 0.1..=200.0, " ms");
    c |= param_log(ui, "Release", &mut e.release, 5.0..=2000.0, " ms");
    c |= param(ui, "Knee", &mut e.knee, 0.0..=24.0, " dB");
    c |= param(ui, "Makeup", &mut e.makeup, 0.0..=24.0, " dB");
    c |= param(ui, "Mix", &mut e.mix, 0.0..=1.0, "");
    ui.horizontal(|ui| {
        ui.label(RichText::new("Sidechain").color(theme::TEXT_DIM));
        let cur = e.sidechain.and_then(|i| tracks.get(i).cloned()).unwrap_or_else(|| "off (self)".into());
        egui::ComboBox::from_id_salt("sc").selected_text(cur).show_ui(ui, |ui| {
            if ui.selectable_label(e.sidechain.is_none(), "off (self)").clicked() {
                e.sidechain = None;
                c = true;
            }
            for (i, name) in tracks.iter().enumerate().skip(1) {
                if i != this_track && ui.selectable_label(e.sidechain == Some(i), name).clicked() {
                    e.sidechain = Some(i);
                    c = true;
                }
            }
        });
    });
    c
}

fn sat_ui(ui: &mut egui::Ui, e: &mut SatParams) -> bool {
    let mut c = false;
    let before = e.mode;
    ui.horizontal(|ui| {
        for m in SatMode::ALL {
            ui.selectable_value(&mut e.mode, m, m.name());
        }
    });
    c |= e.mode != before;
    c |= param(ui, "Drive", &mut e.drive, 0.0..=36.0, " dB");
    c |= param(ui, "Tone", &mut e.tone, 0.0..=0.95, "");
    c |= param(ui, "Mix", &mut e.mix, 0.0..=1.0, "");
    c |= param(ui, "Output", &mut e.output, -24.0..=12.0, " dB");
    c
}

fn reverb_ui(ui: &mut egui::Ui, e: &mut ReverbParams) -> bool {
    let mut c = false;
    c |= param(ui, "Size", &mut e.size, 0.0..=1.0, "");
    c |= param(ui, "Damping", &mut e.damping, 0.0..=1.0, "");
    c |= param(ui, "Width", &mut e.width, 0.0..=1.0, "");
    c |= param(ui, "Pre-delay", &mut e.predelay, 0.0..=200.0, " ms");
    c |= param_log(ui, "Low cut", &mut e.low_cut, 20.0..=2000.0, " Hz");
    c |= param(ui, "Mix", &mut e.mix, 0.0..=1.0, "");
    c
}

fn delay_ui(ui: &mut egui::Ui, e: &mut DelayParams) -> bool {
    let mut c = false;
    let before = e.sync;
    ui.horizontal_wrapped(|ui| {
        for s in DelaySync::ALL {
            ui.selectable_value(&mut e.sync, s, s.name());
        }
    });
    c |= e.sync != before;
    if e.sync == DelaySync::Free {
        c |= param_log(ui, "Time", &mut e.time_ms, 1.0..=3000.0, " ms");
    }
    c |= param(ui, "Feedback", &mut e.feedback, 0.0..=0.95, "");
    c |= toggle(ui, "Ping-pong", &mut e.ping_pong);
    c |= param_log(ui, "High cut", &mut e.high_cut, 500.0..=20000.0, " Hz");
    c |= param_log(ui, "Low cut", &mut e.low_cut, 20.0..=2000.0, " Hz");
    c |= param(ui, "Mix", &mut e.mix, 0.0..=1.0, "");
    c
}

fn tune_ui(ui: &mut egui::Ui, e: &mut ember_dsp::effects::TuneParams) -> bool {
    use ember_dsp::effects::tune::{Scale, KEY_NAMES};
    let mut c = false;
    ui.horizontal(|ui| {
        ui.label("Key");
        egui::ComboBox::from_id_salt(ui.next_auto_id()).selected_text(KEY_NAMES[e.key as usize % 12]).width(50.0).show_ui(ui, |ui| {
            for (i, n) in KEY_NAMES.iter().enumerate() {
                c |= ui.selectable_value(&mut e.key, i as u8, *n).changed();
            }
        });
        egui::ComboBox::from_id_salt(ui.next_auto_id()).selected_text(e.scale.name()).width(130.0).show_ui(ui, |ui| {
            for s in Scale::ALL {
                c |= ui.selectable_value(&mut e.scale, s, s.name()).changed();
            }
        });
    });
    c |= param(ui, "Speed", &mut e.speed, 0.0..=200.0, " ms");
    ui.label(RichText::new("0 ms = hard/robotic · 20–50 natural · 100+ gentle").small().color(theme::TEXT_DIM));
    c |= param(ui, "Amount", &mut e.amount, 0.0..=1.0, "");
    c |= param(ui, "Humanize", &mut e.humanize, 0.0..=1.0, "");
    c |= param(ui, "Mix", &mut e.mix, 0.0..=1.0, "");
    c
}

fn limiter_ui(ui: &mut egui::Ui, e: &mut LimiterParams) -> bool {
    let mut c = false;
    c |= param(ui, "Gain", &mut e.gain, 0.0..=24.0, " dB");
    c |= param(ui, "Ceiling", &mut e.ceiling, -12.0..=0.0, " dB");
    c |= param_log(ui, "Release", &mut e.release, 1.0..=1000.0, " ms");
    c
}
