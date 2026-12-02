//! Ember — a fast, light DAW for beatmakers.
//!
//! CLI:
//!   ember                              open the app
//!   ember <project.ember>              open a project
//!   ember --render-demo <out.wav>      render the built-in demo beat
//!   ember --render <in.ember> <out.wav>  render a project's song to WAV

mod app;
mod browser;
mod chop_editor;
mod eq_editor;
mod glitch_editor;
mod inspector;
mod mixer;
mod piano;
mod pitch;
mod playlist;
mod rack;
mod record;
mod settings;
mod theme;
mod wave_editor;
mod widgets;

use ember_engine::project::Project;
use ember_engine::render::render_to_wav;
use ember_engine::PlayMode;

fn render_cli(project: &Project, out: &str) -> i32 {
    match render_to_wav(project, PlayMode::Song, 1, std::path::Path::new(out)) {
        Ok(r) => {
            println!("rendered {:.1}s to {out}", r.left.len() as f32 / r.sample_rate as f32);
            0
        }
        Err(e) => {
            eprintln!("render failed: {e}");
            1
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--render-demo") => {
            let out = args.get(1).cloned().unwrap_or_else(|| "ember-demo.wav".into());
            std::process::exit(render_cli(&ember_engine::demo::trap_demo(), &out));
        }
        Some("--render") => {
            let (Some(input), Some(out)) = (args.get(1), args.get(2)) else {
                eprintln!("usage: ember --render <in.ember> <out.wav>");
                std::process::exit(2);
            };
            match Project::load(std::path::Path::new(input)) {
                Ok(p) => std::process::exit(render_cli(&p, out)),
                Err(e) => {
                    eprintln!("cannot open {input}: {e}");
                    std::process::exit(1);
                }
            }
        }
        Some("--help") | Some("-h") => {
            println!("ember [project.ember] | --render-demo <out.wav> | --render <in.ember> <out.wav>");
            return;
        }
        _ => {}
    }
    let open_path = args.first().map(std::path::PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Ember")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 560.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Ember",
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(app::EmberApp::new(open_path)))
        }),
    );
    if let Err(e) = result {
        eprintln!("Ember failed to start: {e}");
        std::process::exit(1);
    }
}
