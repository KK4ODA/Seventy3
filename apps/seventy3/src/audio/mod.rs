//! Receive audio: the TS-480's audio from a sound card (e.g. a DigiRig's USB
//! audio) through Thetis-style noise reduction to the PC's speakers. The DSP
//! lives in `s73-dsp` and the sound-card engine in `s73-audio`, shared with
//! Seventy3 Lite and the `s73` tool; this module keeps the app's paths.

pub use s73_audio::engine;
pub use s73_dsp::{blocks, chain, emnr, lms, nr3, nr4, test_signals};

pub use chain::{DspSettings, Nr2Settings, NrMode};
pub use engine::{AudioEngine, AudioSettings, AudioStatus, DeviceInfo, DeviceList};
pub use nr4::Nr4Config;
