//! Ember Wave editor: presets, oscillators with wavetable view, filter,
//! envelopes, LFOs and the modulation matrix.

use eframe::egui::{self, Color32, Pos2, RichText, Sense, Stroke, StrokeKind};
use ember_dsp::instruments::wave::{bank, presets, FilterMode, Lfo, LfoShape, ModDest, ModSource, TableKind, WaveOsc, WaveParams, LFO_DIVISIONS, MAX_UNISON};

use crate::theme;
use crate::widgets::{param, param_int, param_log, toggle};

const OSC_COLORS: [Color32; 2] = [Color32::from_rgb(255, 106, 43), Color32::from_rgb(86, 196, 206)];

fn section(ui: &mut egui::Ui, title: &str, open: bool, body: impl FnOnce(&mut egui::Ui) -> bool) -> bool {
    egui::CollapsingHeader::new(RichText::new(title).strong()).default_open(open).show(ui, body).body_returned.unwrap_or(false)
}

/// Wavetable view: a few frames of the table stacked in perspective, the
/// current position drawn bright.
fn table_view(ui: &mut egui::Ui, osc: &WaveOsc, color: Color32) {
    let w = ui.available_width().max(160.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 70.0), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 3.0, theme::BG);
    let b = bank();
    let layers = 8;
    let n = 96;
    for k in (0..layers).rev() {
        let pos = k as f32 / (layers - 1) as f32;
        let shape = b.shape(osc.table, pos, n);
        let dx = pos * 40.0;
        let dy = -pos * 22.0;
        let width = rect.width() - 50.0;
        let pts: Vec<Pos2> = shape.iter().enumerate().map(|(i, v)| Pos2::new(rect.left() + 6.0 + dx + i as f32 / n as f32 * width, rect.bottom() - 26.0 + dy - v * 16.0)).collect();
        p.add(egui::Shape::line(pts, Stroke::new(1.0, color.gamma_multiply(0.18))));
    }
    let shape = b.shape(osc.table, osc.pos, n);
    let pos = osc.pos;
    let width = rect.width() - 50.0;
    let pts: Vec<Pos2> = shape.iter().enumerate().map(|(i, v)| Pos2::new(rect.left() + 6.0 + pos * 40.0 + i as f32 / n as f32 * width, rect.bottom() - 26.0 - pos * 22.0 - v * 16.0)).collect();
    p.add(egui::Shape::line(pts, Stroke::new(2.0, if osc.on { color } else { theme::TEXT_DIM })));
    p.rect_stroke(rect, 3.0, Stroke::new(1.0, theme::GRID_BAR), StrokeKind::Inside);
}

fn osc_ui(ui: &mut egui::Ui, i: usize, o: &mut WaveOsc) -> bool {
    let mut c = false;
    ui.horizontal(|ui| {
        c |= ui.checkbox(&mut o.on, "on").changed();
        egui::ComboBox::from_id_salt(("wave_table", i)).selected_text(o.table.name()).width(120.0).show_ui(ui, |ui| {
            for t in TableKind::ALL {
                c |= ui.selectable_value(&mut o.table, t, t.name()).changed();
            }
        });
    });
    table_view(ui, o, OSC_COLORS[i]);
    c |= param(ui, "Position", &mut o.pos, 0.0..=1.0, "");
    c |= param(ui, "Semi", &mut o.semi, -24.0..=24.0, " st");
    c |= param(ui, "Fine", &mut o.fine, -100.0..=100.0, " ct");
    c |= param(ui, "Level", &mut o.level, 0.0..=1.0, "");
    c |= param_int(ui, "Unison", &mut o.unison, 1..=MAX_UNISON as u8);
    if o.unison > 1 {
        c |= param(ui, "Detune", &mut o.detune, 0.0..=100.0, " ct");
        c |= param(ui, "Spread", &mut o.spread, 0.0..=1.0, "");
    }
    c
}

fn lfo_view(ui: &mut egui::Ui, l: &Lfo) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(120.0), 28.0), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 3.0, theme::BG);
    let n = 80;
    // Two cycles; the random shape shows a fixed example pattern.
    let held = [0.6, -0.3, 0.9, -0.8];
    let pts: Vec<Pos2> = (0..=n)
        .map(|i| {
            let x = i as f32 / n as f32 * 2.0;
            let v = l.shape.value(x.fract(), held[(x * 2.0) as usize % 4]);
            Pos2::new(rect.left() + i as f32 / n as f32 * rect.width(), rect.center().y - v * rect.height() * 0.4)
        })
        .collect();
    p.add(egui::Shape::line(pts, Stroke::new(1.5, theme::ACCENT)));
}

