//! Ember Pitch editor: note "blobs" of a recorded audio clip.
//!
//! Analysis and re-rendering run on background threads; the clip keeps playing
//! its previous sound until the new render is ready.
//! Drag a note up/down (snaps to semitones, Shift = free) · double-click = snap
//! to the nearest note · Flatten straightens drift and vibrato.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind};
use ember_dsp::pitch_edit::{analyze, segment, PitchCurve, PitchNote};
use ember_engine::project::{clip_audio, ClipWarp};
use ember_dsp::sample::SampleData;

use crate::app::{EmberApp, Selection};
use crate::playlist::AUDIO_COLOR;
use crate::theme;

enum Done {
    Curve(PathBuf, Arc<PitchCurve>),
    Render(u32, u64, Arc<SampleData>, f64),
}

pub struct PitchState {
    curves: HashMap<PathBuf, Arc<PitchCurve>>,
    analysing: HashSet<PathBuf>,
    /// Clip id -> hash of the notes + warp its current sound was rendered from.
    rendered: HashMap<u32, u64>,
    rendering: HashSet<(u32, u64)>,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    pub selected: HashSet<usize>,
    px_per_sec: f32,
    drag: Option<(f32, Vec<(usize, f32)>)>,
}

impl Default for PitchState {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self { curves: HashMap::new(), analysing: HashSet::new(), rendered: HashMap::new(), rendering: HashSet::new(), tx, rx, selected: HashSet::new(), px_per_sec: 160.0, drag: None }
    }
}

impl PitchState {
    /// A new sound for this clip is being rendered.
    pub fn is_rendering(&self, id: u32) -> bool {
        self.rendering.iter().any(|(i, _)| *i == id)
    }
}

fn render_hash(n: &[PitchNote], stretch: f64, w: &ClipWarp) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    stretch.to_bits().hash(&mut h);
    w.semitones.to_bits().hash(&mut h);
    (w.mode as u8).hash(&mut h);
    for x in n {
        x.start.to_bits().hash(&mut h);
        x.shift.to_bits().hash(&mut h);
        x.flatten.to_bits().hash(&mut h);
    }
    h.finish()
}

fn want_curve(st: &mut PitchState, file: &PathBuf, src: &Arc<SampleData>) {
    if st.curves.contains_key(file) || st.analysing.contains(file) {
        return;
    }
    st.analysing.insert(file.clone());
    let (tx, f, s) = (st.tx.clone(), file.clone(), src.clone());
    std::thread::spawn(move || {
        let _ = tx.send(Done::Curve(f, Arc::new(analyze(&s))));
    });
}

