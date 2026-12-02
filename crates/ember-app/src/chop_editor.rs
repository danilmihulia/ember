//! Ember Chop editor: waveform with slice markers, auto / even slicing,
//! audition by clicking a slice, and "slices → pattern".
//!
//! Click a slice: hear it · drag a marker: move it · double-click: add a marker ·
//! right-click a marker: remove it.

use std::sync::Arc;

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind};
use ember_dsp::instruments::chop::{slice_by_transients, slice_evenly, snap_to_zero, PlayMode, MAX_SLICES};
use ember_dsp::sample::SampleData;
use ember_engine::project::ChopInstrument;

use crate::piano::key_name;
use crate::theme;
use crate::widgets::{param, param_int, toggle};

pub enum Action {
    None,
    Load,
    /// Key to audition.
    Audition(u8),
    ToPattern,
}

#[derive(Clone)]
struct View {
    peaks_for: usize,
    peaks: Arc<Vec<(f32, f32)>>,
    sensitivity: f32,
    snap: bool,
    drag: Option<usize>,
}

impl Default for View {
    fn default() -> Self {
        Self { peaks_for: 0, peaks: Arc::new(vec![]), sensitivity: 0.5, snap: true, drag: None }
    }
}

const BUCKETS: usize = 800;

fn peaks(s: &SampleData) -> Vec<(f32, f32)> {
    let c = s.channels.max(1);
    let n = s.frames();
    (0..BUCKETS)
        .map(|b| {
            let a = b * n / BUCKETS;
            let e = ((b + 1) * n / BUCKETS).max(a + 1).min(n);
            (a..e).fold((0.0f32, 0.0f32), |m, i| {
                let v = (0..c).map(|k| s.data[i * c + k]).sum::<f32>() / c as f32;
                (m.0.min(v), m.1.max(v))
            })
        })
        .collect()
}

