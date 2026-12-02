//! Playlist (arrangement): pattern clips and audio clips on rows along a bar timeline.
//!
//! Patterns: click empty = place current pattern · drag = move (Alt: copy) · right edge = resize ·
//! right-click = delete · double-click = select its pattern.
//! Audio clips: Alt+drag = copy · Cmd+D = duplicate after itself.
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
const LANE_H: f32 = 30.0;
const HEADER_W: f32 = 96.0;
/// Size of the row mute button in the header.
const MUTE_W: f32 = 16.0;

/// The "M" button of the row whose top is at `y`.
fn mute_box(grid_x: f32, y: f32) -> Rect {
    Rect::from_min_size(Pos2::new(grid_x - MUTE_W - 4.0, y + 4.0), egui::vec2(MUTE_W, 14.0))
}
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
    /// Comping: dragging over a take lane.
    Comp { group: u32, lane: u32, row: usize, from: u32, to: u32 },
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
    /// Rows whose take lanes are shown.
    pub expanded: std::collections::HashSet<usize>,
    /// Row whose name is being edited, and the text so far.
    renaming: Option<(usize, String)>,
}

impl Default for PlaylistState {
    fn default() -> Self {
        Self { bar_w: 60.0, drag: Drag::None, peaks: HashMap::new(), hover: None, expanded: Default::default(), renaming: None }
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
        if !ember_engine::wav::is_audio_file(f) {
            app.status = format!("{}: not an audio file Ember can read (WAV, MP3, FLAC, OGG, AIFF)", f.display());
            continue;
        }
        let data = match ember_engine::wav::read_audio(f) {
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
        let fname = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let warp = ember_engine::project::guess_warp(&fname, &data);
        let id = app.project.add_audio_clip(f.clone(), data, row, start, mt);
        if let Some(w) = warp {
            app.project.set_clip_warp(id, w);
        }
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
        let fitted = warp.map(|w| format!(" · loop at {:.0} BPM, fitted to the project tempo (Warp panel to change)", w.source_bpm)).unwrap_or_default();
        app.status = format!("Imported {}{fitted}", f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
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
    // MIDI files go into the selected channel's pattern.
    let is_midi = |p: &PathBuf| p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("mid") || e.eq_ignore_ascii_case("midi"));
    let (midi, files): (Vec<PathBuf>, Vec<PathBuf>) = files.into_iter().partition(is_midi);
    if let Some(m) = midi.first() {
        let chan = match app.selection {
            Selection::Channel(id) => Some(id),
            _ => app.project.channels.first().map(|c| c.id),
        };
        match chan {
            Some(id) => {
                app.selection = Selection::Channel(id);
                crate::piano::import_midi(app, id, m);
            }
            None => app.status = "Add a channel first, then drop the MIDI file".into(),
        }
    }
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
    if let Some(files) = rfd::FileDialog::new().add_filter("Audio", &ember_engine::wav::AUDIO_EXTENSIONS).pick_files() {
        let row = (0..).find(|r| !app.project.audio_clips.iter().any(|c| c.track == *r)).unwrap_or(0);
        import_files(app, &files, row, 0);
    }
}

/// Cut an audio clip in two at `tick` (song time).
fn split(app: &mut EmberApp, id: u32, tick: u32) {
    let before = app.project.clone();
    if let Some(new_id) = app.project.split_audio_clip(id, tick) {
        let after = std::mem::replace(&mut app.project, before);
        app.checkpoint();
        app.project = after;
        app.selection = Selection::Audio(new_id);
        app.touch();
    }
}

/// Take lanes shown under a row (0 when collapsed or no takes).
fn row_lanes(app: &EmberApp, row: usize) -> u32 {
    if !app.playlist.expanded.contains(&row) {
        return 0;
    }
    app.project.audio_clips.iter().filter(|c| c.track == row && c.group != 0).map(|c| c.lane + 1).max().unwrap_or(0)
}

pub fn show(app: &mut EmberApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label("Zoom");
        ui.add(egui::Slider::new(&mut app.playlist.bar_w, 20.0..=320.0).show_value(false));
        if ui.button("+ Row").clicked() {
            app.checkpoint();
            app.project.playlist_rows += 1;
        }
        if ui.button("+ Audio").on_hover_text("Import audio files: WAV, MP3, FLAC, OGG, AIFF (or drop them onto the playlist)").clicked() {
            pick_and_import(app);
        }
        ui.label(RichText::new("Click: place pattern · drag: move · edges: resize/trim · double-click audio: split · Takes: open lanes, drag over a take to use it · right-click: delete · drag on ruler: loop (right-click: clear) · drop audio files here").small().color(theme::TEXT_DIM));
    });
    ui.separator();

