//! Piano roll for the selected channel in the current pattern.
//!
//! Click empty grid: add note · drag note: move · drag right edge: resize ·
//! right-click: delete · Alt+click: toggle 808 slide · scroll wheel over a note: velocity.

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind};
use ember_engine::project::{Note, STEP_TICKS};

use crate::app::{EmberApp, Selection};
use crate::theme;

const KEY_H: f32 = 14.0;
const KEYS_W: f32 = 46.0;
const LOW_KEY: u8 = 24; // C1
const HIGH_KEY: u8 = 96; // C7

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Move { idx: usize, grab_ticks: i64, grab_key: i32, orig: Note },
    Resize { idx: usize, orig: Note },
}

pub struct PianoState {
    /// Pixels per 1/16 step.
    pub zoom: f32,
    /// Snap in ticks.
    pub snap: u32,
    /// Length of newly drawn notes, ticks.
    pub new_len: u32,
    drag: Drag,
    scrolled_to_notes: bool,
}

impl Default for PianoState {
    fn default() -> Self {
        Self { zoom: 28.0, snap: STEP_TICKS, new_len: STEP_TICKS, drag: Drag::None, scrolled_to_notes: false }
    }
}

fn is_black(key: u8) -> bool {
    matches!(key % 12, 1 | 3 | 6 | 8 | 10)
}

pub fn key_name(key: u8) -> String {
    const N: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    format!("{}{}", N[(key % 12) as usize], key as i32 / 12 - 1)
}