/// Every frame: collect finished jobs, start analysis / renders that are due.
pub fn tick(app: &mut EmberApp) {
    while let Ok(done) = app.pitch.rx.try_recv() {
        match done {
            Done::Curve(f, c) => {
                app.pitch.analysing.remove(&f);
                app.pitch.curves.insert(f, c);
            }
            Done::Render(id, h, data, stretch) => {
                app.pitch.rendering.remove(&(id, h));
                let bpm = app.project.bpm;
                if let Some(c) = app.project.audio_clips.iter_mut().find(|c| c.id == id) {
                    if render_hash(&c.pitch_notes, c.stretch(bpm), &c.warp) == h {
                        c.data = Some(data);
                        c.data_stretch = stretch;
                        app.pitch.rendered.insert(id, h);
                        app.dirty = true; // new sound to the engine; not an undo step
                    }
                }
            }
        }
    }
    // The clip open in the editor gets analysed and its notes detected.
    if let (crate::app::View::Pitch, Selection::Audio(id)) = (app.view, app.selection) {
        if let Some(c) = app.project.audio_clips.iter().find(|c| c.id == id) {
            if let Some(src) = c.source.clone() {
                let file = c.file.clone();
                want_curve(&mut app.pitch, &file, &src);
                if c.pitch_notes.is_empty() {
                    if let Some(curve) = app.pitch.curves.get(&file) {
                        let notes = segment(curve);
                        if let Some(c) = app.project.audio_clip_mut(id) {
                            c.pitch_notes = notes;
                        }
                        app.modified = true;
                    }
                }
            }
        }
    }
    // Clips whose notes / warp / tempo changed since their last render.
    let bpm = app.project.bpm;
    let mut jobs = vec![];
    for c in &app.project.audio_clips {
        let Some(src) = c.source.clone() else { continue };
        let stretch = c.stretch(bpm);
        let h = render_hash(&c.pitch_notes, stretch, &c.warp);
        if app.pitch.rendered.get(&c.id) == Some(&h) {
            continue;
        }
        jobs.push((c.id, h, c.file.clone(), src, c.needs_render(bpm), c.pitch_edited(), c.pitch_notes.clone(), stretch, c.warp));
    }
    for (id, h, file, src, needs, edited, notes, stretch, warp) in jobs {
        if !needs {
            if let Some(c) = app.project.audio_clip_mut(id) {
                if !c.data.as_ref().is_some_and(|d| Arc::ptr_eq(d, &src)) {
                    c.data = Some(src);
                    c.data_stretch = 1.0;
                    app.dirty = true;
                }
            }
            app.pitch.rendered.insert(id, h);
            continue;
        }
        // One render per clip at a time (a tempo drag would otherwise start dozens);
        // the latest settings are picked up when it finishes.
        if app.pitch.drag.is_some() || app.pitch.rendering.iter().any(|(i, _)| *i == id) {
            continue;
        }
        let curve = if edited {
            let Some(curve) = app.pitch.curves.get(&file).cloned() else {
                want_curve(&mut app.pitch, &file, &src);
                continue;
            };
            Some(curve)
        } else {
            None
        };
        app.pitch.rendering.insert((id, h));
        let tx = app.pitch.tx.clone();
        std::thread::spawn(move || {
            let data = clip_audio(&src, curve.as_deref(), &notes, stretch, warp);
            let _ = tx.send(Done::Render(id, h, Arc::new(data), stretch));
        });
    }
}

const ROW_H: f32 = 14.0;
const KEYS_W: f32 = 44.0;

fn is_black(k: i32) -> bool {
    matches!(k.rem_euclid(12), 1 | 3 | 6 | 8 | 10)
}

fn name(k: i32) -> String {
    const N: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    format!("{}{}", N[k.rem_euclid(12) as usize], k.div_euclid(12) - 1)
}

