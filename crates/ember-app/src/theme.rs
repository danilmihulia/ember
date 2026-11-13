//! Ember's own look: warm charcoal surfaces with an ember-orange accent.

use eframe::egui::{self, Color32, CornerRadius, Stroke};

pub const ACCENT: Color32 = Color32::from_rgb(255, 106, 43);
pub const ACCENT_DIM: Color32 = Color32::from_rgb(140, 62, 30);
pub const BG: Color32 = Color32::from_rgb(22, 21, 24);
pub const PANEL: Color32 = Color32::from_rgb(30, 29, 33);
pub const SURFACE: Color32 = Color32::from_rgb(40, 38, 44);
pub const SURFACE_HI: Color32 = Color32::from_rgb(54, 51, 59);
pub const GRID: Color32 = Color32::from_rgb(48, 46, 52);
pub const GRID_BAR: Color32 = Color32::from_rgb(78, 74, 84);
pub const TEXT: Color32 = Color32::from_rgb(228, 224, 232);
pub const TEXT_DIM: Color32 = Color32::from_rgb(140, 135, 148);
pub const GOOD: Color32 = Color32::from_rgb(98, 200, 120);
pub const WARN: Color32 = Color32::from_rgb(240, 190, 60);
pub const BAD: Color32 = Color32::from_rgb(235, 70, 70);
pub const SLIDE: Color32 = Color32::from_rgb(120, 170, 255);

/// Per-channel colors so rows/notes/clips are easy to tell apart.
pub fn channel_color(i: usize) -> Color32 {
    const C: [Color32; 8] = [
        Color32::from_rgb(255, 106, 43),
        Color32::from_rgb(250, 190, 70),
        Color32::from_rgb(120, 200, 110),
        Color32::from_rgb(80, 190, 200),
        Color32::from_rgb(110, 140, 255),
        Color32::from_rgb(180, 120, 250),
        Color32::from_rgb(240, 100, 170),
        Color32::from_rgb(200, 200, 200),
    ];
    C[i % C.len()]
}

pub fn apply(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = BG;
    v.faint_bg_color = SURFACE;
    v.selection.bg_fill = ACCENT_DIM;
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.hyperlink_color = ACCENT;
    let r = CornerRadius::same(4);
    v.widgets.noninteractive.bg_fill = PANEL;
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_DIM);
    // bg_fill = slider rails / checkboxes: must contrast with panels and frames.
    v.widgets.inactive.bg_fill = Color32::from_rgb(74, 70, 80);
    v.widgets.inactive.weak_bg_fill = SURFACE;
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.inactive.corner_radius = r;
    v.widgets.hovered.bg_fill = SURFACE_HI;
    v.widgets.hovered.weak_bg_fill = SURFACE_HI;
    v.widgets.hovered.corner_radius = r;
    v.widgets.active.bg_fill = ACCENT_DIM;
    v.widgets.active.weak_bg_fill = ACCENT_DIM;
    v.widgets.active.corner_radius = r;
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(6.0, 4.0);
        s.spacing.button_padding = egui::vec2(8.0, 3.0);
    });
}
