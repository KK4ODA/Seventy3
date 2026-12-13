//! Live audio I/O for Seventy3 products: the receive audio from a sound card,
//! through the shared DSP chain (`s73-dsp`), to the speakers, with the
//! recorder and file playback (`pipeline`).

pub mod engine;
pub mod pipeline;
pub mod route;
pub mod tx;

pub use engine::{AudioEngine, AudioSettings, AudioStatus, DeviceInfo, DeviceList, NO_INPUT, RecordingSettings};
pub use pipeline::{MonitorTap, PlayRequest, PlayStatus, PrerollRequest, RecResult, RecStatus, RecordRequest};
pub use tx::{TxAudioSettings, TxEngine, TxStatus, TxTap};
