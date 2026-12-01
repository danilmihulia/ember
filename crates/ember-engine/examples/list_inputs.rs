//! List audio input devices (does not open them).
fn main() {
    for d in ember_engine::audio::list_inputs() {
        println!("{} | {} ch | rates {:?}{}", d.name, d.channels, d.sample_rates, if d.is_default { " (default)" } else { "" });
    }
}
