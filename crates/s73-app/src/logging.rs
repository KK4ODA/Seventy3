//! A small logger: everything goes to a log file (the Windows builds have no
//! console) and to stderr.
//!
//! The level comes from `SEVENTY3_LOG` (error, warn, info, debug, trace);
//! the default is info. `trace` logs every CAT command and answer. Messages
//! from Seventy3's own crates are kept; other libraries' only from warnings
//! up.

use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use log::{Level, LevelFilter, Log, Metadata, Record};

struct Logger {
    level: LevelFilter,
    file: Option<Mutex<File>>,
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        let ours = metadata.target().starts_with("seventy3") || metadata.target().starts_with("s73");
        metadata.level() <= self.level && (ours || metadata.level() <= Level::Warn)
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        let day = secs % 86_400.0;
        let line = format!(
            "{:02}:{:02}:{:06.3}Z {:<5} {}: {}\n",
            (day / 3600.0) as u32,
            ((day % 3600.0) / 60.0) as u32,
            day % 60.0,
            record.level(),
            record.target(),
            record.args()
        );
        eprint!("{line}");
        if let Some(file) = &self.file
            && let Ok(mut f) = file.lock()
        {
            let _ = f.write_all(line.as_bytes());
        }
    }

    fn flush(&self) {
        if let Some(file) = &self.file
            && let Ok(mut f) = file.lock()
        {
            let _ = f.flush();
        }
    }
}

/// Starts logging to `path` (keeping the previous log as `.log.old`) and
/// stderr.
pub fn init(path: Option<PathBuf>) {
    let level = std::env::var("SEVENTY3_LOG").ok().and_then(|v| v.parse().ok()).unwrap_or(LevelFilter::Info);
    let file = path.and_then(|path| {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).ok()?;
        }
        // Keep one previous log for "what happened last time?".
        let _ = std::fs::rename(&path, path.with_extension("log.old"));
        File::create(&path).ok().map(Mutex::new)
    });
    if log::set_boxed_logger(Box::new(Logger { level, file })).is_ok() {
        log::set_max_level(level);
        log_panics();
    }
}

/// Writes panics to the log as well: on Windows the apps have no console,
/// so the standard message to stderr goes nowhere.
fn log_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let at = info.location().map(|l| format!(" at {}:{}", l.file(), l.line())).unwrap_or_default();
        log::error!("thread '{name}' panicked{at}: {msg}");
        log::logger().flush();
        default(info);
    }));
}

#[cfg(test)]
mod tests {
    #[test]
    fn panics_reach_the_log_file() {
        let dir = std::env::temp_dir().join("s73-logging-test");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("test.log");
        super::init(Some(path.clone()));
        let r = std::thread::Builder::new()
            .name("doomed".into())
            .spawn(|| panic!("the smoke test should see this"))
            .unwrap()
            .join();
        assert!(r.is_err());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("thread 'doomed' panicked at") && text.contains("the smoke test should see this"),
            "{text}"
        );
    }
}