pub fn show(app: &mut EmberApp, ui: &mut egui::Ui) {
    let Selection::Audio(id) = app.selection else {
        ui.add_space(20.0);
        ui.label("Ember Pitch edits the notes of a recorded vocal.");
        ui.label(RichText::new("Click an audio clip in the Playlist, then come back to this tab.").color(theme::TEXT_DIM));
        return;
    };
    let Some(clip) = app.project.audio_clips.iter().find(|c| c.id == id).cloned() else { return };
    let curve = app.pitch.curves.get(&clip.file).cloned();
    let busy = app.pitch.rendering.iter().any(|(i, _)| *i == id);

    // Toolbar
    let mut action: Option<Box<dyn Fn(&mut PitchNote)>> = None;
    let mut redetect = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(&clip.name).strong().color(AUDIO_COLOR));
        ui.separator();
        ui.label("Zoom");
        ui.add(egui::Slider::new(&mut app.pitch.px_per_sec, 40.0..=800.0).logarithmic(true).show_value(false));
        ui.separator();
        let scope = if app.pitch.selected.is_empty() { "all" } else { "selected" };
        if ui.button(format!("Snap {scope} to notes")).on_hover_text("Move each note's centre onto the nearest semitone").clicked() {
            action = Some(Box::new(|n: &mut PitchNote| n.shift = (n.center + n.shift).round() - n.center));
        }
        let mut flat = clip.pitch_notes.iter().enumerate().filter(|(i, _)| app.pitch.selected.is_empty() || app.pitch.selected.contains(i)).map(|(_, n)| n.flatten).fold(0.0f32, f32::max);
        ui.label("Flatten");
        if ui.add(egui::Slider::new(&mut flat, 0.0..=1.0).show_value(false)).on_hover_text("Straighten drift and vibrato (0 = natural, 1 = perfectly steady)").changed() {
            action = Some(Box::new(move |n: &mut PitchNote| n.flatten = flat));
        }
        if ui.button(format!("Reset {scope}")).clicked() {
            action = Some(Box::new(|n: &mut PitchNote| {
                n.shift = 0.0;
                n.flatten = 0.0;
            }));
        }
        if ui.button("Re-detect").on_hover_text("Find the notes again (drops edits)").clicked() {
            redetect = true;
        }
        if curve.is_none() {
            ui.label(RichText::new("analysing…").color(theme::WARN));
        } else if busy {
            ui.label(RichText::new("rendering…").color(theme::WARN));
        }
    });
    ui.label(RichText::new("Drag a note up/down (Shift = free) · double-click: snap to the nearest note · Shift-click: select several").small().color(theme::TEXT_DIM));
    ui.separator();
    if let Some(f) = action {
        app.checkpoint();
        let sel = app.pitch.selected.clone();
        if let Some(c) = app.project.audio_clip_mut(id) {
            for (i, n) in c.pitch_notes.iter_mut().enumerate() {
                if sel.is_empty() || sel.contains(&i) {
                    f(n);
                }
            }
        }
        app.modified = true;
    }
    if redetect {
        if let Some(cv) = &curve {
            app.checkpoint();
            let notes = segment(cv);
            if let Some(c) = app.project.audio_clip_mut(id) {
                c.pitch_notes = notes;
            }
            app.pitch.selected.clear();
            app.modified = true;
        }
    }
    let Some(curve) = curve else { return };
    let notes = app.project.audio_clips.iter().find(|c| c.id == id).map(|c| c.pitch_notes.clone()).unwrap_or_default();

    // Visible range: the clip's part of the file.
    let tps = app.project.ticks_per_second();
    let bpm = app.project.bpm;
    let t0 = clip.offset;
    let t1 = clip.source_pos(clip.len as f64 / tps, bpm);
    let lo = notes.iter().map(|n| (n.center + n.shift.min(0.0)).floor() as i32).min().unwrap_or(48) - 4;
    let hi = notes.iter().map(|n| (n.center + n.shift.max(0.0)).ceil() as i32).max().unwrap_or(72) + 4;
    let pps = app.pitch.px_per_sec;
    let size = egui::vec2(KEYS_W + ((t1 - t0) as f32 * pps).max(200.0), (hi - lo + 1) as f32 * ROW_H);
    let selected = app.pitch.selected.clone();
    let playhead = if app.is_playing() && app.song_mode {
        let secs = clip.source_pos((app.position_ticks() - clip.start as f64) / tps, bpm);
        (secs >= t0 && secs <= t1).then_some(secs)
    } else {
        None
    };

    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let p = ui.painter_at(rect);
        let gx = rect.left() + KEYS_W;
        let x_of = |s: f64| gx + ((s - t0) as f32) * pps;
        let y_of = |m: f32| rect.top() + (hi as f32 - m + 0.5) * ROW_H;
        for k in lo..=hi {
            let y = y_of(k as f32) - ROW_H / 2.0;
            let row = Rect::from_min_size(Pos2::new(gx, y), egui::vec2(size.x - KEYS_W, ROW_H));
            p.rect_filled(row, 0.0, if is_black(k) { theme::BG } else { theme::PANEL });
            let key = Rect::from_min_size(Pos2::new(rect.left(), y), egui::vec2(KEYS_W - 2.0, ROW_H - 1.0));
            p.rect_filled(key, 1.0, if is_black(k) { Color32::from_gray(30) } else { Color32::from_gray(200) });
            if k.rem_euclid(12) == 0 {
                p.text(Pos2::new(key.right() - 3.0, key.center().y), Align2::RIGHT_CENTER, name(k), FontId::proportional(9.0), Color32::from_gray(40));
                p.line_segment([Pos2::new(gx, y + ROW_H), Pos2::new(rect.right(), y + ROW_H)], Stroke::new(1.0, theme::GRID_BAR));
            }
        }
        // Note blobs + their (edited) pitch line.
        let blob = |n: &PitchNote| Rect::from_min_max(Pos2::new(x_of(n.start), y_of(n.center + n.shift) - ROW_H * 0.45), Pos2::new(x_of(n.end), y_of(n.center + n.shift) + ROW_H * 0.45));
        for (i, n) in notes.iter().enumerate() {
            if n.end < t0 || n.start > t1 {
                continue;
            }
            let r = blob(n);
            let sel = selected.contains(&i);
            let col = if n.is_edited() { theme::ACCENT } else { AUDIO_COLOR };
            p.rect_filled(r, ROW_H * 0.45, col.gamma_multiply(if sel { 0.55 } else { 0.3 }));
            p.rect_stroke(r, ROW_H * 0.45, Stroke::new(if sel { 2.0 } else { 1.0 }, if sel { theme::TEXT } else { col }), StrokeKind::Inside);
            // Original pitch (dim) and the result (bright).
            let fs = curve.frame_at(n.start);
            let fe = curve.frame_at(n.end);
            let mut prev: Option<(Pos2, Pos2)> = None;
            for f in fs..=fe {
                let m = curve.midi[f];
                if m <= 0.0 {
                    prev = None;
                    continue;
                }
                let s = f as f64 * ember_dsp::pitch_edit::HOP_SECS;
                let edited = m + n.shift + n.flatten * (n.center - m);
                let (a, b) = (Pos2::new(x_of(s), y_of(m)), Pos2::new(x_of(s), y_of(edited)));
                if let Some((pa, pb)) = prev {
                    if n.is_edited() {
                        p.line_segment([pa, a], Stroke::new(1.0, theme::TEXT_DIM.gamma_multiply(0.5)));
                    }
                    p.line_segment([pb, b], Stroke::new(1.5, theme::TEXT));
                }
                prev = Some((a, b));
            }
            if n.shift.abs() > 0.01 {
                p.text(r.right_top() + egui::vec2(3.0, -2.0), Align2::LEFT_BOTTOM, format!("{:+.2}", n.shift), FontId::proportional(9.0), theme::ACCENT);
            }
        }
        if let Some(s) = playhead {
            let x = x_of(s);
            p.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(2.0, theme::TEXT));
        }

        // ---- Interaction ---------------------------------------------------
        let hit = |pt: Pos2| notes.iter().enumerate().rev().find(|(_, n)| blob(n).expand(2.0).contains(pt)).map(|(i, _)| i);
        let shift_held = ui.input(|i| i.modifiers.shift);
        if resp.clicked() {
            match resp.interact_pointer_pos().and_then(hit) {
                Some(i) if shift_held => {
                    if !app.pitch.selected.remove(&i) {
                        app.pitch.selected.insert(i);
                    }
                }
                Some(i) => {
                    app.pitch.selected = [i].into();
                }
                None => app.pitch.selected.clear(),
            }
        }
        if resp.double_clicked() {
            if let Some(i) = resp.interact_pointer_pos().and_then(hit) {
                app.checkpoint();
                if let Some(c) = app.project.audio_clip_mut(id) {
                    let n = &mut c.pitch_notes[i];
                    n.shift = (n.center + n.shift).round() - n.center;
                }
                app.modified = true;
            }
        }
        if resp.drag_started() {
            if let Some(pt) = resp.interact_pointer_pos() {
                if let Some(i) = hit(pt) {
                    if !app.pitch.selected.contains(&i) {
                        app.pitch.selected = [i].into();
                    }
                    app.checkpoint();
                    let start: Vec<(usize, f32)> = app.pitch.selected.iter().map(|&k| (k, notes[k].shift)).collect();
                    app.pitch.drag = Some((pt.y, start));
                }
            }
        }
        if resp.dragged() {
            if let (Some((y0, start)), Some(pt)) = (app.pitch.drag.clone(), resp.interact_pointer_pos()) {
                let d = (y0 - pt.y) / ROW_H;
                if let Some(c) = app.project.audio_clip_mut(id) {
                    for (k, s0) in start {
                        let n = &mut c.pitch_notes[k];
                        let raw = s0 + d;
                        // Snap so the note lands on a semitone (keeps its own fine offset if Shift).
                        n.shift = if shift_held { raw } else { (n.center + raw).round() - n.center };
                    }
                }
                app.modified = true;
            }
        }
        if resp.drag_stopped() {
            app.pitch.drag = None;
        }
        if let Some(pt) = resp.hover_pos() {
            if hit(pt).is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            }
        }
    });
}
