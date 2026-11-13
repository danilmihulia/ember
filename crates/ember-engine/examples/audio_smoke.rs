//! Opens the audio device for 1 second WITHOUT playing anything (silence),
//! and reports latency / callback count / CPU load. Proves the realtime path works.
use ember_engine::audio::AudioHandle;
use ember_engine::demo::trap_demo;

fn main() {
    let mut p = trap_demo();
    p.resolve_samples();
    let mut a = match AudioHandle::start(p.clone()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("audio failed: {e}");
            std::process::exit(1);
        }
    };
    // Exercise the project-swap path while running (still silent: transport stopped).
    for _ in 0..10 {
        let mut q = p.clone();
        q.add_effect(1, ember_dsp::effects::EffectKind::Reverb);
        q.add_channel("x", ember_engine::project::Instrument::drum("rim"), 2);
        q.resolve_samples();
        a.send_project(q);
        std::thread::sleep(std::time::Duration::from_millis(100));
        a.collect_garbage();
    }
    let s = a.shared();
    println!(
        "device={} sr={} buffer={:?} latency={:?}ms callbacks={} errors={} cpu_load={:.3}",
        a.device_name, a.sample_rate, a.buffer_size, a.latency_ms(),
        s.callbacks.load(std::sync::atomic::Ordering::Relaxed),
        s.stream_errors.load(std::sync::atomic::Ordering::Relaxed),
        s.cpu_load.get()
    );
}
