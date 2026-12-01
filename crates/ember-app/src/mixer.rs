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
        ui.label(RichText::new("Click a strip to edit its effects in the inspector").small().color(theme::TEXT_DIM));
    });
    ui.separator();
    egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            for ti in 0..app.project.mixer.len() {
                strip(app, ui, ti);
            }
        });
    });
}

fn strip(app: &mut EmberApp, ui: &mut egui::Ui, ti: usize) {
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
                if gr > 0.5 {
                    ui.label(RichText::new(format!("GR {gr:.1} dB")).small().color(theme::WARN));
                }
            });
        })
        .response;
    if resp.interact(egui::Sense::click()).clicked() {
        app.selection = Selection::Track(ti);
    }
}
