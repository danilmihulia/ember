//! Playlist (arrangement): pattern clips and audio clips on rows along a bar timeline.
//!
//! Patterns: click empty = place current pattern · drag = move · right edge = resize ·
//! right-click = delete · double-click = select its pattern.
//! Audio: drop WAV files (or "+ Audio") · drag = move (snaps to beats, Shift = free) ·
//! edges = trim · double-click = split there · right-click = delete · click = inspect.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind};
use ember_dsp::sample::SampleData;
use ember_engine::project::{AudioClip, Clip, BAR_TICKS, PPQ};

use crate::app::{EmberApp, Selection};
use crate::theme;

const ROW_H: f32 = 48.0;
const HEADER_W: f32 = 70.0;
const RULER_H: f32 = 18.0;
const EDGE_PX: f32 = 7.0;
const PEAK_BLOCK: usize = 256;
pub const AUDIO_COLOR: Color32 = Color32::from_rgb(86, 196, 206);

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Move { idx: usize, grab_bars: i64 },
    Resize { idx: usize, orig: Clip },
    AudioMove { id: u32, grab: i64 },
    AudioTrimL { id: u32, start: u32, len: u32, offset: f64 },
    AudioTrimR { id: u32 },
    /// Dragging on the ruler: loop region from the anchor bar.
    Loop { anchor: u32 },
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Body,
    Left,
    Right,
}

#[derive(Clone, Copy)]
enum Hit {
    Pattern(usize, bool),
    Audio(u32, Part),
}

pub struct PlaylistState {
    pub bar_w: f32,
    drag: Drag,
    /// Min/max per PEAK_BLOCK frames, per source file (waveform drawing).
    peaks: HashMap<PathBuf, Arc<Vec<[f32; 2]>>>,
    /// Row and tick under the mouse last frame (drop target for files).
    hover: Option<(usize, u32)>,
}

impl Default for PlaylistState {
    fn default() -> Self {
        Self { bar_w: 60.0, drag: Drag::None, peaks: HashMap::new(), hover: None }
    }
}

fn compute_peaks(d: &SampleData) -> Vec<[f32; 2]> {
    let ch = d.channels.max(1);
    d.data
        .chunks(PEAK_BLOCK * ch)
        .map(|block| {
            let (mut lo, mut hi) = (0.0f32, 0.0f32);
            for f in block.chunks(ch) {
                let v = f.iter().sum::<f32>() / ch as f32;
                lo = lo.min(v);
                hi = hi.max(v);
            }
            [lo, hi]
        })
        .collect()
}

impl PlaylistState {
    fn peaks_for(&mut self, c: &AudioClip) -> Option<Arc<Vec<[f32; 2]>>> {
        let d = c.data.as_ref()?;
        Some(self.peaks.entry(c.file.clone()).or_insert_with(|| Arc::new(compute_peaks(d))).clone())
    }
}

/// Mixer insert for new audio: the first one nothing is routed to yet.
fn free_insert(app: &EmberApp) -> usize {
    (1..app.project.mixer.len())
        .find(|&i| !app.project.channels.iter().any(|c| c.mixer_track == i) && !app.project.audio_clips.iter().any(|c| c.mixer_track == i))
        .unwrap_or(1.min(app.project.mixer.len().saturating_sub(1)))
}

