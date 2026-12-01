//! Offline tooling shared by Seventy3 products and the `s73` command-line
//! tool: WAV I/O, the recording writer, recording metadata and the library,
//! and (in later phases) datasets, metrics and optimisation.

pub mod recording;
pub mod segments;
pub mod time;
pub mod wav;
pub mod writer;
