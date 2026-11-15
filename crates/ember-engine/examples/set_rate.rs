//! Opens the default output at a given rate (macOS keeps it as the device's nominal rate).
//! `cargo run -p ember-engine --example set_rate -- 48000`
fn main() {
    let rate: u32 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(48000);
    let cfg = ember_engine::audio::AudioConfig { sample_rate: Some(rate), ..Default::default() };
    let a = ember_engine::audio::AudioHandle::start_with(ember_engine::project::Project::empty(), &cfg).expect("audio");
    std::thread::sleep(std::time::Duration::from_millis(200));
    println!("{} now at {} Hz", a.device_name, a.sample_rate);
}