pub fn show(ui: &mut egui::Ui, ci: &mut ChopInstrument) -> (bool, Action) {
    let mut c = false;
    let mut act = Action::None;
    ui.add_space(6.0);
    ui.label(RichText::new("Ember Chop (sample chopper)").strong().color(theme::ACCENT));
    ui.horizontal(|ui| {
        if ui.button("Load sound…").on_hover_text("WAV, MP3, FLAC, OGG or AIFF").clicked() {
            act = Action::Load;
        }
        if let Some(s) = &ci.sample {
            ui.label(RichText::new(s.label()).color(theme::TEXT_DIM));
        }
    });
    let Some(data) = ci.data.clone() else {
        ui.label(RichText::new("Load a loop, a song or a vocal — Ember cuts it into slices, one key each.").color(theme::TEXT_DIM));
        return (c, act);
    };
    let id = ui.make_persistent_id("chop_view");
    let mut view: View = ui.data_mut(|d| d.get_temp(id)).unwrap_or_default();
    let key_ptr = Arc::as_ptr(&data) as usize;
    if view.peaks_for != key_ptr {
        view.peaks = Arc::new(peaks(&data));
        view.peaks_for = key_ptr;
    }
    let frames = data.frames().max(1);
    let p = &mut ci.params;

    // Slicing tools.
    ui.horizontal_wrapped(|ui| {
        if ui.button("Slice at hits").on_hover_text("Cut where drums / notes start").clicked() {
            p.slices = slice_by_transients(&data, view.sensitivity);
            if view.snap {
                snap_to_zero(&data, &mut p.slices);
            }
            c = true;
        }
        ui.add(egui::Slider::new(&mut view.sensitivity, 0.0..=1.0).text("sensitivity").max_decimals(2));
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("Even:");
        for n in [4usize, 8, 16, 32, 64] {
            if ui.small_button(n.to_string()).clicked() {
                p.slices = slice_evenly(frames, n);
                if view.snap {
                    snap_to_zero(&data, &mut p.slices);
                }
                c = true;
            }
        }
        ui.checkbox(&mut view.snap, "snap to zero").on_hover_text("Move cuts to quiet points — no clicks");
    });

    // Waveform with slices.
    let w = ui.available_width().max(200.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 110.0), Sense::click_and_drag());
    let pnt = ui.painter_at(rect);
    pnt.rect_filled(rect, 3.0, theme::BG);
    let x_of = |f: u32| rect.left() + f as f32 / frames as f32 * rect.width();
    let f_of = |x: f32| (((x - rect.left()) / rect.width()).clamp(0.0, 1.0) * frames as f32) as u32;
    for i in 0..p.slices.len() {
        let a = x_of(p.slices[i]);
        let b = p.slices.get(i + 1).map_or(rect.right(), |&e| x_of(e));
        let col = if i % 2 == 0 { Color32::from_rgba_unmultiplied(255, 106, 43, 22) } else { Color32::from_rgba_unmultiplied(86, 196, 206, 22) };
        pnt.rect_filled(Rect::from_min_max(Pos2::new(a, rect.top()), Pos2::new(b, rect.bottom())), 0.0, col);
    }
    let mid = rect.center().y;
    let half = rect.height() * 0.45;
    for (k, (lo, hi)) in view.peaks.iter().enumerate() {
        let x = rect.left() + (k as f32 + 0.5) / BUCKETS as f32 * rect.width();
        pnt.line_segment([Pos2::new(x, mid - hi.min(1.0) * half), Pos2::new(x, mid - lo.max(-1.0) * half + 0.5)], Stroke::new(1.0, theme::TEXT_DIM));
    }
    let mut last_label = f32::MIN;
    for (i, &s) in p.slices.iter().enumerate() {
        let x = x_of(s);
        pnt.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0, theme::ACCENT));
        // Numbers only where they fit.
        if x - last_label >= 16.0 {
            pnt.text(Pos2::new(x + 2.0, rect.top() + 1.0), Align2::LEFT_TOP, format!("{}", i + 1), FontId::proportional(9.0), theme::ACCENT);
            last_label = x;
        }
    }
    pnt.rect_stroke(rect, 3.0, Stroke::new(1.0, theme::GRID_BAR), StrokeKind::Inside);

    let near = |x: f32, slices: &[u32]| slices.iter().enumerate().skip(1).find(|(_, &s)| (x_of(s) - x).abs() < 5.0).map(|(i, _)| i);
    let slice_at = |f: u32, slices: &[u32]| slices.iter().rposition(|&s| s <= f);
    if resp.drag_started() {
        view.drag = resp.interact_pointer_pos().and_then(|pt| near(pt.x, &p.slices));
    }
    if resp.dragged() {
        if let (Some(i), Some(pt)) = (view.drag, resp.interact_pointer_pos()) {
            let lo = p.slices[i - 1] + 1;
            let hi = p.slices.get(i + 1).map_or(frames as u32 - 1, |&e| e - 1);
            p.slices[i] = f_of(pt.x).clamp(lo, hi.max(lo));
            c = true;
        }
    }
    if resp.drag_stopped() {
        view.drag = None;
    }
    if resp.clicked() {
        if let Some(pt) = resp.interact_pointer_pos() {
            if let Some(i) = slice_at(f_of(pt.x), &p.slices) {
                act = Action::Audition(p.base_key.saturating_add(i as u8));
            }
        }
    }
    if resp.double_clicked() {
        if let Some(pt) = resp.interact_pointer_pos() {
            let f = f_of(pt.x);
            if p.slices.len() < MAX_SLICES && !p.slices.contains(&f) {
                if p.slices.is_empty() && f > 0 {
                    p.slices.push(0);
                }
                let pos = p.slices.partition_point(|&s| s < f);
                p.slices.insert(pos, f);
                c = true;
            }
        }
    }
    if resp.secondary_clicked() {
        if let Some(pt) = resp.interact_pointer_pos().or(resp.hover_pos()) {
            if let Some(i) = near(pt.x, &p.slices) {
                p.slices.remove(i);
                c = true;
            }
        }
    }
    if let Some(pt) = resp.hover_pos() {
        if near(pt.x, &p.slices).is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
    }
    let n = p.slices.len();
    let keys = if n > 0 { format!("keys {} – {}", key_name(p.base_key), key_name(p.base_key.saturating_add(n as u8 - 1))) } else { String::new() };
    ui.label(RichText::new(format!("{n} slices · {keys} · click: listen · drag line: move · double-click: add · right-click line: remove")).small().color(theme::TEXT_DIM));
    if ui.add_enabled(n > 0, egui::Button::new("Slices -> pattern")).on_hover_text("Write the slices into the current pattern in their original order, ready to rearrange").clicked() {
        act = Action::ToPattern;
    }

    // Playback.
    c |= param_int(ui, "First key", &mut p.base_key, 0..=127);
    ui.horizontal(|ui| {
        c |= ui.selectable_value(&mut p.mode, PlayMode::OneShot, "One-shot").changed();
        c |= ui.selectable_value(&mut p.mode, PlayMode::Gate, "Gate (stop on release)").changed();
    });
    c |= toggle(ui, "Mono (a new slice cuts the last)", &mut p.mono);
    c |= toggle(ui, "Reverse", &mut p.reverse);
    c |= param(ui, "Pitch", &mut p.pitch, -24.0..=24.0, " st");
    c |= param(ui, "Attack", &mut p.attack, 0.0..=200.0, " ms");
    c |= param(ui, "Release", &mut p.release, 1.0..=500.0, " ms");
    c |= param(ui, "Gain", &mut p.gain_db, -24.0..=12.0, " dB");
    ui.data_mut(|d| d.insert_temp(id, view));
    (c, act)
}