/// Import audio files at (row, tick); each next file goes on the next row.
pub fn import_files(app: &mut EmberApp, files: &[PathBuf], row: usize, start: u32) {
    let mut row = row;
    let mut first = true;
    for f in files {
        let ext = f.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if ext != "wav" && ext != "wave" {
            app.status = format!("{}: only WAV files can be imported for now", f.display());
            continue;
        }
        let data = match ember_engine::wav::read_wav(f) {
            Ok(d) => Arc::new(d),
            Err(e) => {
                app.status = format!("Could not read {}: {e}", f.display());
                continue;
            }
        };
        if first {
            app.checkpoint();
            first = false;
        }
        let mt = free_insert(app);
        let id = app.project.add_audio_clip(f.clone(), data, row, start, mt);
        // Name a still-generic insert after the audio on it.
        let name = app.project.audio_clips.last().map(|c| c.name.clone()).unwrap_or_default();
        if let Some(m) = app.project.mixer.get_mut(mt) {
            if m.name.starts_with("Insert ") {
                m.name = name.chars().take(16).collect();
            }
        }
        while app.project.playlist_rows <= row {
            app.project.playlist_rows += 1;
        }
        app.selection = Selection::Audio(id);
        app.status = format!("Imported {}", f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        row += 1;
    }
    if !first {
        app.touch();
    }
}

/// Files dropped anywhere on the window land on the playlist.
pub fn handle_drops(app: &mut EmberApp, ctx: &egui::Context) {
    let files: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
    if files.is_empty() {
        return;
    }
    let (row, start) = match (app.view, app.playlist.hover) {
        (crate::app::View::Playlist, Some(h)) => h,
        _ => {
            // First row without audio, at the song start.
            let row = (0..).find(|r| !app.project.audio_clips.iter().any(|c| c.track == *r)).unwrap_or(0);
            (row, 0)
        }
    };
    app.view = crate::app::View::Playlist;
    import_files(app, &files, row, start);
}

fn pick_and_import(app: &mut EmberApp) {
    if let Some(files) = rfd::FileDialog::new().add_filter("Audio (WAV)", &["wav", "wave"]).pick_files() {
        let row = (0..).find(|r| !app.project.audio_clips.iter().any(|c| c.track == *r)).unwrap_or(0);
        import_files(app, &files, row, 0);
    }
}

/// Cut an audio clip in two at `tick` (song time).
fn split(app: &mut EmberApp, id: u32, tick: u32) {
    let tps = app.project.ticks_per_second();
    let Some(c) = app.project.audio_clips.iter().find(|c| c.id == id).cloned() else { return };
    if tick <= c.start || tick >= c.start + c.len {
        return;
    }
    app.checkpoint();
    let new_id = app.project.alloc_id();
    let cut = tick - c.start;
    let mut right = c.clone();
    right.id = new_id;
    right.start = tick;
    right.len = c.len - cut;
    right.offset = c.offset + cut as f64 / tps;
    right.fade_in = 0.0;
    if let Some(l) = app.project.audio_clip_mut(id) {
        l.len = cut;
        l.fade_out = 0.0;
    }
    app.project.audio_clips.push(right);
    app.selection = Selection::Audio(new_id);
    app.touch();
}

pub fn show(app: &mut EmberApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label("Zoom");
        ui.add(egui::Slider::new(&mut app.playlist.bar_w, 20.0..=320.0).show_value(false));
        if ui.button("+ Row").clicked() {
            app.checkpoint();
            app.project.playlist_rows += 1;
        }
        if ui.button("+ Audio").on_hover_text("Import WAV files (or drop them onto the playlist)").clicked() {
            pick_and_import(app);
        }
        ui.label(RichText::new("Click: place pattern · drag: move · edges: resize/trim · double-click audio: split · right-click: delete · drag on ruler: loop (right-click: clear) · drop WAV files here").small().color(theme::TEXT_DIM));
    });
    ui.separator();

    let song_bars = (app.project.song_len_ticks() / BAR_TICKS + 8).max(32);
    let rows = app.project.playlist_rows.max(1);
    let bar_w = app.playlist.bar_w;
    let size = egui::vec2(HEADER_W + song_bars as f32 * bar_w, RULER_H + rows as f32 * ROW_H);
    let clips = app.project.playlist.clone();
    let audio = app.project.audio_clips.clone();
    let tps = app.project.ticks_per_second();
    let playhead = if app.is_playing() && app.song_mode { Some(app.position_ticks()) } else { None };
    let pattern_names: Vec<(u32, String, usize)> = app.project.patterns.iter().enumerate().map(|(i, p)| (p.id, p.name.clone(), i)).collect();
    let free_snap = ui.input(|i| i.modifiers.shift);
    let selected_audio = match app.selection {
        Selection::Audio(id) => Some(id),
        _ => None,
    };
    let peaks: Vec<Option<Arc<Vec<[f32; 2]>>>> = audio.iter().map(|c| app.playlist.peaks_for(c)).collect();

    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let p = ui.painter_at(rect);
        let visible = ui.clip_rect();
        let o = rect.min;
        let gx = o.x + HEADER_W;
        let gy = o.y + RULER_H;
        let tick_x = |t: f64| gx + (t / BAR_TICKS as f64) as f32 * bar_w;
        let x_tick = |x: f32| ((x - gx) / bar_w * BAR_TICKS as f32).max(0.0) as f64;
        let to_bar = |x: f32| ((x - gx) / bar_w).floor().max(0.0) as i64;
        let to_row = |y: f32| (((y - gy) / ROW_H).floor().max(0.0) as usize).min(rows - 1);
        let snap = |t: f64| -> u32 {
            if free_snap {
                t.max(0.0) as u32
            } else {
                ((t / PPQ as f64).round().max(0.0) as u32) * PPQ
            }
        };
        let row_rect = |track: usize, start: u32, len: u32| {
            Rect::from_min_max(Pos2::new(tick_x(start as f64), gy + track as f32 * ROW_H + 2.0), Pos2::new(tick_x((start + len) as f64), gy + (track + 1) as f32 * ROW_H - 2.0))
        };
        let clip_rect = |c: &Clip| row_rect(c.track, c.start, c.len);
        let audio_rect = |c: &AudioClip| row_rect(c.track, c.start, c.len);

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
        // Pattern clips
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
            if let Some(pl) = app.project.pattern(c.pattern).map(|pp| pp.len_ticks()) {
                let mut t = c.start + pl;
                while t < c.start + c.len {
                    let x = tick_x(t as f64);
                    p.line_segment([Pos2::new(x, r.top() + 4.0), Pos2::new(x, r.bottom() - 4.0)], Stroke::new(1.0, Color32::from_black_alpha(120)));
                    t += pl;
                }
            }
        }
        // Audio clips with waveform
        for (c, pk) in audio.iter().zip(&peaks) {
            let r = audio_rect(c);
            if !r.intersects(visible) {
                continue;
            }
            let col = if c.mute { theme::TEXT_DIM } else { AUDIO_COLOR };
            p.rect_filled(r, 3.0, Color32::from_rgba_unmultiplied(col.r() / 3, col.g() / 3, col.b() / 3, 230));
            let sel = selected_audio == Some(c.id);
            p.rect_stroke(r, 3.0, Stroke::new(if sel { 2.0 } else { 1.0 }, if sel { theme::TEXT } else { col }), StrokeKind::Inside);
            let wave_top = r.top() + 14.0;
            let mid = (wave_top + r.bottom()) / 2.0;
            let half = (r.bottom() - wave_top) / 2.0 - 1.0;
            if let (Some(pk), Some(d)) = (pk, &c.data) {
                let gain = ember_dsp::util::db_to_gain(c.gain_db);
                let clip_secs = c.len as f64 / tps;
                let x0 = r.left().max(visible.left()).floor();
                let x1 = r.right().min(visible.right());
                let mut x = x0;
                while x < x1 {
                    let t0 = (x_tick(x) - c.start as f64) / tps;
                    let t1 = (x_tick(x + 1.0) - c.start as f64) / tps;
                    let f0 = ((c.offset + t0.max(0.0)) * d.sample_rate as f64) as usize / PEAK_BLOCK;
                    let f1 = (((c.offset + t1.max(0.0)) * d.sample_rate as f64) as usize / PEAK_BLOCK).max(f0 + 1);
                    if f0 < pk.len() {
                        let (lo, hi) = pk[f0..f1.min(pk.len())].iter().fold((0.0f32, 0.0f32), |a, b| (a.0.min(b[0]), a.1.max(b[1])));
                        let g = c.gain_at(t0.max(0.0), clip_secs, gain);
                        p.line_segment([Pos2::new(x + 0.5, mid - (hi * g).min(1.0) * half), Pos2::new(x + 0.5, mid - (lo * g).max(-1.0) * half + 0.5)], Stroke::new(1.0, col));
                    }
                    x += 1.0;
                }
            } else {
                p.text(r.center(), Align2::CENTER_CENTER, "missing file", FontId::proportional(10.0), theme::BAD);
            }
            // Fade shapes
            let fade_px = |secs: f32| (secs as f64 * tps / BAR_TICKS as f64) as f32 * bar_w;
            if c.fade_in > 0.0 {
                let w = fade_px(c.fade_in).min(r.width());
                p.line_segment([Pos2::new(r.left(), r.bottom()), Pos2::new(r.left() + w, wave_top)], Stroke::new(1.0, theme::TEXT));
            }
            if c.fade_out > 0.0 {
                let w = fade_px(c.fade_out).min(r.width());
                p.line_segment([Pos2::new(r.right() - w, wave_top), Pos2::new(r.right(), r.bottom())], Stroke::new(1.0, theme::TEXT));
            }
            let label = format!("{} -> {}", c.name, if c.mixer_track == 0 { "Master".to_string() } else { format!("Tr {}", c.mixer_track) });
            p.text(r.left_top() + egui::vec2(4.0, 1.0), Align2::LEFT_TOP, label, FontId::proportional(10.0), col);
        }
        // Loop region
        if let Some((ls, le)) = app.project.loop_region {
            let r = Rect::from_min_max(Pos2::new(tick_x(ls as f64), o.y), Pos2::new(tick_x(le as f64), gy));
            p.rect_filled(r, 2.0, theme::ACCENT.gamma_multiply(0.55));
            let body = Rect::from_min_max(Pos2::new(r.left(), gy), Pos2::new(r.right(), rect.bottom()));
            p.rect_filled(body, 0.0, theme::ACCENT.gamma_multiply(0.05));
            for x in [r.left(), r.right()] {
                p.line_segment([Pos2::new(x, o.y), Pos2::new(x, rect.bottom())], Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.6)));
            }
        }
        if let Some(t) = playhead {
            let x = tick_x(t);
            p.line_segment([Pos2::new(x, o.y), Pos2::new(x, rect.bottom())], Stroke::new(2.0, theme::TEXT));
        }

        // ---- Interaction -------------------------------------------------
        let pointer = resp.interact_pointer_pos().or(resp.hover_pos());
        app.playlist.hover = resp.hover_pos().or(ui.ctx().input(|i| i.pointer.hover_pos()).filter(|pt| rect.contains(*pt))).filter(|pt| pt.y >= gy && pt.x >= gx).map(|pt| (to_row(pt.y), snap(x_tick(pt.x))));
        let hit = |pt: Pos2| -> Option<Hit> {
            if let Some(c) = audio.iter().rev().find(|c| audio_rect(c).contains(pt)) {
                let r = audio_rect(c);
                let part = if pt.x < r.left() + EDGE_PX && r.width() > EDGE_PX * 3.0 {
                    Part::Left
                } else if pt.x > r.right() - EDGE_PX {
                    Part::Right
                } else {
                    Part::Body
                };
                return Some(Hit::Audio(c.id, part));
            }
            clips.iter().enumerate().rev().find_map(|(i, c)| {
                let r = clip_rect(c);
                r.contains(pt).then(|| Hit::Pattern(i, pt.x > r.right() - 8.0))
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
            if let Some(pt) = pointer.filter(|pt| pt.y < gy && pt.x >= gx) {
                app.checkpoint();
                app.playlist.drag = Drag::Loop { anchor: to_bar(pt.x) as u32 };
            }
            if let Some(pt) = pointer.filter(|pt| pt.y >= gy) {
                match hit(pt) {
                    Some(Hit::Pattern(i, edge)) => {
                        app.checkpoint();
                        let c = clips[i];
                        app.playlist.drag = if edge { Drag::Resize { idx: i, orig: c } } else { Drag::Move { idx: i, grab_bars: to_bar(pt.x) - (c.start / BAR_TICKS) as i64 } };
                    }
                    Some(Hit::Audio(id, part)) => {
                        app.checkpoint();
                        app.selection = Selection::Audio(id);
                        let c = audio.iter().find(|c| c.id == id).unwrap();
                        app.playlist.drag = match part {
                            Part::Body => Drag::AudioMove { id, grab: x_tick(pt.x) as i64 - c.start as i64 },
                            Part::Left => Drag::AudioTrimL { id, start: c.start, len: c.len, offset: c.offset },
                            Part::Right => Drag::AudioTrimR { id },
                        };
                    }
                    None => {}
                }
            }
        }
        if resp.dragged() {
            if let Some(pt) = pointer {
                let d = app.playlist.drag;
                let t = x_tick(pt.x);
                let min_len = (PPQ / 4).max(1);
                match d {
                    Drag::Move { idx, grab_bars } => {
                        if let Some(c) = app.project.playlist.get_mut(idx) {
                            c.start = ((to_bar(pt.x) - grab_bars).max(0) as u32) * BAR_TICKS;
                            c.track = to_row(pt.y);
                        }
                    }
                    Drag::Resize { idx, orig } => {
                        if let Some(c) = app.project.playlist.get_mut(idx) {
                            let end_bar = ((pt.x - gx) / bar_w).round().max(0.0) as u32;
                            c.len = (end_bar * BAR_TICKS).saturating_sub(orig.start).max(BAR_TICKS);
                        }
                    }
                    Drag::AudioMove { id, grab } => {
                        let row = to_row(pt.y);
                        if let Some(c) = app.project.audio_clip_mut(id) {
                            c.start = snap(t - grab as f64);
                            c.track = row;
                        }
                    }
                    Drag::AudioTrimL { id, start, len, offset } => {
                        let end = start + len;
                        // Can't reveal audio before the file start.
                        let earliest = (start as f64 - offset * tps).max(0.0).ceil() as u32;
                        let ns = snap(t).clamp(earliest, end - min_len.min(len));
                        if let Some(c) = app.project.audio_clip_mut(id) {
                            c.start = ns;
                            c.len = end - ns;
                            c.offset = (offset + (ns as f64 - start as f64) / tps).max(0.0);
                        }
                    }
                    Drag::AudioTrimR { id } => {
                        if let Some(c) = app.project.audio_clip_mut(id) {
                            let max_len = (((c.source_seconds() - c.offset) * tps).floor() as u32).max(min_len);
                            let ne = snap(t).max(c.start + min_len);
                            c.len = (ne - c.start).min(max_len);
                        }
                    }
                    Drag::Loop { anchor } => {
                        let bar = ((pt.x - gx) / bar_w).round().max(0.0) as u32;
                        let (a, b) = if bar > anchor { (anchor, bar) } else { (bar, anchor + 1) };
                        app.project.loop_region = Some((a * BAR_TICKS, b.max(a + 1) * BAR_TICKS));
                    }
                    Drag::None => {}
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
                match hit(pt) {
                    Some(Hit::Audio(id, _)) => app.selection = Selection::Audio(id),
                    Some(Hit::Pattern(..)) => {}
                    None => {
                        if let Some(pat) = app.project.pattern(app.current_pattern) {
                            let len = pat.len_ticks().div_ceil(BAR_TICKS) * BAR_TICKS;
                            let clip = Clip { pattern: pat.id, track: to_row(pt.y), start: to_bar(pt.x) as u32 * BAR_TICKS, len };
                            app.checkpoint();
                            app.project.playlist.push(clip);
                            app.touch();
                        }
                    }
                }
            }
        }
        if resp.double_clicked() {
            match pointer.and_then(hit) {
                Some(Hit::Pattern(i, _)) => app.current_pattern = clips[i].pattern,
                Some(Hit::Audio(id, _)) => {
                    if let Some(pt) = pointer {
                        split(app, id, snap(x_tick(pt.x)));
                    }
                }
                None => {}
            }
        }
        if resp.secondary_clicked() && pointer.is_some_and(|pt| pt.y < gy) && app.project.loop_region.is_some() {
            app.checkpoint();
            app.project.loop_region = None;
            app.touch();
        }
        if resp.secondary_clicked() && pointer.is_some_and(|pt| pt.y >= gy) {
            match pointer.and_then(hit) {
                Some(Hit::Pattern(i, _)) => {
                    app.checkpoint();
                    app.project.playlist.remove(i);
                    app.touch();
                }
                Some(Hit::Audio(id, _)) => {
                    app.checkpoint();
                    app.project.audio_clips.retain(|c| c.id != id);
                    if app.selection == Selection::Audio(id) {
                        app.selection = Selection::Track(0);
                    }
                    app.touch();
                }
                None => {}
            }
        }
        if let Some(pt) = resp.hover_pos() {
            let icon = match hit(pt) {
                Some(Hit::Pattern(_, true)) | Some(Hit::Audio(_, Part::Left | Part::Right)) => Some(egui::CursorIcon::ResizeHorizontal),
                Some(_) => Some(egui::CursorIcon::Grab),
                None => None,
            };
            if let Some(i) = icon {
                ui.ctx().set_cursor_icon(i);
            }
        }
        // Drop preview
        if ui.ctx().input(|i| !i.raw.hovered_files.is_empty()) {
            if let Some((row, t)) = app.playlist.hover {
                let r = row_rect(row, t, BAR_TICKS);
                p.rect_stroke(r, 3.0, Stroke::new(2.0, AUDIO_COLOR), StrokeKind::Inside);
            }
        }
    });
}
