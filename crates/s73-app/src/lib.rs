//! Plumbing shared by Seventy3 and Seventy3 Lite: signed self-updates and
//! logging.

pub mod logging;
pub mod update;

/// Wakes the UI when a background thread has news.
pub type Notify = std::sync::Arc<dyn Fn() + Send + Sync>;
