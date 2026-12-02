//! App state, transport bar, file handling, undo/redo and layout.

use std::path::PathBuf;

use eframe::egui::{self, Key, KeyboardShortcut, Modifiers, RichText};
use ember_engine::audio::{AudioHandle, Command};
use ember_engine::project::{Project, BAR_TICKS, PPQ};
use ember_engine::PlayMode;

use crate::theme;

const UNDO_LIMIT: usize = 200;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Rack,
    Piano,
    Playlist,
    Mixer,
    Pitch,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    Channel(u32),
    Track(usize),
    /// Audio clip on the playlist (by id).
    Audio(u32),
}

/// An action that would throw away unsaved changes: asked about first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pending {
    New,
    Open,
    /// Index into the recent-projects list.
    Recent(usize),
    Demo,
    Quit,
}

enum StemMsg {
    Progress(usize, usize),
    Done(String),
}

pub struct EmberApp {
    pub project: Project,
    pub audio: Option<AudioHandle>,
    pub audio_error: Option<String>,
    pub path: Option<PathBuf>,
    pub view: View,
    pub selection: Selection,
    pub current_pattern: u32,
    pub song_mode: bool,
    pub status: String,
    /// Project changed this frame -> send snapshot to the audio thread.
    pub dirty: bool,
    /// Unsaved changes since last save.
    pub modified: bool,
    undo: Vec<Project>,
    redo: Vec<Project>,
    /// Displayed meter levels with decay, per mixer track.
    pub meter_disp: Vec<(f32, f32)>,
    pub piano: crate::piano::PianoState,
    pub playlist: crate::playlist::PlaylistState,
    pub settings: crate::settings::SettingsState,
    pub audio_config: ember_engine::audio::AudioConfig,
    pub midi: crate::record::MidiState,
    pub rec: crate::record::AudioRec,
    pub pitch: crate::pitch::PitchState,
    pub browser: crate::browser::BrowserState,
    /// Mastering assistant running in the background, and its last report.
    pub master_job: Option<std::sync::mpsc::Receiver<(Vec<ember_dsp::effects::EffectParams>, ember_engine::mastering::Report, ember_engine::mastering::Target)>>,
    pub master_report: Option<(ember_engine::mastering::Report, ember_engine::mastering::Target)>,
    /// Stem export running in the background: progress / final message.
    stems_job: Option<std::sync::mpsc::Receiver<StemMsg>>,
    last_edit: (u64, std::time::Instant),
    preview_offs: Vec<(std::time::Instant, u32, u8)>,
    /// Dev tool: EMBER_SCREENSHOT=<dir> captures every view to PPM and quits.
    shot: Option<(std::path::PathBuf, usize, u32)>,
    /// "Save changes?" dialog waiting for an answer.
    pending: Option<Pending>,
    allow_close: bool,
    last_autosave: std::time::Instant,
}

impl EmberApp {
    pub fn new(open: Option<PathBuf>) -> Self {
        let (mut project, path, status) = match open {
            Some(p) => match Project::load(&p) {
                Ok(proj) => (proj, Some(p), "Opened project".to_string()),
                Err(e) => (ember_engine::demo::trap_demo(), None, format!("Could not open: {e}")),
            },
            None => (ember_engine::demo::trap_demo(), None, "Demo project loaded — press Space to play".to_string()),
        };
        let errs = project.resolve_samples();
        let audio_config = crate::settings::load_audio_config();
        let (audio, audio_error) = match AudioHandle::start_with(project.clone(), &audio_config) {
            Ok(a) => (Some(a), None),
            Err(e) => (None, Some(e)),
        };
        let current_pattern = project.patterns.first().map(|p| p.id).unwrap_or(0);
        let selection = project.channels.first().map(|c| Selection::Channel(c.id)).unwrap_or(Selection::Track(0));
        let mut app = Self {
            project,
            audio,
            audio_error,
            path,
            view: View::Rack,
            selection,
            current_pattern,
            song_mode: true,
            status: if errs.is_empty() { status } else { errs.join("; ") },
            dirty: false,
            modified: false,
            undo: vec![],
            redo: vec![],
            meter_disp: vec![],
            piano: Default::default(),
            playlist: Default::default(),
            settings: Default::default(),
            audio_config,
            midi: Default::default(),
            rec: Default::default(),
            pitch: Default::default(),
            browser: crate::browser::BrowserState::new(),
            master_job: None,
            master_report: None,
            stems_job: None,
            last_edit: (0, std::time::Instant::now()),
            preview_offs: vec![],
            shot: std::env::var_os("EMBER_SCREENSHOT").map(|d| (std::path::PathBuf::from(d), 0, 0)),
            pending: None,
            allow_close: false,
            last_autosave: std::time::Instant::now(),
        };
        app.send(Command::SetMode(PlayMode::Song));
        if let (Some(p), None) = (&app.path, &app.shot) {
            crate::settings::remember_project(p);
        }
        if app.shot.is_some() {
            let rows: Vec<usize> = app.project.audio_clips.iter().filter(|c| c.group != 0).map(|c| c.track).collect();
            app.playlist.expanded.extend(rows);
        }
        app
    }

