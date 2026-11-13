//! Small reusable widgets.

use eframe::egui::{self, Color32, Rect, Sense, Stroke, Ui, Vec2};

use crate::theme;

/// Labeled horizontal slider; returns true when the value changed.
pub fn param(ui: &mut Ui, label: &str, value: &mut f32, range: std::ops::RangeInclusive<f32>, suffix: &str) -> bool {
    ui.horizontal(|ui| {
        ui.add_sized([86.0, 18.0], egui::Label::new(egui::RichText::new(label).color(theme::TEXT_DIM)));
        ui.add(egui::Slider::new(value, range).suffix(suffix).max_decimals(2)).changed()
    })
    .inner
}

/// Integer parameter (keys, groups, voice counts).
pub fn param_int(ui: &mut Ui, label: &str, value: &mut u8, range: std::ops::RangeInclusive<u8>) -> bool {
    ui.horizontal(|ui| {
        ui.add_sized([86.0, 18.0], egui::Label::new(egui::RichText::new(label).color(theme::TEXT_DIM)));
        ui.add(egui::Slider::new(value, range)).changed()
    })
    .inner
}

/// Logarithmic slider for frequencies / times.
pub fn param_log(ui: &mut Ui, label: &str, value: &mut f32, range: std::ops::RangeInclusive<f32>, suffix: &str) -> bool {
    ui.horizontal(|ui| {
        ui.add_sized([86.0, 18.0], egui::Label::new(egui::RichText::new(label).color(theme::TEXT_DIM)));
        ui.add(egui::Slider::new(value, range).logarithmic(true).suffix(suffix).max_decimals(1)).changed()
    })
    .inner
}

pub fn toggle(ui: &mut Ui, label: &str, value: &mut bool) -> bool {
    ui.checkbox(value, label).changed()
}

/// Stereo peak meter (values are linear peaks).
pub fn meter(ui: &mut Ui, size: Vec2, l: f32, r: f32) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 2.0, theme::BG);
    let half = rect.width() / 2.0;
    for (i, v) in [l, r].into_iter().enumerate() {
        let db = 20.0 * v.max(1e-6).log10();
        let frac = ((db + 60.0) / 66.0).clamp(0.0, 1.0); // -60..+6 dB
        let x0 = rect.left() + i as f32 * half + 1.0;
        let bar = Rect::from_min_max(egui::pos2(x0, rect.bottom() - rect.height() * frac), egui::pos2(x0 + half - 2.0, rect.bottom()));
        let color = if db > -0.1 {
            theme::BAD
        } else if db > -6.0 {
            theme::WARN
        } else {
            theme::GOOD
        };
        p.rect_filled(bar, 1.0, color);
    }
    // 0 dB tick
    let y0 = rect.bottom() - rect.height() * (60.0 / 66.0);
    p.line_segment([egui::pos2(rect.left(), y0), egui::pos2(rect.right(), y0)], Stroke::new(1.0, theme::TEXT_DIM));
}

/// A colored rounded "pill" button used for mute/solo.
pub fn pill(ui: &mut Ui, text: &str, on: bool, on_color: Color32) -> egui::Response {
    let fill = if on { on_color } else { theme::SURFACE };
    let txt = egui::RichText::new(text).color(if on { Color32::BLACK } else { theme::TEXT_DIM }).small();
    ui.add(egui::Button::new(txt).fill(fill).min_size(egui::vec2(20.0, 18.0)))
}