pub fn show(app: &mut EmberApp, ui: &mut egui::Ui) {
    let Selection::Channel(chan_id) = app.selection else {
        ui.label("Select a channel in the Channel Rack to edit its notes.");
        return;
    };
    let Some(ci) = app.project.channel_index(chan_id) else { return };
    let chan_name = app.project.channels[ci].name.clone();
    let color = theme::channel_color(ci);
    let Some(pattern) = app.project.pattern(app.current_pattern) else { return };
    let pat_ticks = pattern.len_ticks();
    let pat_name = pattern.name.clone();
    let held = app.midi.held;

    // Toolbar
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{chan_name} · {pat_name}")).color(color).strong());
        ui.separator();
        ui.label("Snap");
        let snaps = [(STEP_TICKS * 4, "1/4"), (STEP_TICKS * 2, "1/8"), (STEP_TICKS, "1/16"), (STEP_TICKS / 2, "1/32"), (STEP_TICKS * 2 / 3, "1/16T"), (1, "off")];
        let cur = snaps.iter().find(|s| s.0 == app.piano.snap).map(|s| s.1).unwrap_or("?");
        egui::ComboBox::from_id_salt("snap").selected_text(cur).width(60.0).show_ui(ui, |ui| {
            for (t, n) in snaps {
                ui.selectable_value(&mut app.piano.snap, t, n);
            }
        });
        ui.label("Length");
        let lens = [(STEP_TICKS / 2, "1/32"), (STEP_TICKS, "1/16"), (STEP_TICKS * 2, "1/8"), (STEP_TICKS * 4, "1/4"), (STEP_TICKS * 8, "1/2"), (STEP_TICKS * 16, "1 bar")];
        let cur = lens.iter().find(|s| s.0 == app.piano.new_len).map(|s| s.1).unwrap_or("custom");
        egui::ComboBox::from_id_salt("newlen").selected_text(cur).width(60.0).show_ui(ui, |ui| {
            for (t, n) in lens {
                ui.selectable_value(&mut app.piano.new_len, t, n);
            }
        });
        ui.label("Zoom");
        ui.add(egui::Slider::new(&mut app.piano.zoom, 10.0..=80.0).show_value(false));
        ui.label(RichText::new("Alt+click = slide · Cmd+wheel on note = velocity").small().color(theme::TEXT_DIM));
    });
    ui.separator();

    let notes: Vec<Note> = app.project.pattern(app.current_pattern).map(|p| p.notes_for(chan_id).to_vec()).unwrap_or_default();
    let tick_w = app.piano.zoom / STEP_TICKS as f32;
    let rows = (HIGH_KEY - LOW_KEY + 1) as f32;
    let grid_w = pat_ticks as f32 * tick_w;
    let total = egui::vec2(KEYS_W + grid_w + 40.0, rows * KEY_H);

    let mut scroll = egui::ScrollArea::both().auto_shrink([false, false]);
    if !app.piano.scrolled_to_notes {
        // Start scrolled to where the notes are (or middle C).
        let center_key = if notes.is_empty() { 60 } else { notes.iter().map(|n| n.key as u32).sum::<u32>() / notes.len() as u32 } as u8;
        let y = (HIGH_KEY.saturating_sub(center_key)) as f32 * KEY_H - 200.0;
        scroll = scroll.vertical_scroll_offset(y.max(0.0));
        app.piano.scrolled_to_notes = true;
    }
    let playhead = if app.is_playing() && !app.song_mode { Some(app.position_ticks()) } else { None };

    scroll.show(ui, |ui| {
        let (rect, resp) = ui.allocate_exact_size(total, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let origin = rect.min;
        let grid_left = origin.x + KEYS_W;
        let key_y = |key: u8| origin.y + (HIGH_KEY - key) as f32 * KEY_H;
        let to_tick = |x: f32| ((x - grid_left) / tick_w).max(0.0) as i64;
        let to_key = |y: f32| (HIGH_KEY as i32 - ((y - origin.y) / KEY_H).floor() as i32).clamp(LOW_KEY as i32, HIGH_KEY as i32);
        let note_rect = |n: &Note| {
            Rect::from_min_size(Pos2::new(grid_left + n.start as f32 * tick_w, key_y(n.key)), egui::vec2((n.len as f32 * tick_w).max(3.0), KEY_H))
        };

        // Background rows
        for key in LOW_KEY..=HIGH_KEY {
            let y = key_y(key);
            let row = Rect::from_min_size(Pos2::new(grid_left, y), egui::vec2(grid_w, KEY_H));
            painter.rect_filled(row, 0.0, if is_black(key) { theme::BG } else { theme::PANEL });
            if key % 12 == 0 {
                painter.line_segment([Pos2::new(grid_left, y + KEY_H), Pos2::new(grid_left + grid_w, y + KEY_H)], Stroke::new(1.0, theme::GRID_BAR));
            }
            // Keyboard
            let k = Rect::from_min_size(Pos2::new(origin.x, y), egui::vec2(KEYS_W - 2.0, KEY_H - 1.0));
            let key_col = if held[key as usize & 127] { theme::ACCENT } else if is_black(key) { Color32::from_gray(30) } else { Color32::from_gray(200) };
            painter.rect_filled(k, 1.0, key_col);
            if key % 12 == 0 {
                painter.text(Pos2::new(k.right() - 3.0, k.center().y), Align2::RIGHT_CENTER, key_name(key), FontId::proportional(10.0), Color32::from_gray(40));
            }
        }
        // Vertical grid
        let steps = pat_ticks / STEP_TICKS;
        for s in 0..=steps {
            let x = grid_left + (s * STEP_TICKS) as f32 * tick_w;
            let c = if s % 16 == 0 { theme::GRID_BAR } else if s % 4 == 0 { theme::SURFACE_HI } else { theme::GRID };
            painter.line_segment([Pos2::new(x, origin.y), Pos2::new(x, rect.bottom())], Stroke::new(1.0, c));
        }
        // Notes
        for (i, n) in notes.iter().enumerate() {
            let r = note_rect(n).shrink2(egui::vec2(0.5, 1.0));
            let alpha = (80.0 + n.vel * 175.0) as u8;
            let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha);
            painter.rect_filled(r, 2.0, fill);
            let selected = matches!(app.piano.drag, Drag::Move { idx, .. } | Drag::Resize { idx, .. } if idx == i);
            painter.rect_stroke(r, 2.0, Stroke::new(if selected { 2.0 } else { 1.0 }, if n.slide { theme::SLIDE } else { Color32::BLACK }), StrokeKind::Inside);
            if n.slide {
                // Slide marker: small triangle at the note start.
                let a = r.left_center();
                painter.add(egui::Shape::convex_polygon(vec![a + egui::vec2(2.0, 4.0), a + egui::vec2(8.0, -4.0), a + egui::vec2(8.0, 4.0)], theme::SLIDE, Stroke::NONE));
            }
        }
        if let Some(t) = playhead {
            let x = grid_left + t as f32 * tick_w;
            painter.line_segment([Pos2::new(x, origin.y), Pos2::new(x, rect.bottom())], Stroke::new(2.0, theme::TEXT));
        }

        // ---- Interaction -------------------------------------------------
        let pointer = resp.interact_pointer_pos().or(resp.hover_pos());
        let hit = |p: Pos2| -> Option<(usize, bool)> {
            notes.iter().enumerate().rev().find_map(|(i, n)| {
                let r = note_rect(n);
                r.contains(p).then(|| (i, p.x > r.right() - 6.0_f32.min(r.width() * 0.3)))
            })
        };
        let snap = app.piano.snap.max(1) as i64;
        let snap_down = |t: i64| (t / snap) * snap;

        // Keyboard click = preview
        if resp.clicked() {
            if let Some(p) = pointer {
                if p.x < grid_left {
                    app.preview(chan_id, to_key(p.y) as u8, true);
                }
            }
        }

        // Velocity with the wheel over a note.
        if let Some(p) = resp.hover_pos() {
            let dy = ui.input(|i| i.smooth_scroll_delta.y);
            if dy != 0.0 && ui.input(|i| i.modifiers.command) {
                if let Some((i, _)) = hit(p) {
                    app.checkpoint();
                    if let Some(pn) = app.project.pattern_mut(app.current_pattern).and_then(|pt| pt.notes.get_mut(&chan_id)) {
                        if let Some(n) = pn.get_mut(i) {
                            n.vel = (n.vel + dy.signum() * 0.05).clamp(0.05, 1.0);
                        }
                    }
                }
            }
        }

        if resp.drag_started() {
            if let Some(p) = pointer.filter(|p| p.x >= grid_left) {
                if let Some((i, edge)) = hit(p) {
                    app.checkpoint();
                    let n = notes[i];
                    app.piano.drag = if edge {
                        Drag::Resize { idx: i, orig: n }
                    } else {
                        Drag::Move { idx: i, grab_ticks: to_tick(p.x) - n.start as i64, grab_key: to_key(p.y) - n.key as i32, orig: n }
                    };
                }
            }
        }
        if resp.dragged() {
            if let Some(p) = pointer {
                let drag = app.piano.drag;
                if let Some(list) = app.project.pattern_mut(app.current_pattern).and_then(|pt| pt.notes.get_mut(&chan_id)) {
                    match drag {
                        Drag::Move { idx, grab_ticks, grab_key, orig } => {
                            if let Some(n) = list.get_mut(idx) {
                                let start = snap_down(to_tick(p.x) - grab_ticks).clamp(0, pat_ticks as i64 - 1) as u32;
                                let key = (to_key(p.y) - grab_key).clamp(LOW_KEY as i32, HIGH_KEY as i32) as u8;
                                let moved_key = key != n.key;
                                n.start = start;
                                n.key = key;
                                let _ = orig;
                                if moved_key {
                                    app.dirty = true;
                                }
                            }
                        }
                        Drag::Resize { idx, orig } => {
                            if let Some(n) = list.get_mut(idx) {
                                let end = ((to_tick(p.x) + snap / 2) / snap) * snap;
                                n.len = (end - orig.start as i64).max(snap.min(STEP_TICKS as i64 / 2).max(1)) as u32;
                            }
                        }
                        Drag::None => {}
                    }
                    app.touch();
                }
            }
        }
        if resp.drag_stopped() {
            if let Drag::Move { idx, .. } = app.piano.drag {
                if let Some(n) = app.project.pattern(app.current_pattern).and_then(|pt| pt.notes_for(chan_id).get(idx).copied()) {
                    app.preview(chan_id, n.key, true);
                }
            }
            app.piano.drag = Drag::None;
            if let Some(list) = app.project.pattern_mut(app.current_pattern).and_then(|pt| pt.notes.get_mut(&chan_id)) {
                list.sort_by_key(|n| (n.start, n.key));
            }
        }

        if resp.clicked() {
            if let Some(p) = pointer.filter(|p| p.x >= grid_left) {
                let alt = ui.input(|i| i.modifiers.alt);
                match hit(p) {
                    Some((i, _)) if alt => {
                        app.checkpoint();
                        if let Some(n) = app.project.pattern_mut(app.current_pattern).and_then(|pt| pt.notes.get_mut(&chan_id)).and_then(|l| l.get_mut(i)) {
                            n.slide = !n.slide;
                        }
                    }
                    Some(_) => {}
                    None => {
                        let start = snap_down(to_tick(p.x)) as u32;
                        if start < pat_ticks {
                            let key = to_key(p.y) as u8;
                            app.checkpoint();
                            let len = app.piano.new_len;
                            if let Some(pt) = app.project.pattern_mut(app.current_pattern) {
                                let list = pt.notes.entry(chan_id).or_default();
                                list.push(Note { start, len, key, vel: 0.8, slide: false });
                                list.sort_by_key(|n| (n.start, n.key));
                            }
                            app.preview(chan_id, key, true);
                        }
                    }
                }
            }
        }
        if resp.secondary_clicked() {
            if let Some(p) = pointer {
                if let Some((i, _)) = hit(p) {
                    app.checkpoint();
                    if let Some(list) = app.project.pattern_mut(app.current_pattern).and_then(|pt| pt.notes.get_mut(&chan_id)) {
                        if i < list.len() {
                            list.remove(i);
                        }
                    }
                }
            }
        }
        // Cursor hint
        if let Some(p) = resp.hover_pos() {
            if let Some((_, edge)) = hit(p) {
                ui.ctx().set_cursor_icon(if edge { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::Grab });
            }
        }
    });
}
