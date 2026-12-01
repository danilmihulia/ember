//! Mixer: one strip per track (master first) with meter, fader, pan, mute/solo.

use eframe::egui::{self, RichText};

use crate::app::{EmberApp, Selection};
use crate::theme;
use crate::widgets;

pub fn show(app: &mut EmberApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        if ui.button("+ Track").clicked() {
            app.checkpoint();
            let n = app.project.mixer.len();
            app.project.add_mixer_track(&format!("Insert {n}"));
        }
        if ui.button("+ Reverb bus").on_hover_text("A track with a 100% wet reverb. Send other tracks to it (right-click a strip > Send to).").clicked() {
            app.checkpoint();
            let from = match app.selection {
                Selection::Track(t) if t > 0 => Some(t),
                _ => None,
            };
            let bus = app.project.add_reverb_bus(from);
            app.selection = Selection::Track(bus);
        }
        ui.label(RichText::new("Click a strip to edit its effects · right-click: rename, sends, delete").small().color(theme::TEXT_DIM));
    });
    ui.separator();
    let mut remove = None;
    egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            for ti in 0..app.project.mixer.len() {
                if strip(app, ui, ti) {
                    remove = Some(ti);
                }
            }
        });
    });
    if let Some(ti) = remove {
        app.checkpoint();
        app.project.remove_mixer_track(ti);
        app.selection = Selection::Track(ti.min(app.project.mixer.len() - 1));
        app.status = "Track deleted (Cmd+Z to undo)".into();
    }
}

/// Short label of a track for menus: "3 Vocals".
fn track_label(app: &EmberApp, ti: usize) -> String {
    if ti == 0 { "Master".into() } else { format!("{ti} {}", app.project.mixer[ti].name) }
}

