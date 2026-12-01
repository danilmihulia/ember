//! Ember DSP — instruments and effects.
//!
//! Rules: no heap allocation, locks or I/O inside `process` / `note_on` paths.
//! Buffers are allocated in constructors only.

pub mod effects;
pub mod env;
pub mod fft;
pub mod filter;
pub mod instruments;
pub mod kit;
pub mod loudness;
pub mod osc;
pub mod pitch;
pub mod pitch_edit;
pub mod sample;
pub mod util;
pub mod warp;
