//! End-to-end MIDI check without hardware: creates a virtual keyboard port
//! (macOS / Linux), lets `MidiHub` discover it, plays notes, verifies arrival.
//! Run: cargo run -p ember-engine --example midi_smoke

#[cfg(unix)]
fn main() {
    use ember_engine::midi::{list_ports, MidiHub, MidiMsg};
    use midir::os::unix::VirtualOutput;
    use std::time::Duration;

    let out = midir::MidiOutput::new("Ember smoke").expect("midi out");
    let mut keys = out.create_virtual("Ember Test Keys").expect("virtual port");
    std::thread::sleep(Duration::from_millis(300));
    let ports = list_ports();
    println!("ports: {ports:?}");
    assert!(ports.iter().any(|p| p.contains("Ember Test Keys")), "virtual port not visible");

    let (tx, mut rx) = rtrb::RingBuffer::<MidiMsg>::new(64);
    let mut hub = MidiHub::new();
    hub.set_sink(Some(tx));
    hub.sync(&[]);
    println!("connected: {:?}", hub.connected());
    std::thread::sleep(Duration::from_millis(200));

    let t0 = std::time::Instant::now();
    keys.send(&[0x90, 60, 100]).unwrap();
    keys.send(&[0xB0, 64, 127]).unwrap();
    keys.send(&[0x80, 60, 0]).unwrap();
    keys.send(&[0xF8]).unwrap(); // clock: ignored
    let mut got = vec![];
    while got.len() < 3 && t0.elapsed() < Duration::from_secs(2) {
        while let Ok(m) = rx.pop() {
            got.push(m);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    println!("received {got:?} in {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);
    assert_eq!(got, vec![MidiMsg::NoteOn { key: 60, vel: 100.0 / 127.0 }, MidiMsg::Sustain(true), MidiMsg::NoteOff { key: 60 }]);

    // Disabling the port disconnects it.
    let name = hub.connected().into_iter().find(|p| p.contains("Ember Test Keys")).unwrap();
    hub.sync(&[name]);
    assert!(!hub.connected().iter().any(|p| p.contains("Ember Test Keys")));
    // Unplug: the port disappears, the hub forgets it on the next sync.
    hub.sync(&[]);
    drop(keys);
    std::thread::sleep(Duration::from_millis(300));
    hub.sync(&[]);
    assert!(!hub.connected().iter().any(|p| p.contains("Ember Test Keys")));
    println!("OK: discover, receive, disable, unplug");

    // Full chain through a real (muted) audio stream: keyboard -> audio thread -> UI.
    let mut project = ember_engine::demo::trap_demo();
    project.mixer[0].mute = true;
    let chan = project.channels[0].id;
    let mut audio = ember_engine::audio::AudioHandle::start(project).expect("audio");
    let keys = midir::MidiOutput::new("Ember smoke 2").unwrap();
    let mut keys = keys.create_virtual("Ember Test Keys 2").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let mut hub = MidiHub::new();
    hub.set_sink(audio.take_midi_input());
    hub.sync(&[]);
    std::thread::sleep(Duration::from_millis(200));
    audio.shared().midi_target.store(chan, std::sync::atomic::Ordering::Relaxed);
    keys.send(&[0x90, 64, 90]).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    keys.send(&[0x80, 64, 0]).unwrap();
    let mut played = vec![];
    let t0 = std::time::Instant::now();
    while played.len() < 2 && t0.elapsed() < Duration::from_secs(2) {
        audio.poll_played(&mut played);
        std::thread::sleep(Duration::from_millis(2));
    }
    println!("played: {played:?}");
    assert_eq!(played.len(), 2);
    assert!(played[0].on && !played[1].on && played[0].channel == chan && played[0].key == 64);
    println!("OK: full chain keyboard -> audio thread -> recorder feed");
}

#[cfg(not(unix))]
fn main() {
    println!("virtual MIDI ports are not available on this OS; skipped");
}
