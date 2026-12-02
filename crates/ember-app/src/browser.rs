//! Sound browser: your sample folders on the left. Click (or arrow keys) to
//! hear a sound, drag it onto the playlist or the channel rack, or use the
//! buttons to make a channel / load it into the selected channel.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, RichText};
use ember_dsp::sample::SampleData;
use ember_engine::audio::Command;
use ember_engine::project::{Instrument, SampleRef};

use crate::app::{EmberApp, Selection};
use crate::theme;

/// Drag-and-drop payload: a sound file from the browser.
#[derive(Clone, Debug)]
pub struct BrowserFile(pub PathBuf);

/// Most files kept decoded for instant replay.
const CACHE: usize = 24;
/// Most files indexed per folder for search.
const MAX_INDEX: usize = 20_000;

#[derive(Default)]
pub struct BrowserState {
    pub open: bool,
    roots: Vec<PathBuf>,
    loaded: bool,
    search: String,
    /// Directory listings: (subfolders, sound files).
    listing: HashMap<PathBuf, (Vec<PathBuf>, Vec<PathBuf>)>,
    /// Every sound under each root (built on first search).
    index: HashMap<PathBuf, Vec<PathBuf>>,
    selected: Option<PathBuf>,
    /// Decoded sounds, most recent last. Also keeps the previewed sound alive
    /// so the audio thread never frees it.
    cache: Vec<(PathBuf, Arc<SampleData>)>,
    /// Files in display order this frame (for arrow keys).
    order: Vec<PathBuf>,
}

fn is_sound(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("wav") || e.eq_ignore_ascii_case("wave"))
}

fn list_dir(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut dirs = vec![];
    let mut files = vec![];
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            let hidden = p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('.'));
            if hidden {
                continue;
            }
            if p.is_dir() {
                dirs.push(p);
            } else if is_sound(&p) {
                files.push(p);
            }
        }
    }
    let key = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    dirs.sort_by_key(key);
    files.sort_by_key(key);
    (dirs, files)
}