    pub fn send(&mut self, cmd: Command) {
        if let Some(a) = &mut self.audio {
            if !a.send(cmd) {
                self.status = "Audio queue full — command dropped".into();
            }
        }
    }

    /// Call BEFORE mutating the project for an undoable edit.
    pub fn checkpoint(&mut self) {
        self.undo.push(self.project.clone());
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.modified = true;
        self.dirty = true;
    }

    /// For continuous edits (slider drags): mark changed without a new undo step.
    pub fn touch(&mut self) {
        self.modified = true;
        self.dirty = true;
    }

    fn undo(&mut self) {
        if let Some(prev) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.project, prev));
            self.after_replace();
            self.status = "Undo".into();
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.project, next));
            self.after_replace();
            self.status = "Redo".into();
        }
    }

    fn after_replace(&mut self) {
        self.project.resolve_samples();
        if self.project.pattern(self.current_pattern).is_none() {
            self.current_pattern = self.project.patterns.first().map(|p| p.id).unwrap_or(0);
        }
        if let Selection::Channel(id) = self.selection {
            if self.project.channel_index(id).is_none() {
                self.selection = Selection::Track(0);
            }
        }
        if let Selection::Audio(id) = self.selection {
            if !self.project.audio_clips.iter().any(|c| c.id == id) {
                self.selection = Selection::Track(0);
            }
        }
        self.dirty = true;
        self.modified = true;
    }

    pub fn is_playing(&self) -> bool {
        self.audio.as_ref().map(|a| a.shared().playing.load(std::sync::atomic::Ordering::Relaxed)).unwrap_or(false)
    }

    pub fn position_ticks(&self) -> f64 {
        self.audio.as_ref().map(|a| a.shared().position()).unwrap_or(0.0)
    }

    pub fn toggle_play(&mut self) {
        if self.is_playing() {
            self.send(Command::Stop);
        } else {
            if self.midi.armed {
                crate::record::start_recording_transport(self);
            } else {
                self.sync_mode();
                self.send(Command::Play);
            }
        }
    }

    pub fn sync_mode(&mut self) {
        let mode = if self.song_mode { PlayMode::Song } else { PlayMode::Pattern(self.current_pattern) };
        self.send(Command::SetMode(mode));
    }

    /// Audition a note; note-on is released automatically after a short time.
    pub fn preview(&mut self, channel: u32, key: u8, on: bool) {
        self.send(Command::LiveNote { channel, key, vel: 0.85, on });
        if on {
            self.preview_offs.push((std::time::Instant::now() + std::time::Duration::from_millis(300), channel, key));
        }
    }

    fn release_previews(&mut self) {
        let now = std::time::Instant::now();
        let due: Vec<(u32, u8)> = self.preview_offs.iter().filter(|p| p.0 <= now).map(|p| (p.1, p.2)).collect();
        self.preview_offs.retain(|p| p.0 > now);
        for (c, k) in due {
            self.send(Command::LiveNote { channel: c, key: k, vel: 0.0, on: false });
        }
    }

    /// Continuous edit (slider drag): one undo step per gesture on the same target
    /// (a new step after 1 s of inactivity or when the target changes).
    pub fn edit(&mut self, key: u64, f: impl FnOnce(&mut Project)) {
        let now = std::time::Instant::now();
        if self.last_edit.0 != key || now.duration_since(self.last_edit.1).as_millis() > 1000 {
            self.checkpoint();
        }
        f(&mut self.project);
        self.last_edit = (key, now);
        self.touch();
    }

    fn replace_project(&mut self, mut p: Project, path: Option<PathBuf>) {
        self.send(Command::Stop);
        p.resolve_samples();
        self.project = p;
        self.path = path;
        self.undo.clear();
        self.redo.clear();
        self.modified = false;
        self.after_replace();
        self.modified = false;
        self.current_pattern = self.project.patterns.first().map(|p| p.id).unwrap_or(0);
        self.selection = self.project.channels.first().map(|c| Selection::Channel(c.id)).unwrap_or(Selection::Track(0));
    }

    /// Run `a` now, or first ask to save when there are unsaved changes.
    pub fn request(&mut self, a: Pending) {
        if self.modified && self.shot.is_none() {
            self.pending = Some(a);
        } else {
            self.run_pending(a, &None);
        }
    }

    fn run_pending(&mut self, a: Pending, ctx: &Option<egui::Context>) {
        match a {
            Pending::New => self.new_project(),
            Pending::Open => self.open(),
            Pending::Recent(i) => {
                if let Some(p) = crate::settings::recent_projects().get(i).cloned() {
                    self.open_path(p);
                }
            }
            Pending::Demo => self.replace_project(ember_engine::demo::trap_demo(), None),
            Pending::Quit => {
                self.allow_close = true;
                if let Some(c) = ctx {
                    c.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn save_changes_dialog(&mut self, ctx: &egui::Context) {
        // Closing the window with unsaved work: stop and ask.
        if ctx.input(|i| i.viewport().close_requested()) && self.modified && !self.allow_close && self.shot.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.pending = Some(Pending::Quit);
        }
        let Some(a) = self.pending else { return };
        let mut answer: Option<u8> = None;
        egui::Modal::new(egui::Id::unique("save_changes")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.label(RichText::new("Save changes?").strong().size(16.0));
            ui.label(format!("\"{}\" has changes that are not saved yet.", self.project.name));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(RichText::new("Save").strong()).clicked() {
                    answer = Some(0);
                }
                if ui.button("Don't save").clicked() {
                    answer = Some(1);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    answer = Some(2);
                }
            });
        });
        match answer {
            Some(0) => {
                self.save(false);
                self.pending = None;
                if !self.modified {
                    self.run_pending(a, &Some(ctx.clone()));
                }
            }
            Some(1) => {
                self.pending = None;
                self.modified = false;
                self.run_pending(a, &Some(ctx.clone()));
            }
            Some(_) => self.pending = None,
            None => {}
        }
    }

    /// Every 2 minutes with unsaved changes: a safety copy in the settings folder
    /// (never over the user's own file).
    fn autosave(&mut self) {
        if !self.modified || self.shot.is_some() || self.last_autosave.elapsed().as_secs() < 120 {
            return;
        }
        self.last_autosave = std::time::Instant::now();
        let Some(dir) = crate::settings::config_dir().map(|d| d.join("autosave")) else { return };
        let _ = std::fs::create_dir_all(&dir);
        let stem = self.path.as_ref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| self.project.name.clone());
        let safe: String = stem.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '_' }).collect();
        match self.project.save(&dir.join(format!("{safe} (autosave).ember"))) {
            Ok(()) => {}
            Err(e) => self.status = format!("Autosave failed: {e}"),
        }
    }

    fn recover_autosave(&mut self) {
        let Some(dir) = crate::settings::config_dir().map(|d| d.join("autosave")) else { return };
        if let Some(p) = rfd::FileDialog::new().add_filter("Ember project", &["ember"]).set_directory(&dir).pick_file() {
            match Project::load(&p) {
                Ok(proj) => {
                    // Opened as a new, unsaved project so Save asks where to put it.
                    self.replace_project(proj, None);
                    self.modified = true;
                    self.status = "Recovered from autosave — save it to keep it".into();
                }
                Err(e) => self.status = format!("Could not open autosave: {e}"),
            }
        }
    }

    fn new_project(&mut self) {
        self.replace_project(Project::empty(), None);
        self.status = "New project".into();
    }

    fn open(&mut self) {
        if let Some(p) = rfd::FileDialog::new().add_filter("Ember project", &["ember"]).pick_file() {
            self.open_path(p);
        }
    }

    fn open_path(&mut self, p: PathBuf) {
        match Project::load(&p) {
            Ok(proj) => {
                crate::settings::remember_project(&p);
                self.replace_project(proj, Some(p));
                self.status = "Opened".into();
            }
            Err(e) => self.status = format!("Open failed: {e}"),
        }
    }

    fn save(&mut self, save_as: bool) {
        let path = match (&self.path, save_as) {
            (Some(p), false) => Some(p.clone()),
            _ => rfd::FileDialog::new()
                .add_filter("Ember project", &["ember"])
                .set_file_name(format!("{}.ember", self.project.name))
                .save_file(),
        };
        if let Some(p) = path {
            match self.project.save(&p) {
                Ok(()) => {
                    crate::settings::remember_project(&p);
                    self.status = format!("Saved {}", p.display());
                    self.path = Some(p);
                    self.modified = false;
                }
                Err(e) => self.status = format!("Save failed: {e}"),
            }
        }
    }

    fn export(&mut self) {
        if let Some(p) = rfd::FileDialog::new().add_filter("WAV", &["wav"]).set_file_name(format!("{}.wav", self.project.name)).save_file() {
            let mode = if self.song_mode { PlayMode::Song } else { PlayMode::Pattern(self.current_pattern) };
            match ember_engine::render::render_to_wav(&self.project, mode, 4, &p) {
                Ok(r) => {
                    let (lufs, tp) = ember_dsp::loudness::measure(&r.left, &r.right, r.sample_rate as f32);
                    self.status = format!("Exported {:.1}s to {} · {lufs:.1} LUFS · true peak {tp:.1} dBTP", r.left.len() as f32 / r.sample_rate as f32, p.display());
                }
                Err(e) => self.status = format!("Export failed: {e}"),
            }
        }
    }

    /// Every mixer track to its own WAV in a chosen folder (in the background).
    fn export_stems(&mut self) {
        if self.stems_job.is_some() {
            return;
        }
        let Some(dir) = rfd::FileDialog::new().set_title("Folder for the stems").pick_folder() else { return };
        let dir = dir.join(format!("{} stems", self.project.name));
        let project = self.project.clone();
        let mode = if self.song_mode { PlayMode::Song } else { PlayMode::Pattern(self.current_pattern) };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let msg = (|| -> Result<String, String> {
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let stems = ember_engine::render::render_stems(&project, mode, 4, 2.0, 48000, |d, t| {
                    let _ = tx.send(StemMsg::Progress(d, t));
                });
                for st in &stems {
                    let path = dir.join(ember_engine::render::stem_file_name(st));
                    ember_engine::wav::write_wav(&path, &st.audio.left, &st.audio.right, st.audio.sample_rate)?;
                }
                Ok(format!("Exported {} stems to {} (no master effects; together they make the mix)", stems.len(), dir.display()))
            })();
            let _ = tx.send(StemMsg::Done(msg.unwrap_or_else(|e| format!("Stem export failed: {e}"))));
        });
        self.stems_job = Some(rx);
        self.status = "Exporting stems...".into();
    }

    fn stems_tick(&mut self) {
        let Some(rx) = &self.stems_job else { return };
        while let Ok(m) = rx.try_recv() {
            match m {
                StemMsg::Progress(d, t) => self.status = format!("Exporting stems... track {d} of {t}"),
                StemMsg::Done(msg) => {
                    self.status = msg;
                    self.stems_job = None;
                    return;
                }
            }
        }
    }

    /// After the current pattern changed: in pattern mode, play the new one.
    fn sync_pattern_mode(&mut self) {
        if !self.song_mode {
            self.sync_mode();
        }
    }

    pub fn open_settings(&mut self) {
        self.settings.draft = self.audio_config.clone();
        self.settings.refresh();
        self.settings.open = true;
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let cmd = Modifiers::COMMAND;
        let typing = ctx.egui_wants_keyboard_input();
        if self.pending.is_some() {
            return;
        }
        let (play, undo, redo, save, open) = ctx.input_mut(|i| {
            (
                !typing && i.consume_key(Modifiers::NONE, Key::Space),
                i.consume_shortcut(&KeyboardShortcut::new(cmd, Key::Z)),
                i.consume_shortcut(&KeyboardShortcut::new(cmd | Modifiers::SHIFT, Key::Z)),
                i.consume_shortcut(&KeyboardShortcut::new(cmd, Key::S)),
                i.consume_shortcut(&KeyboardShortcut::new(cmd, Key::O)),
            )
        });
        let dup_clip = matches!(self.selection, Selection::Audio(_)) && !typing && ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(cmd, Key::D)));
        if dup_clip {
            if let Selection::Audio(id) = self.selection {
                if let Some(c) = self.project.audio_clips.iter().find(|c| c.id == id) {
                    let at = c.start + c.len;
                    self.checkpoint();
                    if let Some(new) = self.project.duplicate_audio_clip(id, at) {
                        self.selection = Selection::Audio(new);
                    }
                    self.touch();
                }
            }
        }
        let (save_as, new, export, rec, del) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&KeyboardShortcut::new(cmd | Modifiers::SHIFT, Key::S)),
                i.consume_shortcut(&KeyboardShortcut::new(cmd, Key::N)),
                i.consume_shortcut(&KeyboardShortcut::new(cmd, Key::E)),
                !typing && i.consume_key(Modifiers::NONE, Key::R),
                // Delete only means "remove clip" when an audio clip is selected (the piano roll uses it for notes).
                !typing && matches!(self.selection, Selection::Audio(_)) && (i.consume_key(Modifiers::NONE, Key::Delete) || i.consume_key(Modifiers::NONE, Key::Backspace)),
            )
        });
        // Views, as in other beat-making apps: F5 playlist, F6 rack, F7 piano roll, F8 pitch, F9 mixer.
        let view = ctx.input_mut(|i| {
            [(Key::F5, View::Playlist), (Key::F6, View::Rack), (Key::F7, View::Piano), (Key::F8, View::Pitch), (Key::F9, View::Mixer)]
                .into_iter()
                .find(|(k, _)| i.consume_key(Modifiers::NONE, *k))
                .map(|(_, v)| v)
        });
        if let Some(v) = view {
            self.view = v;
        }
        if save_as {
            self.save(true);
        }
        if new {
            self.request(Pending::New);
        }
        if export {
            self.export();
        }
        if rec {
            let playing = self.is_playing();
            self.midi.armed = !self.midi.armed;
            if self.midi.armed && !playing {
                crate::record::start_recording_transport(self);
            }
        }
        if del {
            if let Selection::Audio(id) = self.selection {
                self.checkpoint();
                self.project.audio_clips.retain(|c| c.id != id);
                self.selection = Selection::Track(0);
                self.touch();
                self.status = "Clip removed (Cmd+Z to undo)".into();
            }
        }
        if play {
            self.toggle_play();
        }
        // Check redo first: Cmd+Shift+Z also matches Cmd+Z in some layouts.
        if redo {
            self.redo();
        } else if undo {
            self.undo();
        }
        if save {
            self.save(false);
        }
        if open {
            self.request(Pending::Open);
        }
    }

    fn transport(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("EMBER").strong().color(theme::ACCENT));
            ui.separator();
            ui.menu_button("File", |ui| {
                if ui.button("New  Cmd+N").clicked() {
                    self.request(Pending::New);
                    ui.close();
                }
                if ui.button("Open…  Cmd+O").clicked() {
                    self.request(Pending::Open);
                    ui.close();
                }
                let recent = crate::settings::recent_projects();
                ui.add_enabled_ui(!recent.is_empty(), |ui| {
                    ui.menu_button("Open recent", |ui| {
                        for (i, p) in recent.iter().enumerate() {
                            let name = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                            if ui.button(name).on_hover_text(p.display().to_string()).clicked() {
                                self.request(Pending::Recent(i));
                                ui.close();
                            }
                        }
                    });
                });
                if ui.button("Save  Cmd+S").clicked() {
                    self.save(false);
                    ui.close();
                }
                if ui.button("Save As…  Cmd+Shift+S").clicked() {
                    self.save(true);
                    ui.close();
                }
                ui.separator();
                if ui.button("Export WAV…  Cmd+E").clicked() {
                    self.export();
                    ui.close();
                }
                let busy = self.stems_job.is_some();
                if ui.add_enabled(!busy, egui::Button::new("Export stems…")).on_hover_text("Each mixer track as its own WAV (24-bit, 48 kHz), without the master effects. For a mix engineer or a remix.").clicked() {
                    self.export_stems();
                    ui.close();
                }
                if ui.button("Audio & MIDI settings…").clicked() {
                    self.open_settings();
                    ui.close();
                }
                if ui.button("Load demo beat").clicked() {
                    self.request(Pending::Demo);
                    ui.close();
                }
                if ui.button("Recover autosave…").on_hover_text("Ember keeps a safety copy of unsaved work every 2 minutes").clicked() {
                    self.recover_autosave();
                    ui.close();
                }
            });
            ui.separator();
            let playing = self.is_playing();
            let play_txt = if playing { "Stop" } else { "Play" };
            if ui.add(egui::Button::new(RichText::new(play_txt).strong()).fill(if playing { theme::ACCENT_DIM } else { theme::SURFACE })).clicked() {
                self.toggle_play();
            }
            let armed = self.midi.armed;
            let rec = egui::Button::new(RichText::new("Rec").strong().color(if armed { theme::TEXT } else { theme::BAD })).fill(if armed { theme::BAD } else { theme::SURFACE });
            if ui.add(rec).on_hover_text("Record from a MIDI keyboard into the current pattern (overdub). Pressing it while stopped also starts playback.").clicked() {
                self.midi.armed = !armed;
                if self.midi.armed && !playing {
                    crate::record::start_recording_transport(self);
                }
            }
            ui.toggle_value(&mut self.midi.quantize, "Q").on_hover_text("Quantize recorded MIDI notes to 1/16");
            ui.toggle_value(&mut self.rec.metronome, "Click").on_hover_text("Metronome");
            ui.toggle_value(&mut self.rec.count_in, "1 bar").on_hover_text("Count-in: one bar of clicks before audio recording starts");
            if ui.selectable_label(!self.song_mode, "Pattern").clicked() {
                self.song_mode = false;
                self.sync_mode();
            }
            if ui.selectable_label(self.song_mode, "Song").clicked() {
                self.song_mode = true;
                self.sync_mode();
            }
            ui.separator();
            ui.label("BPM");
            let mut bpm = self.project.bpm;
            let r = ui.add(egui::DragValue::new(&mut bpm).range(40.0..=300.0).speed(0.5).max_decimals(1));
            if r.drag_started() || r.gained_focus() {
                self.checkpoint();
            }
            if r.changed() {
                self.project.bpm = bpm;
                self.touch();
            }
            ui.label("Swing");
            let mut swing = self.project.swing * 100.0;
            let r = ui.add(egui::DragValue::new(&mut swing).range(0.0..=100.0).speed(0.5).suffix("%").max_decimals(0));
            if r.drag_started() {
                self.checkpoint();
            }
            if r.changed() {
                self.project.swing = swing / 100.0;
                self.touch();
            }
            ui.separator();
            // Pattern selector
            let cur_name = self.project.pattern(self.current_pattern).map(|p| p.name.clone()).unwrap_or_default();
            let mut new_sel = None;
            egui::ComboBox::from_id_salt("pattern_sel").selected_text(cur_name).width(110.0).show_ui(ui, |ui| {
                for p in &self.project.patterns {
                    if ui.selectable_label(p.id == self.current_pattern, &p.name).clicked() {
                        new_sel = Some(p.id);
                    }
                }
            });
            if let Some(id) = new_sel {
                self.current_pattern = id;
                self.sync_pattern_mode();
            }
            if ui.button("+").on_hover_text("New pattern").clicked() {
                self.checkpoint();
                let n = self.project.patterns.len() + 1;
                self.current_pattern = self.project.add_pattern(&format!("Pattern {n}"));
                self.sync_pattern_mode();
            }
            ui.menu_button("...", |ui| {
                let cur = self.current_pattern;
                if let Some(p) = self.project.pattern(cur) {
                    let mut name = p.name.clone();
                    ui.horizontal(|ui| {
                        ui.label("Name");
                        let e = ui.add(egui::TextEdit::singleline(&mut name).desired_width(140.0));
                        if e.gained_focus() {
                            self.checkpoint();
                        }
                        if e.changed() {
                            if let Some(p) = self.project.pattern_mut(cur) {
                                p.name = name;
                            }
                            self.touch();
                        }
                    });
                }
                if ui.button("Duplicate pattern").on_hover_text("A copy with all notes, to make a variation").clicked() {
                    self.checkpoint();
                    if let Some(id) = self.project.duplicate_pattern(cur) {
                        self.current_pattern = id;
                        self.sync_pattern_mode();
                    }
                    ui.close();
                }
                let used = self.project.playlist.iter().filter(|c| c.pattern == cur).count();
                let tip = if used > 0 { format!("Also removes its {used} clip(s) from the playlist (Cmd+Z to undo)") } else { "Cmd+Z to undo".into() };
                let can = self.project.patterns.len() > 1;
                if ui.add_enabled(can, egui::Button::new(RichText::new("Delete pattern").color(theme::BAD))).on_hover_text(tip).clicked() {
                    self.checkpoint();
                    if let Some(next) = self.project.remove_pattern(cur) {
                        self.current_pattern = next;
                        self.sync_pattern_mode();
                        self.status = "Pattern deleted (Cmd+Z to undo)".into();
                    }
                    ui.close();
                }
            });
            if let Some(p) = self.project.pattern(self.current_pattern) {
                let mut steps = p.steps;
                let before = steps;
                egui::ComboBox::from_id_salt("pattern_len").selected_text(format!("{} steps", steps)).width(80.0).show_ui(ui, |ui| {
                    for s in [16u32, 32, 64, 128, 256] {
                        ui.selectable_value(&mut steps, s, format!("{s} steps"));
                    }
                });
                if steps != before {
                    self.checkpoint();
                    if let Some(p) = self.project.pattern_mut(self.current_pattern) {
                        p.steps = steps;
                    }
                }
            }
            ui.separator();
            // Position
            let t = self.position_ticks();
            let bar = (t / BAR_TICKS as f64) as u32 + 1;
            let beat = ((t % BAR_TICKS as f64) / PPQ as f64) as u32 + 1;
            ui.label(RichText::new(format!("{bar:>3}.{beat}")).monospace().color(theme::TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Audio").on_hover_text("Audio & MIDI settings: devices, sample rate, buffer, keyboards").clicked() {
                    self.open_settings();
                }
                let ports = self.midi.hub.connected();
                let col = if self.midi.active() { theme::ACCENT } else if ports.is_empty() { theme::TEXT_DIM.gamma_multiply(0.5) } else { theme::TEXT_DIM };
                let tip = if ports.is_empty() { "No MIDI keyboard connected".to_string() } else { format!("MIDI in: {}\nPlays the selected channel", ports.join(", ")) };
                ui.label(RichText::new("MIDI").small().strong().color(col)).on_hover_text(tip);
                if let Some(a) = &self.audio {
                    let (l, r, _) = a.shared().meter(0);
                    let (dl, dr) = self.meter_disp.first().copied().unwrap_or((l, r));
                    crate::widgets::meter(ui, egui::vec2(40.0, 18.0), dl, dr);
                    let cpu = a.shared().cpu_load.get() * 100.0;
                    let col = if cpu > 70.0 { theme::BAD } else { theme::TEXT_DIM };
                    ui.label(RichText::new(format!("CPU {cpu:>3.0}%")).monospace().color(col));
                    let sh = a.shared();
                    let (m, st, i, tp) = (sh.lufs[0].get(), sh.lufs[1].get(), sh.lufs[2].get(), sh.true_peak.get());
                    let show = |v: f32| if v.is_finite() && v > -70.0 { format!("{v:.1}") } else { "—".into() };
                    let col = if tp > -1.0 && tp.is_finite() { theme::WARN } else { theme::TEXT_DIM };
                    ui.label(RichText::new(format!("{} LUFS", show(st))).monospace().color(col)).on_hover_text(format!(
                        "Loudness of the master (EBU R128)\nMomentary: {} LUFS\nShort-term (3 s): {} LUFS\nIntegrated (since Play): {} LUFS\nTrue peak: {} dBTP\nStreaming services play at about -14 LUFS.",
                        show(m), show(st), show(i), show(tp)
                    ));
                    if let Some(ms) = a.latency_ms() {
                        ui.label(RichText::new(format!("{ms:.1} ms")).color(theme::TEXT_DIM));
                    }
                } else {
                    ui.label(RichText::new("No audio").color(theme::BAD));
                }
            });
        });
    }

    fn tabs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.selectable_label(self.browser.open, "Sounds").on_hover_text("Show / hide the sound browser").clicked() {
                self.browser.open = !self.browser.open;
            }
            ui.separator();
            for (v, name) in [(View::Rack, "Channel Rack"), (View::Piano, "Piano Roll"), (View::Playlist, "Playlist"), (View::Mixer, "Mixer"), (View::Pitch, "Pitch")] {
                if ui.selectable_label(self.view == v, name).clicked() {
                    self.view = v;
                }
            }
        });
    }

    fn update_meters(&mut self) {
        let n = self.project.mixer.len();
        self.meter_disp.resize(n, (0.0, 0.0));
        if let Some(a) = &self.audio {
            for i in 0..n {
                let (l, r, _) = a.shared().take_meter(i);
                let d = &mut self.meter_disp[i];
                d.0 = l.max(d.0 * 0.85);
                d.1 = r.max(d.1 * 0.85);
            }
        }
    }
}

