//! Ember Glitch editor: a 16-step strip of modes (paint with the selected
//! brush) and a volume lane (click / drag to draw), plus pattern presets.

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind};
use ember_dsp::effects::glitch::{patterns, random_pattern, GlitchParams, StepMode, GRIDS, STEPS};

use crate::theme;
use crate::widgets::param;

fn mode_color(m: StepMode) -> Color32 {
    match m {
        StepMode::Thru => theme::GRID,
        StepMode::Mute => Color32::from_rgb(90, 90, 100),
        StepMode::Stutter => Color32::from_rgb(255, 106, 43),
        StepMode::Repeat => Color32::from_rgb(240, 190, 60),
        StepMode::Reverse => Color32::from_rgb(190, 120, 255),
        StepMode::Slow => Color32::from_rgb(86, 196, 206),
        StepMode::TapeStop => Color32::from_rgb(110, 150, 255),
        StepMode::Double => Color32::from_rgb(255, 110, 180),
    }
}

#[derive(Clone, Copy)]
struct Brush(StepMode);

pub fn show(ui: &mut egui::Ui, p: &mut GlitchParams) -> bool {
    let mut c = false;
    let id = ui.make_persistent_id("glitch_brush");
    let mut brush = ui.data_mut(|d| d.get_temp::<Brush>(id)).map_or(StepMode::Stutter, |b| b.0);
    ui.horizontal(|ui| {
        ui.label("Pattern");
        egui::ComboBox::from_id_salt("glitch_pat").selected_text("Load…").width(120.0).show_ui(ui, |ui| {
            for (name, pp) in patterns() {
                if ui.selectable_label(false, name).clicked() {
                    let mix = p.mix;
                    *p = pp;
                    p.mix = mix;
                    c = true;
                }
            }
        });
        if ui.button("Randomize").on_hover_text("A new random pattern").clicked() {
            let seed = ui.ctx().input(|i| (i.time * 1000.0) as u32);
            let mix = p.mix;
            *p = random_pattern(seed, p.grid);
            p.mix = mix;
            c = true;
        }
    });
    // Brushes.
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Paint:").small().color(theme::TEXT_DIM));
        for m in StepMode::ALL {
            let txt = RichText::new(m.name()).small().color(if m == StepMode::Thru { theme::TEXT } else { mode_color(m) });
            if ui.selectable_label(brush == m, txt).clicked() {
                brush = m;
            }
        }
    });
    // Step strip: modes on top, volume below.
    let w = ui.available_width().max(200.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 96.0), Sense::click_and_drag());
    let pnt = ui.painter_at(rect);
    let cell = rect.width() / STEPS as f32;
    let mode_h = 30.0;
    let vol_top = rect.top() + mode_h + 4.0;
    for i in 0..STEPS {
        let x0 = rect.left() + i as f32 * cell;
        let s = p.steps[i];
        let mr = Rect::from_min_size(Pos2::new(x0 + 1.0, rect.top()), egui::vec2(cell - 2.0, mode_h));
        pnt.rect_filled(mr, 3.0, mode_color(s.mode).gamma_multiply(if s.mode == StepMode::Thru { 1.0 } else { 0.85 }));
        if i % 4 == 0 {
            pnt.rect_stroke(mr, 3.0, Stroke::new(1.0, theme::GRID_BAR), StrokeKind::Inside);
        }
        pnt.text(mr.center(), Align2::CENTER_CENTER, s.mode.short(), FontId::proportional(11.0), Color32::BLACK);
        let vr = Rect::from_min_max(Pos2::new(x0 + 1.0, vol_top), Pos2::new(x0 + cell - 1.0, rect.bottom()));
        pnt.rect_filled(vr, 2.0, theme::BG);
        let h = vr.height() * s.vol.clamp(0.0, 1.0);
        pnt.rect_filled(Rect::from_min_max(Pos2::new(vr.left(), vr.bottom() - h), vr.max), 2.0, theme::ACCENT.gamma_multiply(0.8));
    }
    if let Some(pt) = resp.interact_pointer_pos() {
        if resp.clicked() || resp.dragged() {
            let i = (((pt.x - rect.left()) / cell) as usize).min(STEPS - 1);
            if pt.y < rect.top() + mode_h + 2.0 {
                if p.steps[i].mode != brush {
                    p.steps[i].mode = brush;
                    c = true;
                }
            } else {
                let v = ((rect.bottom() - pt.y) / (rect.bottom() - vol_top)).clamp(0.0, 1.0);
                let v = (v * 20.0).round() / 20.0;
                if p.steps[i].vol != v {
                    p.steps[i].vol = v;
                    c = true;
                }
            }
        }
    }
    if resp.secondary_clicked() {
        if let Some(pt) = resp.interact_pointer_pos().or(resp.hover_pos()) {
            let i = (((pt.x - rect.left()) / cell) as usize).min(STEPS - 1);
            p.steps[i] = Default::default();
            c = true;
        }
    }
    ui.label(RichText::new("Top row: click/drag to paint the mode · bottom: draw the volume · right-click: reset step. Works while the song plays.").small().color(theme::TEXT_DIM));
    ui.horizontal(|ui| {
        ui.label("Step");
        for (beats, name) in GRIDS {
            if ui.selectable_label((p.grid - beats).abs() < 1e-4, name).clicked() {
                p.grid = beats;
                c = true;
            }
        }
    });
    c |= param(ui, "Mix", &mut p.mix, 0.0..=1.0, "");
    c |= param(ui, "Smooth", &mut p.smooth, 0.5..=20.0, " ms");
    ui.data_mut(|d| d.insert_temp(id, Brush(brush)));
    c
}
