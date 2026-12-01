//! Persistent app settings and the Audio Settings window.

use std::path::PathBuf;

use eframe::egui::{self, RichText};
use ember_engine::audio::{self, AudioConfig, AudioHandle, Command, DeviceInfo};

use crate::app::EmberApp;
use crate::theme;

const BUFFERS: [u32; 7] = [32, 64, 128, 256, 512, 1024, 2048];

/// Per-OS config directory without extra dependencies.
pub fn config_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support/Ember"))
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Ember"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|c| c.join("ember"))
    }
}

pub fn load_audio_config() -> AudioConfig {
    config_dir()
        .and_then(|d| std::fs::read_to_string(d.join("audio.json")).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_audio_config(cfg: &AudioConfig) -> Result<(), String> {
    let dir = config_dir().ok_or("no config directory")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let s = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("audio.json"), s).map_err(|e| e.to_string())
}

/// Recently opened / saved projects, newest first (existing files only).
pub fn recent_projects() -> Vec<PathBuf> {
    config_dir()
        .and_then(|d| std::fs::read_to_string(d.join("recent.json")).ok())
        .and_then(|s| serde_json::from_str::<Vec<PathBuf>>(&s).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.exists())
        .collect()
}

pub fn remember_project(path: &std::path::Path) {
    let Some(dir) = config_dir() else { return };
    let mut list = recent_projects();
    list.retain(|p| p != path);
    list.insert(0, path.to_path_buf());
    list.truncate(10);
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(s) = serde_json::to_string_pretty(&list) {
        let _ = std::fs::write(dir.join("recent.json"), s);
    }
}

#[derive(Default)]
pub struct SettingsState {
    pub open: bool,
    pub draft: AudioConfig,
    pub outputs: Vec<DeviceInfo>,
    pub inputs: Vec<DeviceInfo>,
    /// Last automatic reconnect attempt.
    pub last_retry: Option<std::time::Instant>,
}

impl SettingsState {
    pub fn refresh(&mut self) {
        self.outputs = audio::list_outputs();
        self.inputs = audio::list_inputs();
    }
}

/// (Re)start the audio engine with `cfg`; keeps the current project.
pub fn restart_audio(app: &mut EmberApp, cfg: &AudioConfig) {
    app.audio = None; // stop the old stream first, so the device is free
    let mut p = app.project.clone();
    p.resolve_samples();
    match AudioHandle::start_with(p, cfg) {
        Ok(a) => {
            app.status = if a.fell_back {
                format!("Selected device not found — using {}", a.device_name)
            } else {
                format!("Audio: {} @ {} Hz", a.device_name, a.sample_rate)
            };
            app.audio = Some(a);
            app.audio_error = None;
            app.sync_mode();
        }
        Err(e) => {
            app.audio_error = Some(e);
        }
    }
}

/// Called every frame: if the device was unplugged, retry on the default device every 2 s.
pub fn watch_device(app: &mut EmberApp) {
    let lost = app.audio.as_ref().is_some_and(|a| a.shared().device_lost.load(std::sync::atomic::Ordering::Relaxed));
    let missing = app.audio.is_none();
    if !(lost || missing) {
        return;
    }
    let due = app.settings.last_retry.is_none_or(|t| t.elapsed().as_secs_f32() > 2.0);
    if !due {
        return;
    }
    app.settings.last_retry = Some(std::time::Instant::now());
    let cfg = app.audio_config.clone();
    restart_audio(app, &cfg);
    if lost && app.audio.is_some() {
        app.status = format!("Audio device was disconnected — reconnected. {}", app.status);
    }
}

fn device_combo(ui: &mut egui::Ui, id: &str, list: &[DeviceInfo], value: &mut Option<String>) {
    let label = |v: &Option<String>| match v {
        None => "System default".to_string(),
        Some(id) => list.iter().find(|d| &d.id == id).map(|d| d.name.clone()).unwrap_or_else(|| "(not connected)".into()),
    };
    egui::ComboBox::from_id_salt(id).selected_text(label(value)).width(280.0).show_ui(ui, |ui| {
        ui.selectable_value(value, None, "System default");
        for d in list {
            let name = if d.is_default { format!("{} (default)", d.name) } else { d.name.clone() };
            ui.selectable_value(value, Some(d.id.clone()), format!("{name} · {} ch", d.channels));
        }
    });
}

pub fn window(app: &mut EmberApp, ctx: &egui::Context) {
    if !app.settings.open {
        return;
    }
    let mut open = true;
    let mut apply = false;
    let mut midi_toggle: Option<(String, bool)> = None;
    egui::Window::new("Audio & MIDI Settings").open(&mut open).resizable(false).collapsible(false).show(ctx, |ui| {
        let st = &mut app.settings;
        egui::Grid::new("audio_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Output");
            device_combo(ui, "out_dev", &st.outputs, &mut st.draft.output_device);
            ui.end_row();
            ui.label("Input");
            device_combo(ui, "in_dev", &st.inputs, &mut st.draft.input_device);
            ui.end_row();

            // Sample rates supported by the chosen output (or common ones).
            let rates: Vec<u32> = st
                .draft
                .output_device
                .as_ref()
                .and_then(|id| st.outputs.iter().find(|d| &d.id == id))
                .or_else(|| st.outputs.iter().find(|d| d.is_default))
                .map(|d| d.sample_rates.clone())
                .filter(|r| !r.is_empty())
                .unwrap_or_else(|| vec![44100, 48000, 96000]);
            ui.label("Sample rate");
            let txt = st.draft.sample_rate.map(|r| format!("{r} Hz")).unwrap_or_else(|| "Device default".into());
            egui::ComboBox::from_id_salt("rate").selected_text(txt).show_ui(ui, |ui| {
                ui.selectable_value(&mut st.draft.sample_rate, None, "Device default");
                for r in rates {
                    ui.selectable_value(&mut st.draft.sample_rate, Some(r), format!("{r} Hz"));
                }
            });
            ui.end_row();

            ui.label("Buffer size");
            let rate = st.draft.sample_rate.unwrap_or(48000) as f32;
            let txt = st.draft.buffer_size.map(|b| format!("{b} samples ({:.1} ms)", b as f32 * 1000.0 / rate)).unwrap_or_else(|| "256 samples (auto)".into());
            egui::ComboBox::from_id_salt("buf").selected_text(txt).show_ui(ui, |ui| {
                ui.selectable_value(&mut st.draft.buffer_size, None, "256 samples (auto)");
                for b in BUFFERS {
                    ui.selectable_value(&mut st.draft.buffer_size, Some(b), format!("{b} samples ({:.1} ms)", b as f32 * 1000.0 / rate));
                }
            });
            ui.end_row();
        });
        ui.label(RichText::new("Smaller buffer = lower latency but more CPU. If you hear crackles, increase it.").small().color(theme::TEXT_DIM));
        ui.separator();
        ui.label(RichText::new("MIDI inputs").strong());
        if app.midi.ports.is_empty() {
            ui.label(RichText::new("No MIDI keyboards or controllers found. Plug one in — it is picked up automatically.").color(theme::TEXT_DIM));
        }
        let connected = app.midi.hub.connected();
        for port in app.midi.ports.clone() {
            let mut on = !app.audio_config.midi_disabled.contains(&port);
            ui.horizontal(|ui| {
                if ui.checkbox(&mut on, &port).changed() {
                    midi_toggle = Some((port.clone(), on));
                }
                if on && !connected.contains(&port) {
                    ui.label(RichText::new("not connected").small().color(theme::WARN));
                }
            });
        }
        if let Some(e) = &app.midi.hub.error {
            ui.label(RichText::new(format!("MIDI error: {e}")).small().color(theme::BAD));
        }
        ui.label(RichText::new("Keyboards play the selected channel. Sustain pedal supported.").small().color(theme::TEXT_DIM));
        ui.separator();
        if let Some(a) = &app.audio {
            let lat = a.latency_ms().map(|m| format!(" · {m:.1} ms")).unwrap_or_default();
            ui.label(RichText::new(format!("Running: {} · {} Hz{lat}", a.device_name, a.sample_rate)).color(theme::GOOD));
        } else if let Some(e) = &app.audio_error {
            ui.label(RichText::new(format!("Audio error: {e}")).color(theme::BAD));
        }
        ui.horizontal(|ui| {
            if ui.button("Refresh devices").clicked() {
                app.settings.refresh();
                app.midi.rescan_now();
            }
            if ui.button("Test tone").clicked() {
                app.send(Command::TestTone);
            }
            if ui.add(egui::Button::new(RichText::new("Apply").strong()).fill(theme::ACCENT_DIM)).clicked() {
                apply = true;
            }
        });
    });
    if let Some((port, on)) = midi_toggle {
        // MIDI choices apply at once, independent of the audio draft.
        for cfg in [&mut app.audio_config, &mut app.settings.draft] {
            cfg.midi_disabled.retain(|p| p != &port);
            if !on {
                cfg.midi_disabled.push(port.clone());
            }
        }
        app.midi.rescan_now();
        if let Err(e) = save_audio_config(&app.audio_config) {
            app.status = format!("Settings not saved: {e}");
        }
    }
    if apply {
        let cfg = app.settings.draft.clone();
        restart_audio(app, &cfg);
        if let Err(e) = save_audio_config(&cfg) {
            app.status = format!("{} (settings not saved: {e})", app.status);
        }
        app.audio_config = cfg;
    }
    if !open {
        app.settings.open = false;
    }
}
