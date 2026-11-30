//! Receive audio: the TS-480's audio from a sound card (e.g. a DigiRig's USB
//! audio) through Thetis-style noise reduction to the PC's speakers.

pub mod blocks;
pub mod chain;
pub mod emnr;
pub mod engine;
#[cfg(test)]
mod fidelity;
pub mod lms;
pub mod nr3;
pub mod nr4;
#[cfg(test)]
mod rig_agc_sim;
#[cfg(test)]
pub mod test_signals;

pub use chain::{DspSettings, Nr2Settings, NrMode};
pub use engine::{AudioEngine, AudioSettings, AudioStatus, DeviceInfo, DeviceList};
pub use nr4::Nr4Config;
