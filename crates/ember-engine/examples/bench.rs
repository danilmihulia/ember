//! How much of real time the engine needs for the demo projects (single core).
use ember_engine::render::render;
use ember_engine::PlayMode;

fn main() {
    let dir = std::env::args().nth(1);
    let mut projects = vec![("trap demo", ember_engine::demo::trap_demo())];
    if let Some(d) = dir {
        let mut p = ember_engine::project::Project::load(&std::path::Path::new(&d).join("audio_demo.ember")).unwrap();
        p.resolve_samples();
        projects.push(("audio demo (all v0.2 features)", p));
    }
    for (name, p) in projects {
        let t = std::time::Instant::now();
        let r = render(&p, PlayMode::Song, 1, 0.0, 48000);
        let secs = r.left.len() as f64 / 48000.0;
        let took = t.elapsed().as_secs_f64();
        println!("{name}: {secs:.1} s of audio in {took:.2} s = {:.1}% of one core", took / secs * 100.0);
    }
}
