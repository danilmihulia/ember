//! Channel rack: one row per channel with a step sequencer for the current pattern.

use eframe::egui::{self, RichText, Sense, Stroke, StrokeKind};
use ember_dsp::instruments::{bass808::Bass808Params, synth::SynthParams};
use ember_engine::project::{Instrument, STEP_TICKS};

use crate::app::{EmberApp, Selection, View};
use crate::theme;
use crate::widgets;

const ROW_H: f32 = 26.0;

pub fn add_channel_menu(app: &mut EmberApp, ui: &mut egui::Ui) {
    ui.menu_button("+ Channel", |ui| {
        let mut add: Option<(String, Instrument)> = None;
        ui.label(RichText::new("Drums").color(theme::TEXT_DIM));
        for name in ember_dsp::kit::BUILTIN {
            if ui.button(name).clicked() {
                add = Some((name.replace('_', " "), Instrument::drum(name)));
            }
        }
        ui.separator();
        if ui.button("808 Bass").clicked() {
            add = Some(("808".into(), Instrument::Bass808(Bass808Params::default())));
        }
        if ui.button("Synth").clicked() {
            add = Some(("Synth".into(), Instrument::Synth(SynthParams::default())));
        }
        if ui.button("Ember Chop (sample chopper)").clicked() {
            add = Some(("Chop".into(), Instrument::Chop(ember_engine::project::ChopInstrument { sample: None, params: Default::default(), data: None })));
        }
        if ui.button("Ember Wave (wavetable)").clicked() {
            add = Some(("Wave".into(), Instrument::Wave(Default::default())));
        }
        if let Some((name, inst)) = add {
            app.checkpoint();
            // Route to the first insert track not used yet, else Insert 1.
            let used: Vec<usize> = app.project.channels.iter().map(|c| c.mixer_track).collect();
            let track = (1..app.project.mixer.len()).find(|t| !used.contains(t)).unwrap_or(1.min(app.project.mixer.len() - 1));
            let id = app.project.add_channel(&name, inst, track);
            app.project.resolve_samples();
            app.selection = Selection::Channel(id);
            ui.close();
        }
    });
}

