//! NOTE: on macOS this leaves each device at the last tested rate; run `--example set_rate -- 48000` afterwards.
//! Lists audio devices and opens every output at each supported common rate
//! and a few buffer sizes, silently. Verifies device-agnostic startup.
use ember_engine::audio::{list_inputs, list_outputs, AudioConfig, AudioHandle};
use ember_engine::project::Project;

fn main() {
    println!("OUTPUTS");
    let outs = list_outputs();
    for d in &outs {
        println!("  {}{} ch={} rates={:?} buffers={:?}", d.name, if d.is_default { " [default]" } else { "" }, d.channels, d.sample_rates, d.buffer_range);
    }
    println!("INPUTS");
    for d in list_inputs() {
        println!("  {}{} ch={} rates={:?}", d.name, if d.is_default { " [default]" } else { "" }, d.channels, d.sample_rates);
    }
    let mut ok = 0;
    let mut fail = 0;
    for d in &outs {
        for &rate in &d.sample_rates {
            for buf in [64u32, 256, 1024] {
                let cfg = AudioConfig { output_device: Some(d.id.clone()), sample_rate: Some(rate), buffer_size: Some(buf), ..Default::default() };
                match AudioHandle::start_with(Project::empty(), &cfg) {
                    Ok(a) => {
                        std::thread::sleep(std::time::Duration::from_millis(150));
                        let cb = a.shared().callbacks.load(std::sync::atomic::Ordering::Relaxed);
                        let good = a.sample_rate == rate && cb > 0 && !a.fell_back;
                        if good { ok += 1 } else { fail += 1 }
                        println!("  {} @{rate} buf {buf}: got {} Hz, buffer {:?}, callbacks {cb} {}", d.name, a.sample_rate, a.buffer_size, if good { "OK" } else { "MISMATCH" });
                    }
                    Err(e) => {
                        fail += 1;
                        println!("  {} @{rate} buf {buf}: ERROR {e}", d.name);
                    }
                }
            }
        }
    }
    // Missing device -> falls back to default.
    let cfg = AudioConfig { output_device: Some("coreaudio:does-not-exist".into()), ..Default::default() };
    let fb = AudioHandle::start_with(Project::empty(), &cfg).map(|a| a.fell_back).unwrap_or(false);
    println!("fallback on missing device: {}", if fb { "OK" } else { "FAILED" });
    println!("summary: {ok} ok, {fail} failed");
}
