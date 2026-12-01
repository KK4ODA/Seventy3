//! Live audio I/O for Seventy3 products: the receive audio from a sound card,
//! through the shared DSP chain (`s73-dsp`), to the speakers.

pub mod engine;

pub use engine::{AudioEngine, AudioSettings, AudioStatus, DeviceInfo, DeviceList};
