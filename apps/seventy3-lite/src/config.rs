//! Seventy3 Lite's settings, saved as JSON in the system's config folder
//! (recordings and profiles are shared with Seventy3 in Documents/Seventy3).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use s73_audio::AudioSettings;

use crate::cat::{CatSettings, PttSettings};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub audio: AudioSettings,
    /// Play this WAV file through the noise reduction instead of the sound
    /// card's input.
    pub use_file: bool,
    pub file: String,
    pub cat: CatSettings,
    /// Transmit: how Lite keys the radio (off unless turned on).
    pub ptt: PttSettings,
    /// The headset microphone, VOX and the voice keyer.
    pub voice: s73_ui::voice::VoiceSettings,
    /// The live spectrum shows the output (else the input).
    pub spectrum_output: bool,
    pub check_updates: bool,
    pub welcomed: bool,
}

impl Default for Settings {
    fn default() -> Self {
        // Lite exists to play the radio's audio: on from the start.
        let audio = AudioSettings { enabled: true, ..AudioSettings::default() };
        Settings {
            audio,
            use_file: false,
            file: String::new(),
            cat: CatSettings::default(),
            ptt: PttSettings::default(),
            voice: s73_ui::voice::VoiceSettings::default(),
            spectrum_output: true,
            check_updates: true,
            welcomed: false,
        }
    }
}

pub fn project_dirs() -> Option<directories::ProjectDirs> {
    directories::ProjectDirs::from("", "", "Seventy3 Lite")
}

pub fn settings_path() -> Option<PathBuf> {
    project_dirs().map(|d| d.config_dir().join("settings.json"))
}

impl Settings {
    pub fn load() -> Settings {
        let Some(path) = settings_path() else { return Settings::default() };
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Settings>(&text) {
                Ok(mut s) => {
                    s.audio.migrate();
                    s
                }
                Err(e) => {
                    log::warn!("{}: {e}; using defaults", path.display());
                    let _ = std::fs::rename(&path, path.with_extension("json.bad"));
                    Settings::default()
                }
            },
            Err(_) => Settings::default(),
        }
    }

    pub fn save(&self) {
        let Some(path) = settings_path() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, serde_json::to_string_pretty(self).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}
