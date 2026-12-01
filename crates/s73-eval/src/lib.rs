//! Offline tooling shared by Seventy3 products and the `s73` command-line
//! tool: WAV I/O, the recording writer, recording metadata and the library,
//! datasets and mixtures, metrics, evaluation, objectives, the optimiser
//! and reports.

pub mod dataset;
pub mod evaluate;
pub mod metrics;
pub mod mix;
pub mod objective;
pub mod optimise;
pub mod package;
pub mod profile_store;
pub mod recording;
pub mod report;
pub mod segments;
pub mod time;
pub mod wav;
pub mod writer;