fn index_dir(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let (dirs, files) = list_dir(&d);
        out.extend(files);
        if out.len() >= MAX_INDEX {
            out.truncate(MAX_INDEX);
            break;
        }
        stack.extend(dirs.into_iter().rev());
    }
    out
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn stem_of(p: &Path) -> String {
    p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

impl BrowserState {
    pub fn new() -> Self {
        Self { open: true, ..Default::default() }
    }

    fn load_roots(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        // Dev/testing: EMBER_SOUNDS=<folder> shows that folder instead.
        if let Some(d) = std::env::var_os("EMBER_SOUNDS") {
            self.roots = vec![PathBuf::from(d)];
            return;
        }
        self.roots = crate::settings::config_dir()
            .and_then(|d| std::fs::read_to_string(d.join("browser.json")).ok())
            .and_then(|s| serde_json::from_str::<Vec<PathBuf>>(&s).ok())
            .unwrap_or_default();
    }

    fn save_roots(&self) {
        let Some(dir) = crate::settings::config_dir() else { return };
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(s) = serde_json::to_string_pretty(&self.roots) {
            let _ = std::fs::write(dir.join("browser.json"), s);
        }
    }

    /// Decoded sound (cached).
    pub fn sound(&mut self, p: &Path) -> Result<Arc<SampleData>, String> {
        if let Some(i) = self.cache.iter().position(|(q, _)| q == p) {
            let item = self.cache.remove(i);
            let d = item.1.clone();
            self.cache.push(item);
            return Ok(d);
        }
        let d = Arc::new(ember_engine::wav::read_wav(p)?);
        self.cache.push((p.to_path_buf(), d.clone()));
        if self.cache.len() > CACHE {
            // Keep the newest; the one playing is always the newest.
            self.cache.remove(0);
        }
        Ok(d)
    }
}

/// Play `p` through the speakers (stops the previous preview).
fn audition(app: &mut EmberApp, p: &Path) {
    match app.browser.sound(p) {
        Ok(d) => {
            let secs = d.frames() as f32 / d.sample_rate;
            app.send(Command::Preview(Some(d)));
            app.status = format!("{} · {secs:.2} s", name_of(p));
        }
        Err(e) => app.status = format!("Could not read {}: {e}", name_of(p)),
    }
}

/// New sampler channel playing `p` (one key = the sound at its pitch).
pub fn new_channel(app: &mut EmberApp, p: &Path) {
    let data = match app.browser.sound(p) {
        Ok(d) => d,
        Err(e) => {
            app.status = format!("Could not read {}: {e}", name_of(p));
            return;
        }
    };
    app.checkpoint();
    let mut inst = Instrument::drum("kick");
    if let Instrument::Drum(d) = &mut inst {
        d.sample = SampleRef::File(p.to_path_buf());
        d.data = Some(data);
    }
    let id = app.project.add_channel(&stem_of(p), inst, 0);
    app.selection = Selection::Channel(id);
    app.status = format!("New channel: {}", stem_of(p));
    app.touch();
}

/// Put `p` into the selected sampler / chopper channel.
fn load_into_selected(app: &mut EmberApp, p: &Path) {
    let Selection::Channel(id) = app.selection else {
        app.status = "Select a sample or Chop channel first".into();
        return;
    };
    let Some(ci) = app.project.channel_index(id) else { return };
    let data = match app.browser.sound(p) {
        Ok(d) => d,
        Err(e) => {
            app.status = format!("Could not read {}: {e}", name_of(p));
            return;
        }
    };
    let ok = matches!(app.project.channels[ci].instrument, Instrument::Drum(_) | Instrument::Chop(_));
    if !ok {
        app.status = "Only sample and Chop channels take a sound file".into();
        return;
    }
    app.checkpoint();
    let ch = &mut app.project.channels[ci];
    match &mut ch.instrument {
        Instrument::Drum(d) => {
            d.sample = SampleRef::File(p.to_path_buf());
            d.data = Some(data);
        }
        Instrument::Chop(c) => {
            c.params.slices = ember_dsp::instruments::chop::slice_by_transients(&data, 0.5);
            ember_dsp::instruments::chop::snap_to_zero(&data, &mut c.params.slices);
            c.sample = Some(SampleRef::File(p.to_path_buf()));
            c.data = Some(data);
        }
        _ => {}
    }
    ch.name = stem_of(p);
    app.status = format!("Loaded {} into the channel", name_of(p));
    app.touch();
}

/// One file row: click to listen, drag, double-click, right-click menu.
fn file_row(app: &mut EmberApp, ui: &mut egui::Ui, p: &Path, label: String) {
    let sel = app.browser.selected.as_deref() == Some(p);
    let r = ui
        .add(egui::Button::selectable(sel, RichText::new(label).small()).sense(egui::Sense::click_and_drag()))
        .on_hover_text(format!("{}\nClick: listen · drag to the playlist or rack · double-click: new channel", p.display()));
    if r.drag_started() {
        r.dnd_set_drag_payload(BrowserFile(p.to_path_buf()));
    }
    if r.clicked() {
        app.browser.selected = Some(p.to_path_buf());
        audition(app, p);
    }
    if r.double_clicked() {
        new_channel(app, p);
    }
    r.context_menu(|ui| {
        if ui.button("New channel with this sound").clicked() {
            new_channel(app, p);
            ui.close();
        }
        if ui.button("Load into the selected channel").clicked() {
            load_into_selected(app, p);
            ui.close();
        }
        if ui.button("Add to the playlist").clicked() {
            let row = (0..).find(|r| !app.project.audio_clips.iter().any(|c| c.track == *r)).unwrap_or(0);
            crate::playlist::import_files(app, &[p.to_path_buf()], row, 0);
            ui.close();
        }
    });
    app.browser.order.push(p.to_path_buf());
}

fn folder(app: &mut EmberApp, ui: &mut egui::Ui, dir: &Path, depth: usize) {
    if depth > 12 {
        return;
    }
    let (dirs, files) = app.browser.listing.entry(dir.to_path_buf()).or_insert_with(|| list_dir(dir)).clone();
    for d in dirs {
        egui::CollapsingHeader::new(RichText::new(name_of(&d)).small()).id_salt(&d).show(ui, |ui| folder(app, ui, &d, depth + 1));
    }
    for f in files {
        file_row(app, ui, &f, name_of(&f));
    }
}

pub fn show(app: &mut EmberApp, ui: &mut egui::Ui) {
    app.browser.load_roots();
    app.browser.order.clear();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Sounds").strong().color(theme::ACCENT));
        if ui.small_button("+ Folder").on_hover_text("Add a folder with your samples (it is remembered)").clicked() {
            if let Some(d) = rfd::FileDialog::new().set_title("Sample folder").pick_folder() {
                if !app.browser.roots.contains(&d) {
                    app.browser.roots.push(d);
                    app.browser.save_roots();
                }
            }
        }
        if ui.small_button("Refresh").on_hover_text("Read the folders again").clicked() {
            app.browser.listing.clear();
            app.browser.index.clear();
        }
    });
    ui.add(egui::TextEdit::singleline(&mut app.browser.search).hint_text("Search sounds…").desired_width(f32::INFINITY));
    ui.label(RichText::new("Click: listen · Up/Down: next · drag to playlist / rack").small().color(theme::TEXT_DIM));
    ui.separator();
    if app.browser.roots.is_empty() {
        ui.label(RichText::new("Add a folder with your drum kits and loops (+ Folder).").color(theme::TEXT_DIM));
        return;
    }
    let mut remove = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let q = app.browser.search.trim().to_lowercase();
        let roots = app.browser.roots.clone();
        if q.is_empty() {
            for (i, root) in roots.iter().enumerate() {
                let r = egui::CollapsingHeader::new(RichText::new(name_of(root)).strong()).id_salt(root).default_open(roots.len() == 1).show(ui, |ui| folder(app, ui, root, 0));
                r.header_response.on_hover_text(root.display().to_string()).context_menu(|ui| {
                    if ui.button("Remove this folder from the list").clicked() {
                        remove = Some(i);
                        ui.close();
                    }
                });
            }
        } else {
            let words: Vec<&str> = q.split_whitespace().collect();
            let mut shown = 0;
            for root in &roots {
                let all = app.browser.index.entry(root.clone()).or_insert_with(|| index_dir(root)).clone();
                for f in all {
                    let rel = f.strip_prefix(root).unwrap_or(&f).to_string_lossy().to_lowercase();
                    if words.iter().all(|w| rel.contains(w)) {
                        let parent = f.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        file_row(app, ui, &f, format!("{}  ·  {parent}", name_of(&f)));
                        shown += 1;
                        if shown >= 500 {
                            ui.label(RichText::new("More than 500 matches: type more to narrow it down").small().color(theme::TEXT_DIM));
                            return;
                        }
                    }
                }
            }
            if shown == 0 {
                ui.label(RichText::new("Nothing found").color(theme::TEXT_DIM));
            }
        }
    });
    if let Some(i) = remove {
        app.browser.roots.remove(i);
        app.browser.save_roots();
    }
    // Arrow keys: previous / next sound in the list, played at once.
    if !ui.ctx().egui_wants_keyboard_input() && ui.ui_contains_pointer() {
        let (up, down) = ui.input_mut(|i| (i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp), i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)));
        if (up || down) && !app.browser.order.is_empty() {
            let order = &app.browser.order;
            let cur = app.browser.selected.as_ref().and_then(|s| order.iter().position(|p| p == s));
            let next = match (cur, down) {
                (None, _) => 0,
                (Some(i), true) => (i + 1).min(order.len() - 1),
                (Some(i), false) => i.saturating_sub(1),
            };
            let p = order[next].clone();
            app.browser.selected = Some(p.clone());
            audition(app, &p);
        }
    }
}