    let song_bars = (app.project.song_len_ticks() / BAR_TICKS + 8).max(32);
    let rows = app.project.playlist_rows.max(1);
    let bar_w = app.playlist.bar_w;
    // Row layout: each row is ROW_H plus its open take lanes.
    let lanes: Vec<u32> = (0..rows).map(|r| row_lanes(app, r)).collect();
    let has_takes: Vec<bool> = (0..rows).map(|r| app.project.audio_clips.iter().any(|c| c.track == r && c.group != 0)).collect();
    let mut row_off = vec![0.0f32; rows + 1];
    for r in 0..rows {
        row_off[r + 1] = row_off[r] + ROW_H + lanes[r] as f32 * LANE_H;
    }
    let size = egui::vec2(HEADER_W + song_bars as f32 * bar_w, RULER_H + row_off[rows]);
    let clips = app.project.playlist.clone();
    let audio = app.project.audio_clips.clone();
    let tps = app.project.ticks_per_second();
    let bpm = app.project.bpm;
    let playhead = if app.is_playing() && app.song_mode { Some(app.position_ticks()) } else { None };
    let pattern_names: Vec<(u32, String, usize)> = app.project.patterns.iter().enumerate().map(|(i, p)| (p.id, p.name.clone(), i)).collect();
    let free_snap = ui.input(|i| i.modifiers.shift);
    let selected_audio = match app.selection {
        Selection::Audio(id) => Some(id),
        _ => None,
    };
    let peaks: Vec<Option<Arc<Vec<[f32; 2]>>>> = audio.iter().map(|c| app.playlist.peaks_for(c)).collect();
    let row_names: Vec<String> = (0..rows).map(|r| app.project.row_name(r)).collect();
    let row_muted: Vec<bool> = (0..rows).map(|r| app.project.row_muted(r)).collect();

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
        let to_row = |y: f32| {
            let rel = y - gy;
            (0..rows).rev().find(|r| row_off[*r] <= rel).unwrap_or(0)
        };
        // (row, lane) when the point is over a take lane.
        let to_lane = |y: f32| -> Option<(usize, u32)> {
            let r = to_row(y);
            let rel = y - gy - row_off[r] - ROW_H;
            (rel >= 0.0 && lanes[r] > 0).then(|| (r, ((rel / LANE_H) as u32).min(lanes[r] - 1)))
        };
        let snap = |t: f64| -> u32 {
            if free_snap {
                t.max(0.0) as u32
            } else {
                ((t / PPQ as f64).round().max(0.0) as u32) * PPQ
            }
        };
        let row_rect = |track: usize, start: u32, len: u32| {
            let top = gy + row_off[track.min(rows)];
            Rect::from_min_max(Pos2::new(tick_x(start as f64), top + 2.0), Pos2::new(tick_x((start + len) as f64), top + ROW_H - 2.0))
        };
        let clip_rect = |c: &Clip| row_rect(c.track, c.start, c.len);
        let audio_rect = |c: &AudioClip| row_rect(c.track, c.start, c.len);
        let lane_rect = |c: &AudioClip| {
            let top = gy + row_off[c.track.min(rows)] + ROW_H + c.lane as f32 * LANE_H;
            Rect::from_min_max(Pos2::new(tick_x(c.start as f64), top + 1.0), Pos2::new(tick_x((c.start + c.len) as f64), top + LANE_H - 1.0))
        };
        // Comp result on the main row: muted takes only show in their lanes.
        let on_main = |c: &AudioClip| c.group == 0 || !c.mute;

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
            let y = gy + row_off[r];
            p.line_segment([Pos2::new(o.x, y), Pos2::new(rect.right(), y)], Stroke::new(1.0, theme::GRID));
            let muted = row_muted[r];
            let name = p.layout_no_wrap(row_names[r].clone(), FontId::proportional(11.0), if muted { theme::GRID_BAR } else { theme::TEXT_DIM });
            let name_rect = Rect::from_min_size(Pos2::new(o.x + 6.0, y + ROW_H / 2.0 - if has_takes[r] { 7.0 } else { 0.0 } - name.size().y / 2.0), name.size());
            p.with_clip_rect(Rect::from_min_max(Pos2::new(o.x, y), Pos2::new(gx - MUTE_W - 6.0, y + ROW_H))).galley(name_rect.min, name, theme::TEXT_DIM);
            let mb = mute_box(gx, y);
            p.rect_filled(mb, 3.0, if muted { theme::WARN } else { theme::SURFACE_HI });
            p.text(mb.center(), Align2::CENTER_CENTER, "M", FontId::proportional(10.0), if muted { Color32::BLACK } else { theme::TEXT_DIM });
            if muted {
                p.rect_filled(Rect::from_min_max(Pos2::new(gx, y), Pos2::new(rect.right(), y + ROW_H)), 0.0, Color32::from_black_alpha(60));
            }
            if has_takes[r] {
                let open = lanes[r] > 0;
                p.text(Pos2::new(o.x + 6.0, y + ROW_H / 2.0 + 8.0), Align2::LEFT_CENTER, if open { "Takes -" } else { "Takes +" }, FontId::proportional(10.0), AUDIO_COLOR);
            }
            for l in 0..lanes[r] {
                let ly = y + ROW_H + l as f32 * LANE_H;
                p.rect_filled(Rect::from_min_size(Pos2::new(o.x, ly), egui::vec2(size.x, LANE_H)), 0.0, theme::BG);
                p.line_segment([Pos2::new(o.x, ly), Pos2::new(rect.right(), ly)], Stroke::new(1.0, theme::GRID));
                p.text(Pos2::new(o.x + 14.0, ly + LANE_H / 2.0), Align2::LEFT_CENTER, format!("Take {}", l + 1), FontId::proportional(10.0), theme::TEXT_DIM);
            }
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
            if !on_main(c) {
                continue;
            }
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
                    let f0 = (c.data_pos(t0.max(0.0), bpm) * d.sample_rate as f64) as usize / PEAK_BLOCK;
                    let f1 = ((c.data_pos(t1.max(0.0), bpm) * d.sample_rate as f64) as usize / PEAK_BLOCK).max(f0 + 1);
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
        // Take lanes: every take, the parts in use bright, the rest dim.
        for (c, pk) in audio.iter().zip(&peaks) {
            if c.group == 0 || lanes.get(c.track).copied().unwrap_or(0) == 0 {
                continue;
            }
            let r = lane_rect(c);
            if !r.intersects(visible) {
                continue;
            }
            let col = if c.mute { theme::TEXT_DIM.gamma_multiply(0.6) } else { AUDIO_COLOR };
            p.rect_filled(r, 2.0, Color32::from_rgba_unmultiplied(col.r() / 4, col.g() / 4, col.b() / 4, 230));
            p.rect_stroke(r, 2.0, Stroke::new(1.0, col), StrokeKind::Inside);
            if let (Some(pk), Some(d)) = (pk, &c.data) {
                let mid = r.center().y;
                let half = r.height() / 2.0 - 2.0;
                let mut x = r.left().max(visible.left()).floor();
                while x < r.right().min(visible.right()) {
                    let t0 = ((x_tick(x) - c.start as f64) / tps).max(0.0);
                    let t1 = ((x_tick(x + 1.0) - c.start as f64) / tps).max(0.0);
                    let f0 = (c.data_pos(t0, bpm) * d.sample_rate as f64) as usize / PEAK_BLOCK;
                    let f1 = ((c.data_pos(t1, bpm) * d.sample_rate as f64) as usize / PEAK_BLOCK).max(f0 + 1);
                    if f0 < pk.len() {
                        let (lo, hi) = pk[f0..f1.min(pk.len())].iter().fold((0.0f32, 0.0f32), |a, b| (a.0.min(b[0]), a.1.max(b[1])));
                        p.line_segment([Pos2::new(x + 0.5, mid - hi.min(1.0) * half), Pos2::new(x + 0.5, mid - lo.max(-1.0) * half + 0.5)], Stroke::new(1.0, col));
                    }
                    x += 1.0;
                }
            }
        }
        if let Drag::Comp { row, lane, from, to, .. } = app.playlist.drag {
            let (a, b) = (from.min(to), from.max(to));
            let top = gy + row_off[row] + ROW_H + lane as f32 * LANE_H;
            let r = Rect::from_min_max(Pos2::new(tick_x(a as f64), top), Pos2::new(tick_x(b as f64), top + LANE_H));
            p.rect_filled(r, 2.0, theme::ACCENT.gamma_multiply(0.3));
            p.rect_stroke(r, 2.0, Stroke::new(1.5, theme::ACCENT), StrokeKind::Inside);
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
        // A sound dragged from the browser: new audio clip where it is dropped.
        if let Some(f) = resp.dnd_release_payload::<crate::browser::BrowserFile>() {
            if let Some(pt) = ui.ctx().pointer_latest_pos().filter(|pt| pt.y >= gy && pt.x >= gx) {
                let (row, t) = (to_row(pt.y), snap(x_tick(pt.x)));
                import_files(app, std::slice::from_ref(&f.0), row, t);
            }
        }
        app.playlist.hover = resp.hover_pos().or(ui.ctx().input(|i| i.pointer.hover_pos()).filter(|pt| rect.contains(*pt))).filter(|pt| pt.y >= gy && pt.x >= gx).map(|pt| (to_row(pt.y), snap(x_tick(pt.x))));
        let hit = |pt: Pos2| -> Option<Hit> {
            if let Some(c) = audio.iter().rev().find(|c| on_main(c) && audio_rect(c).contains(pt)) {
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
            let lane_hit = pointer.filter(|pt| pt.y >= gy && pt.x >= gx).and_then(|pt| to_lane(pt.y).map(|l| (pt, l)));
            if let Some((pt, (row, lane))) = lane_hit {
                let t = snap(x_tick(pt.x));
                let g = audio.iter().filter(|c| c.track == row && c.lane == lane && c.group != 0).min_by_key(|c| (c.start as i64 - t as i64).abs()).map(|c| c.group);
                if let Some(group) = g {
                    app.playlist.drag = Drag::Comp { group, lane, row, from: t, to: t };
                }
            }
            if let Some(pt) = pointer.filter(|pt| pt.y >= gy && lane_hit.is_none()) {
                // Alt+drag on a clip's body: drag a copy, leave the original.
                let alt = ui.input(|i| i.modifiers.alt);
                match hit(pt) {
                    Some(Hit::Pattern(i, edge)) => {
                        app.checkpoint();
                        let c = clips[i];
                        let i = if alt && !edge {
                            app.project.playlist.push(c);
                            app.project.playlist.len() - 1
                        } else {
                            i
                        };
                        app.playlist.drag = if edge { Drag::Resize { idx: i, orig: c } } else { Drag::Move { idx: i, grab_bars: to_bar(pt.x) - (c.start / BAR_TICKS) as i64 } };
                    }
                    Some(Hit::Audio(id, part)) => {
                        app.checkpoint();
                        let c = audio.iter().find(|c| c.id == id).unwrap();
                        let id = if alt && part == Part::Body { app.project.duplicate_audio_clip(id, c.start).unwrap_or(id) } else { id };
                        app.selection = Selection::Audio(id);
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
                        let bpm = app.project.bpm;
                        let st = app.project.audio_clips.iter().find(|c| c.id == id).map_or(1.0, |c| c.stretch(bpm));
                        let earliest = (start as f64 - offset * st * tps).max(0.0).ceil() as u32;
                        let ns = snap(t).clamp(earliest, end - min_len.min(len));
                        if let Some(c) = app.project.audio_clip_mut(id) {
                            c.start = ns;
                            c.len = end - ns;
                            c.offset = (offset + (ns as f64 - start as f64) / tps / st).max(0.0);
                        }
                    }
                    Drag::AudioTrimR { id } => {
                        let bpm = app.project.bpm;
                        if let Some(c) = app.project.audio_clip_mut(id) {
                            let max_len = (((c.source_seconds() - c.offset) * c.stretch(bpm) * tps).floor() as u32).max(min_len);
                            let ne = snap(t).max(c.start + min_len);
                            c.len = (ne - c.start).min(max_len);
                        }
                    }
                    Drag::Comp { group, lane, row, from, .. } => {
                        app.playlist.drag = Drag::Comp { group, lane, row, from, to: snap(t) };
                    }
                    Drag::Loop { anchor } => {
                        let bar = ((pt.x - gx) / bar_w).round().max(0.0) as u32;
                        let (a, b) = if bar > anchor { (anchor, bar) } else { (bar, anchor + 1) };
                        app.project.loop_region = Some((a * BAR_TICKS, b.max(a + 1) * BAR_TICKS));
                    }
                    Drag::None => {}
                }
                if d != Drag::None && !matches!(d, Drag::Comp { .. }) {
                    app.touch();
                }
            }
        }
        if resp.drag_stopped() {
            if let Drag::Comp { group, lane, from, to, .. } = app.playlist.drag {
                if from != to {
                    app.checkpoint();
                    app.project.comp_select(group, lane, from.min(to), from.max(to));
                    app.touch();
                }
            }
            app.playlist.drag = Drag::None;
        }
        // Click on a take lane: use that take for the piece under the mouse.
        if resp.clicked() {
            if let Some(pt) = pointer.filter(|pt| pt.x >= gx) {
                if let Some((row, lane)) = to_lane(pt.y) {
                    let t = x_tick(pt.x) as u32;
                    if let Some(c) = audio.iter().find(|c| c.track == row && c.lane == lane && c.group != 0 && c.start <= t && t < c.start + c.len) {
                        app.checkpoint();
                        app.project.comp_select(c.group, lane, c.start, c.start + c.len);
                        app.touch();
                    }
                }
            }
            // Header click: M toggles the row mute; on a row with takes,
            // elsewhere shows / hides its lanes.
            if let Some(pt) = pointer.filter(|pt| pt.x < gx && pt.y >= gy) {
                let r = to_row(pt.y);
                if mute_box(gx, gy + row_off[r]).expand(2.0).contains(pt) {
                    app.checkpoint();
                    let m = app.project.row_muted(r);
                    app.project.row_mut(r).mute = !m;
                    app.touch();
                } else if has_takes[r] && !app.playlist.expanded.remove(&r) {
                    app.playlist.expanded.insert(r);
                }
            }
        }
        if resp.clicked() {
            if let Some(pt) = pointer.filter(|pt| pt.y >= gy && pt.x >= gx && to_lane(pt.y).is_none()) {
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
        // Double-click a row name: rename it.
        if resp.double_clicked() {
            if let Some(pt) = pointer.filter(|pt| pt.x < gx - MUTE_W - 6.0 && pt.y >= gy) {
                let r = to_row(pt.y);
                let cur = app.project.rows.get(r).map(|x| x.name.clone()).unwrap_or_default();
                app.playlist.renaming = Some((r, cur));
            }
        }
        if let Some((r, mut text)) = app.playlist.renaming.take() {
            let top = gy + row_off[r.min(rows)];
            let area = Rect::from_min_size(Pos2::new(o.x + 2.0, top + ROW_H / 2.0 - 10.0), egui::vec2(HEADER_W - MUTE_W - 8.0, 20.0));
            let e = ui.put(area, egui::TextEdit::singleline(&mut text).hint_text("Name").font(egui::TextStyle::Small));
            e.request_focus();
            let done = ui.input(|i| i.key_pressed(egui::Key::Enter)) || e.lost_focus();
            let cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
            if cancel {
            } else if done {
                if app.project.rows.get(r).map(|x| x.name.as_str()).unwrap_or("") != text.trim() {
                    app.checkpoint();
                    app.project.row_mut(r).name = text.trim().to_string();
                    app.touch();
                }
            } else {
                app.playlist.renaming = Some((r, text));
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
