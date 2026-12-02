//! Piano roll for the selected channel in the current pattern.
//!
//! Click empty grid: add note · drag empty grid: box-select · click note: select
//! (Shift: add) · drag note: move the selection · drag right edge: resize ·
//! right-click: delete · Alt+click: toggle 808 slide · Cmd+wheel over a note: velocity.
//! Keys: Cmd+A/C/X/V/D, Delete, ↑↓ transpose (Shift: octave), ←→ move by snap.
//! Song key + scale highlight the rows; Chord stamps a chord per click;
//! the velocity lane below sets note velocities by clicking / dragging.

use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, Pos2, Rect, RichText, Sense, Stroke, StrokeKind};
use ember_dsp::effects::tune::{Scale, KEY_NAMES};
use ember_engine::edit::{self, Chord};
use ember_engine::project::{Note, STEP_TICKS};

use crate::app::{EmberApp, Selection};
use crate::theme;

const KEY_H: f32 = 14.0;
const KEYS_W: f32 = 46.0;
const LOW_KEY: u8 = 24; // C1
const HIGH_KEY: u8 = 96; // C7
const LANE_H: f32 = 70.0;

#[derive(Clone, PartialEq)]
enum Drag {
    None,
    /// Moving the selection: offsets come from the grabbed note; `orig` = list before the drag.
    Move { anchor: Note, grab_ticks: i64, grab_key: i32, orig: Vec<Note> },
    Resize { anchor: Note, orig: Vec<Note> },
    Box { from: Pos2 },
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
    /// Selected notes (indices into the channel's sorted note list).
    pub(crate) selected: Vec<usize>,
    /// Which (pattern, channel) the selection belongs to.
    pub(crate) sel_owner: (u32, u32),
    clipboard: Vec<Note>,
    clip_span: u32,
    paste_at: u32,
    /// Chord stamped by a click on empty grid (None = single notes).
    pub chord: Option<Chord>,
}

impl Default for PianoState {
    fn default() -> Self {
        Self { zoom: 28.0, snap: STEP_TICKS, new_len: STEP_TICKS, drag: Drag::None, scrolled_to_notes: false, selected: vec![], sel_owner: (0, 0), clipboard: vec![], clip_span: 0, paste_at: 0, chord: None }
    }
}

/// Apply `f` to the channel's notes in the current pattern (one undo step) and
/// grow the pattern if notes now reach past its end.
fn modify(app: &mut EmberApp, chan: u32, f: impl FnOnce(&mut Vec<Note>) -> Vec<usize>) {
    app.checkpoint();
    let pat = app.current_pattern;
    let mut sel = vec![];
    if let Some(pt) = app.project.pattern_mut(pat) {
        let list = pt.notes.entry(chan).or_default();
        sel = f(list);
        let need = edit::steps_needed(list);
        if need > pt.steps {
            pt.steps = need.min(256);
        }
    }
    app.piano.selected = sel;
    app.touch();
}

/// Put the notes of a .mid file into `chan` in the current pattern (replacing them).
pub fn import_midi(app: &mut EmberApp, chan: u32, path: &std::path::Path) {
    let m = match std::fs::read(path).map_err(|e| e.to_string()).and_then(|b| ember_engine::midifile::read(&b)) {
        Ok(m) => m,
        Err(e) => {
            app.status = format!("MIDI import failed: {e}");
            return;
        }
    };
    if m.notes.is_empty() {
        app.status = "That MIDI file has no notes".into();
        return;
    }
    let count = m.notes.len();
    let notes = m.notes;
    modify(app, chan, |l| {
        *l = notes;
        vec![]
    });
    let max = 256 * STEP_TICKS;
    let cut = app.project.pattern(app.current_pattern).map(|p| p.notes_for(chan).iter().filter(|n| n.start >= max).count()).unwrap_or(0);
    let tempo = m.bpm.map(|b| format!(" · file tempo {b:.0} BPM")).unwrap_or_default();
    app.status = if cut > 0 {
        format!("Imported {count} notes{tempo} · {cut} notes after bar 16 do not fit a pattern")
    } else {
        format!("Imported {count} notes{tempo}")
    };
    app.view = crate::app::View::Piano;
}

