//! Seventy3's receive DSP, shared by Seventy3, Seventy3 Lite and the `s73`
//! command-line tool: one engine for live listening and offline evaluation
//! (docs/adr/0005).
//!
//! The chain runs at 48 kHz in 480-sample blocks:
//!
//! ```text
//! noise blanker -> band-pass -> auto-notch -> NR1/NR2/NR3/NR4 -> AGC
//! ```

pub mod blocks;
pub mod chain;
pub mod emnr;
#[cfg(test)]
mod fidelity;
pub mod lms;
pub mod nr3;
pub mod nr4;
pub mod params;
pub mod profile;
#[cfg(test)]
mod rig_agc_sim;
pub mod rng;
pub mod test_signals;
pub mod txchain;

pub use chain::{BLOCK, Chain, DspSettings, Nr2Settings, NrMode, RATE};
pub use nr4::Nr4Config;