fn name_is_settings(idx: usize, views: &[(View, &str)]) -> bool {
    views.get(idx).is_some_and(|v| v.1 == "settings")
}

impl EmberApp {
    fn screenshot_tick(&mut self, ctx: &egui::Context) {
        let Some((dir, idx, frames)) = self.shot.clone() else { return };
        let views = [(View::Rack, "rack"), (View::Piano, "piano"), (View::Playlist, "playlist"), (View::Mixer, "mixer"), (View::Mixer, "master"), (View::Pitch, "pitch"), (View::Rack, "wave"), (View::Rack, "chop"), (View::Mixer, "glitch"), (View::Mixer, "lofi"), (View::Rack, "save"), (View::Rack, "settings")];
        if name_is_settings(idx, &views) && frames == 0 {
            self.open_settings();
        }
        if idx >= views.len() {
            if frames > 20 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            self.shot = Some((dir, idx, frames + 1));
            return;
        }
        let (view, name) = views[idx];
        self.view = view;
        self.pending = if name == "save" { Some(Pending::New) } else { None };
        if name == "chop" {
            if let Some(c) = self.project.channels.iter().find(|c| matches!(c.instrument, ember_engine::project::Instrument::Chop(_))) {
                self.selection = Selection::Channel(c.id);
            }
        }
        if name == "wave" {
            if let Some(c) = self.project.channels.iter().find(|c| matches!(c.instrument, ember_engine::project::Instrument::Wave(_))) {
                self.selection = Selection::Channel(c.id);
            }
        }
        match view {
            View::Piano => {
                if let Some(c) = self.project.channels.iter().find(|c| c.name == "808") {
                    self.selection = Selection::Channel(c.id);
                    self.current_pattern = self.project.patterns.iter().find(|p| p.name == "808").map(|p| p.id).unwrap_or(self.current_pattern);
                    // Show what a selection looks like.
                    self.piano.sel_owner = (self.current_pattern, c.id);
                    self.piano.selected = vec![1, 2, 3];
                    // Show what a selection looks like.
                    self.piano.sel_owner = (self.current_pattern, c.id);
                    self.piano.selected = vec![1, 2, 3];
                }
            }
            View::Playlist => {
                if let Some(c) = self.project.audio_clips.iter().find(|c| c.warp.on) {
                    self.selection = Selection::Audio(c.id);
                }
            }
            View::Pitch => {
                if let Some(c) = self.project.audio_clips.iter().find(|c| !c.pitch_notes.is_empty()).or(self.project.audio_clips.first()) {
                    self.selection = Selection::Audio(c.id);
                }
            }
            View::Mixer if name == "master" => self.selection = Selection::Track(0),
            View::Mixer if name == "glitch" || name == "lofi" => {
                use ember_dsp::effects::EffectKind;
                let kind = if name == "glitch" { EffectKind::Glitch } else { EffectKind::LoFi };
                if let Some(t) = self.project.mixer.iter().position(|t| t.effects.iter().any(|f| f.params.kind() == kind)) {
                    self.selection = Selection::Track(t);
                }
            }
            View::Mixer => {
                use ember_dsp::effects::EffectKind;
                let first_eq = self.project.mixer.iter().position(|t| t.effects.first().is_some_and(|f| f.params.kind() == EffectKind::EmberEq));
                let tuned = self.project.mixer.iter().position(|t| t.effects.iter().any(|f| f.params.kind() == EffectKind::Tune));
                self.selection = Selection::Track(first_eq.or(tuned).unwrap_or(4));
                if first_eq.is_some() && frames == 0 {
                    // Feed the analyzer without making a sound: mute the master now
                    // (its fade-out finishes within one audio block)…
                    self.project.mixer[0].mute = true;
                    if let Some(a) = &mut self.audio {
                        a.send_project(self.project.clone());
                    }
                }
                if first_eq.is_some() && frames == 3 {
                    // …and only then start playback.
                    self.song_mode = false;
                    self.current_pattern = self.project.patterns.iter().find(|p| p.name == "808").map(|p| p.id).unwrap_or(self.current_pattern);
                    self.sync_mode();
                    self.send(Command::Play);
                }
            }
            _ => {}
        }
        // The pitch editor analyses in the background: give it time.
        let at = if view == View::Pitch { 150 } else { 15 };
        if frames == at {
            let path = dir.join(format!("{name}.ppm"));
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                let mut out = format!("P6\n{} {}\n255\n", img.size[0], img.size[1]).into_bytes();
                for p in &img.pixels {
                    out.extend_from_slice(&[p.r(), p.g(), p.b()]);
                }
                let _ = std::fs::write(&path, out);
            })));
        }
        if frames >= at + 10 {
            self.shot = Some((dir, idx + 1, 0));
        } else {
            self.shot = Some((dir, idx, frames + 1));
        }
        ctx.request_repaint();
    }
}