fn export_midi(app: &mut EmberApp, chan: u32) {
    let notes = app.project.pattern(app.current_pattern).map(|p| p.notes_for(chan).to_vec()).unwrap_or_default();
    if notes.is_empty() {
        app.status = "No notes to export in this pattern".into();
        return;
    }
    let name = app.project.channel_index(chan).map(|i| app.project.channels[i].name.clone()).unwrap_or_default();
    let Some(path) = rfd::FileDialog::new().add_filter("MIDI", &["mid"]).set_file_name(format!("{name}.mid")).save_file() else { return };
    let bytes = ember_engine::midifile::write(&notes, app.project.bpm, &name);
    app.status = match std::fs::write(&path, bytes) {
        Ok(()) => format!("Exported {} notes to {}", notes.len(), path.display()),
        Err(e) => format!("MIDI export failed: {e}"),
    };
}

fn keyboard(app: &mut EmberApp, ui: &egui::Ui, chan: u32, pat_ticks: u32) {
    if ui.ctx().egui_wants_keyboard_input() {
        return;
    }
    let cmd = Modifiers::COMMAND;
    let (all, copy, cut, paste, dup, del) = ui.input_mut(|i| {
        (
            i.consume_key(cmd, Key::A),
            i.consume_key(cmd, Key::C),
            i.consume_key(cmd, Key::X),
            i.consume_key(cmd, Key::V),
            i.consume_key(cmd, Key::D),
            i.consume_key(Modifiers::NONE, Key::Delete) || i.consume_key(Modifiers::NONE, Key::Backspace),
        )
    });
    let (up, down, oct_up, oct_down, left, right) = ui.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::ArrowUp),
            i.consume_key(Modifiers::NONE, Key::ArrowDown),
            i.consume_key(Modifiers::SHIFT, Key::ArrowUp),
            i.consume_key(Modifiers::SHIFT, Key::ArrowDown),
            i.consume_key(Modifiers::NONE, Key::ArrowLeft),
            i.consume_key(Modifiers::NONE, Key::ArrowRight),
        )
    });
    let count = app.project.pattern(app.current_pattern).map_or(0, |p| p.notes_for(chan).len());
    let sel = app.piano.selected.clone();
    if all {
        app.piano.selected = (0..count).collect();
    }
    if (copy || cut) && !sel.is_empty() {
        let notes = app.project.pattern(app.current_pattern).map(|p| p.notes_for(chan).to_vec()).unwrap_or_default();
        let (clip, span) = edit::copy(&notes, &sel);
        let first = sel.iter().filter_map(|&i| notes.get(i)).map(|n| n.start).min().unwrap_or(0);
        app.piano.clipboard = clip;
        app.piano.clip_span = span;
        app.piano.paste_at = first + span;
        app.status = format!("{} notes copied", sel.len());
        if cut {
            modify(app, chan, |l| {
                edit::delete(l, &sel);
                vec![]
            });
            app.piano.paste_at = first;
        }
    }
    if paste && !app.piano.clipboard.is_empty() {
        let (clip, at) = (app.piano.clipboard.clone(), app.piano.paste_at);
        let mut end = at;
        modify(app, chan, |l| {
            let (s, _) = edit::paste(l, &clip, at);
            end = at;
            s
        });
        app.piano.paste_at = end + app.piano.clip_span;
    }
    if dup && !sel.is_empty() {
        modify(app, chan, |l| edit::duplicate(l, &sel).0);
    }
    if del && !sel.is_empty() {
        modify(app, chan, |l| {
            edit::delete(l, &sel);
            vec![]
        });
    }
    let semis = if up { 1 } else if down { -1 } else if oct_up { 12 } else if oct_down { -12 } else { 0 };
    if semis != 0 && !sel.is_empty() {
        modify(app, chan, |l| edit::transpose(l, &sel, semis));
        if let Some(n) = app.piano.selected.first().and_then(|&i| app.project.pattern(app.current_pattern).and_then(|p| p.notes_for(chan).get(i).copied())) {
            app.preview(chan, n.key, true);
        }
    }
    let step = app.piano.snap.max(1) as i64;
    let dt = if left { -step } else if right { step } else { 0 };
    if dt != 0 && !sel.is_empty() {
        modify(app, chan, |l| edit::nudge(l, &sel, dt, pat_ticks));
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
    ui.horizontal_wrapped(|ui| {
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
        if ui.button("Quantize").on_hover_text("Snap note starts to the grid (the selection, or every note)").clicked() {
            let (sel, grid) = (app.piano.selected.clone(), app.piano.snap.max(1));
            modify(app, chan_id, |l| edit::quantize(l, &sel, grid, 1.0));
        }
        ui.separator();
        // Song key and scale (saved in the project, one undo step per change).
        let (mut key, mut scale) = (app.project.key, app.project.scale);
        egui::ComboBox::from_id_salt("song_key").selected_text(KEY_NAMES[key as usize % 12]).width(44.0).show_ui(ui, |ui| {
            for (k, n) in KEY_NAMES.iter().enumerate() {
                ui.selectable_value(&mut key, k as u8, *n);
            }
        }).response.on_hover_text("Song key");
        let scale_txt = if scale == Scale::Chromatic { "No scale" } else { scale.name() };
        egui::ComboBox::from_id_salt("song_scale").selected_text(scale_txt).width(110.0).show_ui(ui, |ui| {
            for sc in Scale::ALL {
                ui.selectable_value(&mut scale, sc, if sc == Scale::Chromatic { "No scale" } else { sc.name() });
            }
        }).response.on_hover_text("Scale: its notes are highlighted; Scale chords follow it");
        if (key, scale) != (app.project.key, app.project.scale) {
            app.checkpoint();
            app.project.key = key;
            app.project.scale = scale;
            app.touch();
        }
        if scale != Scale::Chromatic && ui.button("Fit to scale").on_hover_text("Move notes outside the scale to the nearest scale note (the selection, or every note)").clicked() {
            let sel = app.piano.selected.clone();
            modify(app, chan_id, |l| edit::fit_to_scale(l, &sel, key, scale));
        }
        let chord_txt = app.piano.chord.map_or("Single notes", |c| c.name());
        egui::ComboBox::from_id_salt("chord").selected_text(chord_txt).width(100.0).show_ui(ui, |ui| {
            ui.selectable_value(&mut app.piano.chord, None, "Single notes");
            for c in Chord::ALL {
                ui.selectable_value(&mut app.piano.chord, Some(c), c.name());
            }
        }).response.on_hover_text("Chord: a click on the grid puts the whole chord (the clicked key is the lowest note). Scale chords use the song key.");
        ui.menu_button("MIDI", |ui| {
            if ui.button("Import MIDI file…").on_hover_text("Replaces this channel's notes in this pattern (Cmd+Z to undo). You can also drop a .mid file on the window.").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("MIDI", &["mid", "midi"]).pick_file() {
                    import_midi(app, chan_id, &p);
                }
                ui.close();
            }
            if ui.button("Export MIDI file…").on_hover_text("This channel's notes in this pattern as a .mid file").clicked() {
                export_midi(app, chan_id);
                ui.close();
            }
        });
        ui.label(RichText::new("Drag empty: select · Cmd+C/V/D · arrows: move · Alt+click: slide · velocity: lane below").small().color(theme::TEXT_DIM));
    });
    ui.separator();
    // A new pattern or channel starts with an empty selection.
    if app.piano.sel_owner != (app.current_pattern, chan_id) {
        app.piano.sel_owner = (app.current_pattern, chan_id);
        app.piano.selected.clear();
        app.piano.paste_at = 0;
    }
    keyboard(app, ui, chan_id, pat_ticks);

    let notes: Vec<Note> = app.project.pattern(app.current_pattern).map(|p| p.notes_for(chan_id).to_vec()).unwrap_or_default();
    let tick_w = app.piano.zoom / STEP_TICKS as f32;
    let rows = (HIGH_KEY - LOW_KEY + 1) as f32;
    let grid_w = pat_ticks as f32 * tick_w;
    let total = egui::vec2(KEYS_W + grid_w + 40.0, rows * KEY_H);

    let (song_key, song_scale) = (app.project.key, app.project.scale);
    let grid_h = (ui.available_height() - LANE_H - 6.0).max(120.0);
    let mut scroll = egui::ScrollArea::both().id_salt("piano_scroll").auto_shrink([false, false]).max_height(grid_h);
    if !app.piano.scrolled_to_notes {
        // Start scrolled to where the notes are (or middle C).
        let center_key = if notes.is_empty() { 60 } else { notes.iter().map(|n| n.key as u32).sum::<u32>() / notes.len() as u32 } as u8;
        let y = (HIGH_KEY.saturating_sub(center_key)) as f32 * KEY_H - 200.0;
        scroll = scroll.vertical_scroll_offset(y.max(0.0));
        app.piano.scrolled_to_notes = true;
    }
    let playhead = if app.is_playing() && !app.song_mode { Some(app.position_ticks()) } else { None };

    let out = scroll.show(ui, |ui| {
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
            let bg = if song_scale == Scale::Chromatic {
                if is_black(key) { theme::BG } else { theme::PANEL }
            } else if (key + 12 - song_key % 12) % 12 == 0 {
                theme::ACCENT_DIM.gamma_multiply(0.45)
            } else if edit::in_scale(key, song_key, song_scale) {
                theme::SURFACE
            } else {
                theme::BG
            };
            painter.rect_filled(row, 0.0, bg);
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
            let selected = app.piano.selected.contains(&i);
            let edge = if selected { theme::TEXT } else if n.slide { theme::SLIDE } else { Color32::BLACK };
            painter.rect_stroke(r, 2.0, Stroke::new(if selected { 2.0 } else { 1.0 }, edge), StrokeKind::Inside);
            if n.slide {
                // Slide marker: small triangle at the note start.
                let a = r.left_center();
                painter.add(egui::Shape::convex_polygon(vec![a + egui::vec2(2.0, 4.0), a + egui::vec2(8.0, -4.0), a + egui::vec2(8.0, 4.0)], theme::SLIDE, Stroke::NONE));
            }
        }
        if let Drag::Box { from } = app.piano.drag {
            if let Some(to) = resp.interact_pointer_pos() {
                let r = Rect::from_two_pos(from, to);
                painter.rect_filled(r, 0.0, theme::ACCENT.gamma_multiply(0.12));
                painter.rect_stroke(r, 0.0, Stroke::new(1.0, theme::ACCENT), StrokeKind::Inside);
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
                    // Over a selected note: the whole selection changes.
                    let targets: Vec<usize> = if app.piano.selected.contains(&i) { app.piano.selected.clone() } else { vec![i] };
                    if let Some(pn) = app.project.pattern_mut(app.current_pattern).and_then(|pt| pt.notes.get_mut(&chan_id)) {
                        for t in targets {
                            if let Some(n) = pn.get_mut(t) {
                                n.vel = (n.vel + dy.signum() * 0.05).clamp(0.05, 1.0);
                            }
                        }
                    }
                    app.touch();
                }
            }
        }

        if resp.drag_started() {
            if let Some(p) = pointer.filter(|p| p.x >= grid_left) {
                if let Some((i, edge)) = hit(p) {
                    app.checkpoint();
                    if !app.piano.selected.contains(&i) {
                        app.piano.selected = vec![i];
                    }
                    let n = notes[i];
                    app.piano.drag = if edge {
                        Drag::Resize { anchor: n, orig: notes.clone() }
                    } else {
                        Drag::Move { anchor: n, grab_ticks: to_tick(p.x) - n.start as i64, grab_key: to_key(p.y) - n.key as i32, orig: notes.clone() }
                    };
                } else {
                    app.piano.drag = Drag::Box { from: p };
                }
            }
        }
        if resp.dragged() {
            if let Some(p) = pointer {
                let drag = app.piano.drag.clone();
                let sel = app.piano.selected.clone();
                if let Some(list) = app.project.pattern_mut(app.current_pattern).and_then(|pt| pt.notes.get_mut(&chan_id)) {
                    match drag {
                        Drag::Move { anchor, grab_ticks, grab_key, orig } => {
                            // One offset for the whole selection, kept inside the pattern / key range.
                            let picked: Vec<&Note> = sel.iter().filter_map(|&i| orig.get(i)).collect();
                            let min_s = picked.iter().map(|n| n.start as i64).min().unwrap_or(0);
                            let max_s = picked.iter().map(|n| n.start as i64).max().unwrap_or(0);
                            let min_k = picked.iter().map(|n| n.key as i32).min().unwrap_or(60);
                            let max_k = picked.iter().map(|n| n.key as i32).max().unwrap_or(60);
                            let want = snap_down(to_tick(p.x) - grab_ticks);
                            let dt = (want - anchor.start as i64).max(-min_s).min(pat_ticks as i64 - 1 - max_s);
                            let dk = ((to_key(p.y) - grab_key) - anchor.key as i32).max(LOW_KEY as i32 - min_k).min(HIGH_KEY as i32 - max_k);
                            let before_key = sel.first().and_then(|&i| list.get(i)).map(|n| n.key);
                            *list = orig.clone();
                            for &i in &sel {
                                if let Some(n) = list.get_mut(i) {
                                    n.start = (n.start as i64 + dt) as u32;
                                    n.key = (n.key as i32 + dk) as u8;
                                }
                            }
                            if before_key != sel.first().and_then(|&i| list.get(i)).map(|n| n.key) {
                                app.dirty = true;
                            }
                        }
                        Drag::Resize { anchor, orig } => {
                            let end = ((to_tick(p.x) + snap / 2) / snap) * snap;
                            let d = end - (anchor.start + anchor.len) as i64;
                            let min_len = snap.min(STEP_TICKS as i64 / 2).max(1);
                            *list = orig.clone();
                            for &i in &sel {
                                if let Some(n) = list.get_mut(i) {
                                    n.len = (n.len as i64 + d).max(min_len) as u32;
                                }
                            }
                        }
                        Drag::Box { .. } | Drag::None => {}
                    }
                    app.touch();
                }
            }
        }
        if resp.drag_stopped() {
            match app.piano.drag.clone() {
                Drag::Move { .. } => {
                    let sel = app.piano.selected.clone();
                    if let Some(list) = app.project.pattern_mut(app.current_pattern).and_then(|pt| pt.notes.get_mut(&chan_id)) {
                        // Re-sort and keep the moved notes selected.
                        app.piano.selected = edit::transpose(list, &sel, 0);
                    }
                    if let Some(n) = app.piano.selected.first().and_then(|&i| app.project.pattern(app.current_pattern).and_then(|pt| pt.notes_for(chan_id).get(i).copied())) {
                        app.preview(chan_id, n.key, true);
                    }
                }
                Drag::Box { from } => {
                    if let Some(to) = pointer {
                        let sel = edit::select_rect(&notes, to_tick(from.x) as u32, to_tick(to.x) as u32, to_key(from.y) as u8, to_key(to.y) as u8);
                        if ui.input(|i| i.modifiers.shift) {
                            for i in sel {
                                if !app.piano.selected.contains(&i) {
                                    app.piano.selected.push(i);
                                }
                            }
                        } else {
                            app.piano.selected = sel;
                        }
                    }
                }
                _ => {}
            }
            app.piano.drag = Drag::None;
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
                    Some((i, _)) => {
                        let shift = ui.input(|i| i.modifiers.shift);
                        if shift {
                            if let Some(k) = app.piano.selected.iter().position(|&x| x == i) {
                                app.piano.selected.remove(k);
                            } else {
                                app.piano.selected.push(i);
                            }
                        } else {
                            app.piano.selected = vec![i];
                        }
                        app.preview(chan_id, notes[i].key, true);
                    }
                    None if !app.piano.selected.is_empty() => {
                        // First click on empty space just clears the selection.
                        app.piano.selected.clear();
                    }
                    None => {
                        let start = snap_down(to_tick(p.x)) as u32;
                        if start < pat_ticks {
                            let key = to_key(p.y) as u8;
                            app.checkpoint();
                            let len = app.piano.new_len;
                            let keys = match app.piano.chord {
                                Some(c) => c.keys(key, song_key, song_scale),
                                None => vec![key],
                            };
                            if let Some(pt) = app.project.pattern_mut(app.current_pattern) {
                                let list = pt.notes.entry(chan_id).or_default();
                                for &k in &keys {
                                    list.push(Note { start, len, key: k, vel: 0.8, slide: false });
                                }
                                list.sort_by_key(|n| (n.start, n.key));
                                // Notes reaching past the end grow the pattern (long chords).
                                let need = edit::steps_needed(list);
                                if need > pt.steps {
                                    pt.steps = need.min(256);
                                }
                            }
                            for k in keys {
                                app.preview(chan_id, k, true);
                            }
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
                    app.piano.selected.clear();
                    app.touch();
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
    velocity_lane(app, ui, chan_id, out.state.clamped_offset().x, tick_w, pat_ticks, color);
}

/// Velocity of every note as a stalk under the grid. Click or drag to set it:
/// the note(s) nearest the pointer change (only selected ones while a selection exists).
fn velocity_lane(app: &mut EmberApp, ui: &mut egui::Ui, chan: u32, offset_x: f32, tick_w: f32, pat_ticks: u32, color: Color32) {
    ui.add_space(4.0);
    let (lane, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), LANE_H), Sense::click_and_drag());
    let painter = ui.painter_at(lane);
    painter.rect_filled(lane, 2.0, theme::BG);
    let grid_left = lane.left() + KEYS_W - offset_x;
    let (top, bottom) = (lane.top() + 6.0, lane.bottom() - 3.0);
    let y_of = |v: f32| bottom - v.clamp(0.0, 1.0) * (bottom - top);
    let x_of = |t: u32| grid_left + t as f32 * tick_w;
    for v in [0.25, 0.5, 0.75, 1.0] {
        let y = y_of(v);
        painter.line_segment([Pos2::new(lane.left(), y), Pos2::new(lane.right(), y)], Stroke::new(1.0, theme::GRID));
    }
    let end = x_of(pat_ticks);
    if end < lane.right() {
        painter.rect_filled(Rect::from_min_max(Pos2::new(end, lane.top()), lane.max), 0.0, theme::PANEL);
    }
    let notes: Vec<Note> = app.project.pattern(app.current_pattern).map(|p| p.notes_for(chan).to_vec()).unwrap_or_default();
    let sel = app.piano.selected.clone();
    for (i, n) in notes.iter().enumerate() {
        let x = x_of(n.start) + 1.5;
        let picked = sel.contains(&i);
        let c = if picked { theme::TEXT } else { color };
        painter.line_segment([Pos2::new(x, bottom), Pos2::new(x, y_of(n.vel))], Stroke::new(2.0, c));
        painter.circle_filled(Pos2::new(x, y_of(n.vel)), 3.0, c);
    }
    // Fixed label over the key column.
    let label = Rect::from_min_size(lane.min, egui::vec2(KEYS_W - 2.0, LANE_H));
    painter.rect_filled(label, 2.0, theme::SURFACE);
    painter.text(label.center(), Align2::CENTER_CENTER, "Vel", FontId::proportional(11.0), theme::TEXT_DIM);

    let Some(p) = resp.interact_pointer_pos() else {
        if let Some(h) = resp.hover_pos() {
            if h.x > label.right() {
                let v = ((bottom - h.y) / (bottom - top)).clamp(0.0, 1.0);
                painter.text(h + egui::vec2(8.0, -8.0), Align2::LEFT_BOTTOM, format!("{:.0}%", v * 100.0), FontId::proportional(10.0), theme::TEXT_DIM);
            }
        }
        return;
    };
    if p.x <= label.right() || notes.is_empty() {
        return;
    }
    if resp.drag_started() || resp.clicked() {
        app.checkpoint();
    }
    if !(resp.dragged() || resp.clicked() || resp.drag_started()) {
        return;
    }
    // Nearest note start within half a step (all notes starting there = a chord).
    let reach = (STEP_TICKS as f32 * tick_w * 0.5).max(5.0);
    let pool: Vec<usize> = (0..notes.len()).filter(|i| sel.is_empty() || sel.contains(i)).collect();
    let Some(best) = pool.iter().map(|&i| (x_of(notes[i].start) - p.x).abs()).filter(|d| *d <= reach).reduce(f32::min) else { return };
    let v = ((bottom - p.y) / (bottom - top)).clamp(0.02, 1.0);
    if let Some(list) = app.project.pattern_mut(app.current_pattern).and_then(|pt| pt.notes.get_mut(&chan)) {
        for &i in &pool {
            if (x_of(notes[i].start) - p.x).abs() <= best + 0.5 {
                if let Some(n) = list.get_mut(i) {
                    n.vel = v;
                }
            }
        }
    }
    app.touch();
}