/// Draws one strip; returns true if the user asked to delete the track.
fn strip(app: &mut EmberApp, ui: &mut egui::Ui, ti: usize) -> bool {
    let mut delete = false;
    let t = app.project.mixer[ti].clone();
    let selected = app.selection == Selection::Track(ti);
    let gr = app.audio.as_ref().map(|a| a.shared().meter(ti).2).unwrap_or(0.0);
    let (ml, mr) = app.meter_disp.get(ti).copied().unwrap_or((0.0, 0.0));
    let frame = egui::Frame::new()
        .fill(if selected { theme::SURFACE_HI } else { theme::SURFACE })
        .corner_radius(4.0)
        .inner_margin(6.0)
        .stroke(egui::Stroke::new(1.0, if selected { theme::ACCENT } else { theme::GRID }));
    let resp = frame
        .show(ui, |ui| {
            ui.set_width(74.0);
            ui.vertical_centered(|ui| {
                let label = if ti == 0 { "MASTER".to_string() } else { format!("{ti}") };
                ui.label(RichText::new(label).small().color(if ti == 0 { theme::ACCENT } else { theme::TEXT_DIM }));
                ui.label(RichText::new(&t.name).color(theme::TEXT));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    widgets::meter(ui, egui::vec2(16.0, 150.0), ml, mr);
                    let mut vol = t.volume_db;
                    let r = ui.add(egui::Slider::new(&mut vol, -60.0..=6.0).vertical().show_value(false));
                    if r.drag_started() {
                        app.checkpoint();
                    }
                    if r.changed() {
                        app.project.mixer[ti].volume_db = vol;
                        app.touch();
                    }
                    if r.double_clicked() {
                        app.checkpoint();
                        app.project.mixer[ti].volume_db = 0.0;
                    }
                });
                ui.label(RichText::new(format!("{:+.1} dB", t.volume_db)).small().monospace());
                let mut pan = t.pan;
                let r = ui.add(egui::Slider::new(&mut pan, -1.0..=1.0).show_value(false)).on_hover_text("Pan (double-click to center)");
                if r.drag_started() {
                    app.checkpoint();
                }
                if r.changed() {
                    app.project.mixer[ti].pan = pan;
                    app.touch();
                }
                if r.double_clicked() {
                    app.checkpoint();
                    app.project.mixer[ti].pan = 0.0;
                }
                ui.horizontal(|ui| {
                    if widgets::pill(ui, "M", t.mute, theme::WARN).clicked() {
                        app.checkpoint();
                        app.project.mixer[ti].mute = !t.mute;
                    }
                    if ti > 0 && widgets::pill(ui, "S", t.solo, theme::GOOD).clicked() {
                        app.checkpoint();
                        app.project.mixer[ti].solo = !t.solo;
                    }
                });
                let fx_names: Vec<&str> = t.effects.iter().map(|s| s.params.kind().name()).collect();
                let text = match fx_names.len() {
                    0 => "—".to_string(),
                    1..=3 => fx_names.join("\n"),
                    n => format!("{}\n{}\n+{} more", fx_names[0], fx_names[1], n - 2),
                };
                ui.label(RichText::new(text).small().color(theme::TEXT_DIM)).on_hover_text(fx_names.join("\n"));
                sends_ui(app, ui, ti, &t.sends);
                if gr > 0.5 {
                    ui.label(RichText::new(format!("GR {gr:.1} dB")).small().color(theme::WARN));
                }
            });
        })
        .response;
    let r = resp.interact(egui::Sense::click());
    if r.clicked() {
        app.selection = Selection::Track(ti);
    }
    r.context_menu(|ui| {
        if ti > 0 {
            ui.horizontal(|ui| {
                ui.label("Name");
                let mut name = app.project.mixer[ti].name.clone();
                let e = ui.add(egui::TextEdit::singleline(&mut name).desired_width(140.0));
                if e.gained_focus() {
                    app.checkpoint();
                }
                if e.changed() {
                    app.project.mixer[ti].name = name;
                    app.touch();
                }
            });
            ui.menu_button("Send to", |ui| {
                let mut any = false;
                for to in 1..app.project.mixer.len() {
                    let has = app.project.mixer[ti].sends.iter().any(|s| s.to == to);
                    if to == ti || has || !app.project.can_send(ti, to) {
                        continue;
                    }
                    any = true;
                    if ui.button(track_label(app, to)).clicked() {
                        app.checkpoint();
                        app.project.set_send(ti, to, -12.0);
                        ui.close();
                    }
                }
                if !any {
                    ui.label(RichText::new("No track available").color(theme::TEXT_DIM));
                }
            });
            if ui.button("Send to a new reverb bus").clicked() {
                app.checkpoint();
                app.project.add_reverb_bus(Some(ti));
                ui.close();
            }
            ui.separator();
            if ui.button(RichText::new("Delete track").color(theme::BAD)).on_hover_text("Its channels and clips go to the master").clicked() {
                delete = true;
                ui.close();
            }
        } else {
            ui.label(RichText::new("Master: everything ends up here").color(theme::TEXT_DIM));
        }
    });
    delete
}

/// One small row per send: target, level (drag), remove.
fn sends_ui(app: &mut EmberApp, ui: &mut egui::Ui, ti: usize, sends: &[ember_engine::project::MixSend]) {
    for s in sends {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let name = app.project.mixer.get(s.to).map(|t| t.name.clone()).unwrap_or_default();
            ui.label(RichText::new(format!("-> {}", s.to)).small().color(theme::ACCENT)).on_hover_text(format!("Send to {name} (after the fader)"));
            let mut db = s.level_db;
            let r = ui.add(egui::DragValue::new(&mut db).range(-60.0..=6.0).speed(0.2).suffix(" dB").max_decimals(1));
            if r.drag_started() || r.gained_focus() {
                app.checkpoint();
            }
            if r.changed() {
                app.project.set_send(ti, s.to, db);
                app.touch();
            }
            if ui.small_button("x").on_hover_text("Remove send").clicked() {
                app.checkpoint();
                app.project.remove_send(ti, s.to);
            }
        });
    }
}