pub fn show(app: &mut EmberApp, ui: &mut egui::Ui) {
    // A sound dragged from the browser and dropped here: new channel.
    let released = ui.ui_contains_pointer() && ui.input(|i| i.pointer.any_released());
    if released {
        if let Some(f) = egui::DragAndDrop::take_payload::<crate::browser::BrowserFile>(ui.ctx()) {
            crate::browser::new_channel(app, &f.0);
        }
    }
    ui.horizontal(|ui| {
        add_channel_menu(app, ui);
        ui.label(RichText::new("Click steps to toggle · right-click a channel for options · double-click name for Piano Roll").color(theme::TEXT_DIM).small());
    });
    ui.add_space(4.0);
    let Some(pattern) = app.project.pattern(app.current_pattern).cloned() else {
        ui.label("No pattern");
        return;
    };
    let steps = pattern.steps as usize;
    // Fit all steps in the visible width (controls take ~330 px).
    let step_w = ((ui.available_width() - 372.0) / steps.max(1) as f32).clamp(8.0, 26.0);
    let playing_step = if app.is_playing() && !app.song_mode {
        Some((app.position_ticks() / STEP_TICKS as f64) as usize % steps.max(1))
    } else {
        None
    };
    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
        let mut toggle: Option<(u32, u32, u8)> = None;
        let mut remove: Option<u32> = None;
        let mut duplicate: Option<u32> = None;
        let n = app.project.channels.len();
        for ci in 0..n {
            let ch = app.project.channels[ci].clone();
            let color = theme::channel_color(ci);
            let selected = app.selection == Selection::Channel(ch.id);
            ui.horizontal(|ui| {
                ui.set_min_height(ROW_H);
                let mut mute = ch.mute;
                if widgets::pill(ui, "M", mute, theme::WARN).on_hover_text("Mute").clicked() {
                    mute = !mute;
                    app.checkpoint();
                    app.project.channels[ci].mute = mute;
                }
                if widgets::pill(ui, "S", ch.solo, theme::GOOD).on_hover_text("Solo").clicked() {
                    app.checkpoint();
                    app.project.channels[ci].solo = !ch.solo;
                }
                // Volume as a compact drag value.
                let mut vol = ch.volume_db;
                let r = ui.add(egui::DragValue::new(&mut vol).range(-60.0..=6.0).speed(0.2).suffix(" dB").max_decimals(1));
                if r.drag_started() {
                    app.checkpoint();
                }
                if r.changed() {
                    app.project.channels[ci].volume_db = vol;
                    app.touch();
                }
                let mut track = ch.mixer_track;
                let r = ui.add(egui::DragValue::new(&mut track).range(0..=app.project.mixer.len() - 1).custom_formatter(|v, _| if v < 0.5 { "Mst".to_string() } else { format!("Tr {}", v as usize) }).custom_parser(|t| { let t = t.trim().trim_start_matches("Tr").trim(); if t.eq_ignore_ascii_case("mst") || t.eq_ignore_ascii_case("m") { Some(0.0) } else { t.parse().ok() } }).speed(0.05)).on_hover_text("Mixer track (drag up/down; Mst = master)");
                if r.drag_started() {
                    app.checkpoint();
                }
                if r.changed() {
                    app.project.channels[ci].mixer_track = track;
                    app.touch();
                }
                let name_btn = egui::Button::new(RichText::new(&ch.name).color(if selected { egui::Color32::BLACK } else { theme::TEXT }))
                    .fill(if selected { color } else { theme::SURFACE })
                    .min_size(egui::vec2(110.0, ROW_H - 4.0));
                let r = ui.add(name_btn);
                if r.clicked() {
                    app.selection = Selection::Channel(ch.id);
                    app.preview(ch.id, ch.step_key, true);
                }
                if r.double_clicked() {
                    app.selection = Selection::Channel(ch.id);
                    app.view = View::Piano;
                }
                r.context_menu(|ui| {
                    if ui.button("Open in Piano Roll").clicked() {
                        app.selection = Selection::Channel(ch.id);
                        app.view = View::Piano;
                        ui.close();
                    }
                    if ui.button("Duplicate").clicked() {
                        duplicate = Some(ch.id);
                        ui.close();
                    }
                    if ui.button("Clear pattern notes").clicked() {
                        app.checkpoint();
                        if let Some(p) = app.project.pattern_mut(app.current_pattern) {
                            p.notes.remove(&ch.id);
                        }
                        ui.close();
                    }
                    if ui.button(RichText::new("Delete channel").color(theme::BAD)).clicked() {
                        remove = Some(ch.id);
                        ui.close();
                    }
                });
                // Steps
                let notes = pattern.notes_for(ch.id);
                let has_off_grid = notes.iter().any(|n| n.start % STEP_TICKS != 0);
                for s in 0..steps {
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(step_w, ROW_H - 4.0), Sense::click());
                    let on = pattern.has_step(ch.id, s as u32);
                    let group_dark = (s / 4) % 2 == 1;
                    let base = if group_dark { theme::SURFACE } else { theme::SURFACE_HI };
                    let fill = if on { color } else { base };
                    let p = ui.painter();
                    p.rect_filled(rect.shrink(1.0), 3.0, fill);
                    if playing_step == Some(s) {
                        p.rect_stroke(rect.shrink(1.0), 3.0, Stroke::new(2.0, theme::TEXT), StrokeKind::Inside);
                    } else if resp.hovered() {
                        p.rect_stroke(rect.shrink(1.0), 3.0, Stroke::new(1.0, theme::TEXT_DIM), StrokeKind::Inside);
                    }
                    if resp.clicked() {
                        toggle = Some((ch.id, s as u32, ch.step_key));
                    }
                }
                if has_off_grid {
                    ui.label(RichText::new("+").color(theme::TEXT_DIM)).on_hover_text("Has off-grid notes (rolls/triplets): edit in Piano Roll");
                }
            });
        }
        if let Some((cid, step, key)) = toggle {
            app.checkpoint();
            let was_on = app.project.pattern(app.current_pattern).map(|p| p.has_step(cid, step)).unwrap_or(false);
            if let Some(p) = app.project.pattern_mut(app.current_pattern) {
                p.toggle_step(cid, step, key);
            }
            if !was_on {
                app.preview(cid, key, true);
            }
        }
        if let Some(id) = duplicate {
            app.checkpoint();
            if let Some(i) = app.project.channel_index(id) {
                let mut c = app.project.channels[i].clone();
                c.id = app.project.alloc_id();
                c.name = format!("{} copy", c.name);
                let new_id = c.id;
                app.project.channels.insert(i + 1, c);
                for p in app.project.patterns.iter_mut() {
                    if let Some(n) = p.notes.get(&id).cloned() {
                        p.notes.insert(new_id, n);
                    }
                }
            }
        }
        if let Some(id) = remove {
            app.checkpoint();
            app.project.remove_channel(id);
            if app.selection == Selection::Channel(id) {
                app.selection = app.project.channels.first().map(|c| Selection::Channel(c.id)).unwrap_or(Selection::Track(0));
            }
        }
    });
}
