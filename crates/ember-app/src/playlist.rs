//! Playlist (arrangement): place pattern clips on rows along a bar timeline.
//!
//! Click empty: place current pattern · drag clip: move · drag right edge: resize ·
//! right-click clip: delete · double-click clip: select its pattern.

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind};
use ember_engine::project::{Clip, BAR_TICKS};

use crate::app::EmberApp;
use crate::theme;

const ROW_H: f32 = 40.0;
const HEADER_W: f32 = 70.0;
const RULER_H: f32 = 18.0;

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Move { idx: usize, grab_bars: i64, orig: Clip },
    Resize { idx: usize, orig: Clip },
}

pub struct PlaylistState {
    pub bar_w: f32,
    drag: Drag,
}

impl Default for PlaylistState {
    fn default() -> Self {
        Self { bar_w: 60.0, drag: Drag::None }
    }
}

pub fn show(app: &mut EmberApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label("Zoom");
        ui.add(egui::Slider::new(&mut app.playlist.bar_w, 20.0..=160.0).show_value(false));
        if ui.button("+ Row").clicked() {
            app.checkpoint();
            app.project.playlist_rows += 1;
        }
        ui.label(RichText::new("Click: place current pattern · drag: move · edge: resize · right-click: delete").small().color(theme::TEXT_DIM));
    });
    ui.separator();

    let song_bars = (app.project.song_len_ticks() / BAR_TICKS + 8).max(32);
    let rows = app.project.playlist_rows.max(1);
    let bar_w = app.playlist.bar_w;
    let size = egui::vec2(HEADER_W + song_bars as f32 * bar_w, RULER_H + rows as f32 * ROW_H);
    let clips = app.project.playlist.clone();
    let playhead = if app.is_playing() && app.song_mode { Some(app.position_ticks()) } else { None };
    let pattern_names: Vec<(u32, String, usize)> = app.project.patterns.iter().enumerate().map(|(i, p)| (p.id, p.name.clone(), i)).collect();

    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let p = ui.painter_at(rect);
        let o = rect.min;
        let gx = o.x + HEADER_W;
        let gy = o.y + RULER_H;
        let tick_x = |t: f64| gx + (t / BAR_TICKS as f64) as f32 * bar_w;
        let to_bar = |x: f32| ((x - gx) / bar_w).floor().max(0.0) as i64;
        let to_row = |y: f32| (((y - gy) / ROW_H).floor().max(0.0) as usize).min(rows - 1);
        let clip_rect = |c: &Clip| {
            Rect::from_min_max(Pos2::new(tick_x(c.start as f64), gy + c.track as f32 * ROW_H + 2.0), Pos2::new(tick_x((c.start + c.len) as f64), gy + (c.track + 1) as f32 * ROW_H - 2.0))
        };

        // Ruler + grid
        p.rect_filled(Rect::from_min_size(o, egui::vec2(size.x, RULER_H)), 0.0, theme::BG);
        for b in 0..=song_bars {
            let x = gx + b as f32 * bar_w;
            let strong = b % 4 == 0;
            p.line_segment([Pos2::new(x, gy), Pos2::new(x, rect.bottom())], Stroke::new(1.0, if strong { theme::GRID_BAR } else { theme::GRID }));
            if strong || bar_w > 40.0 {
                p.text(Pos2::new(x + 3.0, o.y + 2.0), Align2::LEFT_TOP, format!("{}", b + 1), FontId::proportional(10.0), theme::TEXT_DIM);
            }
        }
        for r in 0..rows {
            let y = gy + r as f32 * ROW_H;
            p.line_segment([Pos2::new(o.x, y), Pos2::new(rect.right(), y)], Stroke::new(1.0, theme::GRID));
            p.text(Pos2::new(o.x + 6.0, y + ROW_H / 2.0), Align2::LEFT_CENTER, format!("Track {}", r + 1), FontId::proportional(11.0), theme::TEXT_DIM);
        }
        // Clips
        for (i, c) in clips.iter().enumerate() {
            let r = clip_rect(c);
            let (name, color) = pattern_names
                .iter()
                .find(|(id, _, _)| *id == c.pattern)
                .map(|(_, n, idx)| (n.clone(), theme::channel_color(*idx)))
                .unwrap_or(("?".into(), theme::TEXT_DIM));
            p.rect_filled(r, 3.0, Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 150));
            let sel = matches!(app.playlist.drag, Drag::Move { idx, .. } | Drag::Resize { idx, .. } if idx == i);
            p.rect_stroke(r, 3.0, Stroke::new(if sel { 2.0 } else { 1.0 }, color), StrokeKind::Inside);
            p.text(r.left_top() + egui::vec2(4.0, 3.0), Align2::LEFT_TOP, name, FontId::proportional(11.0), Color32::BLACK);
            // Repeat markers when the clip is longer than its pattern.
            if let Some(pl) = app.project.pattern(c.pattern).map(|pp| pp.len_ticks()) {
                let mut t = c.start + pl;
                while t < c.start + c.len {
                    let x = tick_x(t as f64);
                    p.line_segment([Pos2::new(x, r.top() + 4.0), Pos2::new(x, r.bottom() - 4.0)], Stroke::new(1.0, Color32::from_black_alpha(120)));
                    t += pl;
                }
            }
        }
        if let Some(t) = playhead {
            let x = tick_x(t);
            p.line_segment([Pos2::new(x, o.y), Pos2::new(x, rect.bottom())], Stroke::new(2.0, theme::TEXT));
        }

        // ---- Interaction -------------------------------------------------
        let pointer = resp.interact_pointer_pos().or(resp.hover_pos());
        let hit = |pt: Pos2| -> Option<(usize, bool)> {
            clips.iter().enumerate().rev().find_map(|(i, c)| {
                let r = clip_rect(c);
                r.contains(pt).then(|| (i, pt.x > r.right() - 8.0))
            })
        };
        // Click on the ruler: seek (song mode).
        if resp.clicked() {
            if let Some(pt) = pointer {
                if pt.y < gy && pt.x >= gx {
                    let t = to_bar(pt.x) as f64 * BAR_TICKS as f64;
                    app.send(ember_engine::audio::Command::Seek(t));
                }
            }
        }
        if resp.drag_started() {
            if let Some(pt) = pointer.filter(|pt| pt.y >= gy) {
                if let Some((i, edge)) = hit(pt) {
                    app.checkpoint();
                    let c = clips[i];
                    app.playlist.drag = if edge {
                        Drag::Resize { idx: i, orig: c }
                    } else {
                        Drag::Move { idx: i, grab_bars: to_bar(pt.x) - (c.start / BAR_TICKS) as i64, orig: c }
                    };
                }
            }
        }
        if resp.dragged() {
            if let Some(pt) = pointer {
                let d = app.playlist.drag;
                if let Some(list) = Some(&mut app.project.playlist) {
                    match d {
                        Drag::Move { idx, grab_bars, orig } => {
                            if let Some(c) = list.get_mut(idx) {
                                c.start = ((to_bar(pt.x) - grab_bars).max(0) as u32) * BAR_TICKS;
                                c.track = to_row(pt.y);
                                let _ = orig;
                            }
                        }
                        Drag::Resize { idx, orig } => {
                            if let Some(c) = list.get_mut(idx) {
                                let end_bar = ((pt.x - gx) / bar_w).round().max(0.0) as u32;
                                c.len = (end_bar * BAR_TICKS).saturating_sub(orig.start).max(BAR_TICKS);
                            }
                        }
                        Drag::None => {}
                    }
                }
                if d != Drag::None {
                    app.touch();
                }
            }
        }
        if resp.drag_stopped() {
            app.playlist.drag = Drag::None;
        }
        if resp.clicked() {
            if let Some(pt) = pointer.filter(|pt| pt.y >= gy && pt.x >= gx) {
                if hit(pt).is_none() {
                    if let Some(pat) = app.project.pattern(app.current_pattern) {
                        let len = pat.len_ticks().div_ceil(BAR_TICKS) * BAR_TICKS;
                        let clip = Clip { pattern: pat.id, track: to_row(pt.y), start: to_bar(pt.x) as u32 * BAR_TICKS, len };
                        app.checkpoint();
                        app.project.playlist.push(clip);
                    }
                }
            }
        }
        if resp.double_clicked() {
            if let Some((i, _)) = pointer.and_then(hit) {
                app.current_pattern = clips[i].pattern;
            }
        }
        if resp.secondary_clicked() {
            if let Some((i, _)) = pointer.and_then(hit) {
                app.checkpoint();
                app.project.playlist.remove(i);
            }
        }
        if let Some(pt) = resp.hover_pos() {
            if let Some((_, edge)) = hit(pt) {
                ui.ctx().set_cursor_icon(if edge { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::Grab });
            }
        }
    });
}