fn lfo_ui(ui: &mut egui::Ui, i: usize, l: &mut Lfo) -> bool {
    let mut c = false;
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt(("lfo_shape", i)).selected_text(l.shape.name()).width(80.0).show_ui(ui, |ui| {
            for s in LfoShape::ALL {
                c |= ui.selectable_value(&mut l.shape, s, s.name()).changed();
            }
        });
        c |= ui.checkbox(&mut l.sync, "sync").on_hover_text("Follow the song tempo").changed();
        c |= ui.checkbox(&mut l.retrig, "retrig").on_hover_text("Restart with every note").changed();
    });
    lfo_view(ui, l);
    if l.sync {
        let cur = LFO_DIVISIONS.iter().find(|d| (d.0 - l.beats).abs() < 1e-3).map_or("custom", |d| d.1);
        ui.horizontal(|ui| {
            ui.add_sized([86.0, 18.0], egui::Label::new(RichText::new("Rate").color(theme::TEXT_DIM)));
            egui::ComboBox::from_id_salt(("lfo_div", i)).selected_text(cur).width(80.0).show_ui(ui, |ui| {
                let mut divs = LFO_DIVISIONS;
                divs.sort_by(|a, b| a.0.total_cmp(&b.0));
                for (beats, name) in divs {
                    if ui.selectable_label((beats - l.beats).abs() < 1e-3, name).clicked() {
                        l.beats = beats;
                        c = true;
                    }
                }
            });
        });
    } else {
        c |= param_log(ui, "Rate", &mut l.hz, 0.05..=30.0, " Hz");
    }
    c
}

fn matrix_ui(ui: &mut egui::Ui, p: &mut WaveParams) -> bool {
    let mut c = false;
    egui::Grid::new("wave_matrix").num_columns(3).spacing([4.0, 3.0]).show(ui, |ui| {
        ui.label(RichText::new("Source").small().color(theme::TEXT_DIM));
        ui.label(RichText::new("Destination").small().color(theme::TEXT_DIM));
        ui.label(RichText::new("Amount").small().color(theme::TEXT_DIM));
        ui.end_row();
        for (k, s) in p.matrix.iter_mut().enumerate() {
            egui::ComboBox::from_id_salt(("mod_src", k)).selected_text(s.source.name()).width(70.0).show_ui(ui, |ui| {
                for x in ModSource::ALL {
                    c |= ui.selectable_value(&mut s.source, x, x.name()).changed();
                }
            });
            egui::ComboBox::from_id_salt(("mod_dst", k)).selected_text(s.dest.name()).width(110.0).show_ui(ui, |ui| {
                for x in ModDest::ALL {
                    c |= ui.selectable_value(&mut s.dest, x, x.name()).changed();
                }
            });
            let active = s.source != ModSource::None && s.dest != ModDest::None;
            let r = ui.add_enabled(active, egui::Slider::new(&mut s.amount, -1.0..=1.0).max_decimals(3).show_value(true));
            c |= r.on_hover_text(format!("1.0 = {}", s.dest.unit())).changed();
            ui.end_row();
        }
    });
    c
}

pub fn show(ui: &mut egui::Ui, p: &mut WaveParams, adsr: impl Fn(&mut egui::Ui, &str, &mut ember_dsp::env::AdsrParams) -> bool) -> bool {
    let mut c = false;
    ui.add_space(6.0);
    ui.label(RichText::new("Ember Wave (wavetable synth)").strong().color(theme::ACCENT));
    ui.horizontal(|ui| {
        ui.label("Preset");
        egui::ComboBox::from_id_salt("wave_preset").selected_text("Load…").width(140.0).show_ui(ui, |ui| {
            for (name, pp) in presets() {
                if ui.selectable_label(false, name).clicked() {
                    *p = pp;
                    c = true;
                }
            }
        });
    });
    for i in 0..2 {
        c |= section(ui, &format!("Oscillator {}", i + 1), i == 0, |ui| osc_ui(ui, i, &mut p.osc[i]));
    }
    c |= section(ui, "Sub & noise", false, |ui| {
        let mut c = param(ui, "Sub (−1 oct)", &mut p.sub, 0.0..=1.0, "");
        c |= param(ui, "Noise", &mut p.noise, 0.0..=1.0, "");
        c
    });
    c |= section(ui, "Filter", true, |ui| {
        let mut c = false;
        ui.horizontal(|ui| {
            ui.add_sized([86.0, 18.0], egui::Label::new(RichText::new("Mode").color(theme::TEXT_DIM)));
            egui::ComboBox::from_id_salt("wave_filter").selected_text(p.filter.name()).width(110.0).show_ui(ui, |ui| {
                for m in FilterMode::ALL {
                    c |= ui.selectable_value(&mut p.filter, m, m.name()).changed();
                }
            });
        });
        if p.filter != FilterMode::Off {
            c |= param_log(ui, "Cutoff", &mut p.cutoff, 20.0..=20000.0, " Hz");
            c |= param(ui, "Resonance", &mut p.resonance, 0.0..=1.0, "");
            c |= param(ui, "Key track", &mut p.key_track, 0.0..=1.0, "");
        }
        c |= param(ui, "Drive", &mut p.drive, 0.0..=1.0, "");
        c
    });
    c |= section(ui, "Envelopes", false, |ui| {
        let mut c = adsr(ui, "Amp", &mut p.amp_env);
        c |= adsr(ui, "Env 2 (modulation)", &mut p.env2);
        c
    });
    for i in 0..2 {
        c |= section(ui, &format!("LFO {}", i + 1), false, |ui| lfo_ui(ui, i, &mut p.lfo[i]));
    }
    c |= section(ui, "Modulation matrix", true, |ui| matrix_ui(ui, p));
    c |= section(ui, "Voice", false, |ui| {
        let mut c = toggle(ui, "Mono / legato", &mut p.mono);
        if p.mono {
            c |= param_log(ui, "Glide", &mut p.glide, 1.0..=2000.0, " ms");
        }
        c |= param(ui, "Gain", &mut p.gain_db, -36.0..=12.0, " dB");
        c
    });
    c
}