impl eframe::App for EmberApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.shortcuts(&ctx);
        self.update_meters();
        self.release_previews();
        crate::settings::watch_device(self);
        crate::record::tick(self);
        crate::record::audio_tick(self);
        crate::playlist::handle_drops(self, &ctx);
        crate::pitch::tick(self);
        self.stems_tick();
        crate::settings::window(self, &ctx);
        self.save_changes_dialog(&ctx);
        self.autosave();

        egui::Panel::top("transport").show(ui, |ui| {
            ui.add_space(4.0);
            self.transport(ui);
            ui.add_space(2.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                let title = self.path.as_ref().and_then(|p| p.file_name()).map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| self.project.name.clone());
                ui.label(RichText::new(format!("{}{}", title, if self.modified { " (unsaved)" } else { "" })).color(theme::TEXT_DIM));
                ui.separator();
                if let Some(e) = &self.audio_error {
                    ui.label(RichText::new(format!("Audio error: {e}")).color(theme::BAD));
                } else {
                    ui.label(RichText::new(&self.status).color(theme::TEXT_DIM));
                }
            });
        });
        egui::Panel::right("inspector").resizable(true).default_size(300.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| crate::inspector::show(self, ui));
        });
        if self.browser.open {
            egui::Panel::left("browser").resizable(true).default_size(230.0).show(ui, |ui| crate::browser::show(self, ui));
        }
        egui::CentralPanel::default_margins().show(ui, |ui| {
            self.tabs(ui);
            ui.separator();
            match self.view {
                View::Rack => crate::rack::show(self, ui),
                View::Piano => crate::piano::show(self, ui),
                View::Playlist => crate::playlist::show(self, ui),
                View::Mixer => crate::mixer::show(self, ui),
                View::Pitch => crate::pitch::show(self, ui),
            }
        });

        if self.dirty {
            self.dirty = false;
            if let Some(a) = &mut self.audio {
                if !a.send_project(self.project.clone()) {
                    self.dirty = true; // queue full: retry next frame
                }
            }
        }
        if let Some(a) = &mut self.audio {
            a.collect_garbage();
        }
        self.screenshot_tick(&ctx);
        // Keep meters/playhead moving.
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
}
