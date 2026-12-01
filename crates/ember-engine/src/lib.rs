//! Ember engine: project model, sequencer, mixer, offline render, realtime audio.

pub mod audio;
pub mod demo;
pub mod edit;
pub mod engine;
pub mod mastering;
pub mod midi;
pub mod presets;
pub mod project;
pub mod render;
pub mod take;
pub mod midifile;
pub mod wav;

pub use engine::{Engine, PlayMode, TrackMeter, Update};
pub use project::Project;
