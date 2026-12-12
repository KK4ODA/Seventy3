// No console window behind the app in Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! Seventy3 Lite: Seventy3's noise reduction, recording and Audio Lab for
//! any radio's receive audio (no IF tap needed).

mod app;
mod cat;
mod config;

use std::time::Duration;

use app::{LaunchOptions, LiteApp};
use config::Settings;

const HELP: &str = "\
Seventy3 Lite: noise reduction for any radio's receive audio

Usage: seventy3-lite [options]

  --library              Open the recording library at start
  --lab                  Open the newest recording in the Audio Lab
  --profiles             Open the NR profiles at start
  --settings             Open the settings at start
  --radio                Open the settings at Radio (CAT)
  --transmit             Open the settings at Transmit
  --about                Open the settings at About (version and updates)
  --opengl               Use the OpenGL renderer instead of Direct3D/Vulkan/Metal
  --help                 Show this help

Developer options:
  --screenshot <file>    Save a PNG of the window, then quit
  --screenshot-after <s> Seconds to wait before the screenshot (default 4)
";

fn main() -> eframe::Result {
    let mut launch = LaunchOptions { screenshot_after: Duration::from_secs(4), ..LaunchOptions::default() };
    let mut opengl = std::env::var_os("SEVENTY3_OPENGL").is_some();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--library" => launch.open = Some("library".into()),
            "--lab" => launch.open = Some("lab".into()),
            "--profiles" => launch.open = Some("profiles".into()),
            "--settings" => launch.open = Some("settings".into()),
            "--radio" => launch.open = Some("radio".into()),
            "--transmit" => launch.open = Some("transmit".into()),
            "--about" => launch.open = Some("about".into()),
            "--opengl" => opengl = true,
            "--updated" => launch.just_updated = true,
            "--screenshot" => launch.screenshot = args.next().map(Into::into),
            "--screenshot-after" => {
                if let Some(s) = args.next().and_then(|v| v.parse::<f64>().ok()) {
                    launch.screenshot_after = Duration::from_secs_f64(s);
                }
            }
            "--help" | "-h" => {
                print!("{HELP}");
                return Ok(());
            }
            other => eprintln!("Ignoring unknown option {other} (see --help)"),
        }
    }
    if launch.just_updated {
        std::thread::sleep(Duration::from_secs(1));
    }
    s73_app::logging::init(config::project_dirs().map(|d| d.data_local_dir().join("seventy3-lite.log")));
    log::info!("Seventy3 Lite {} starting", env!("CARGO_PKG_VERSION"));
    let settings = Settings::load();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Seventy3 Lite")
            .with_app_id("seventy3-lite")
            .with_inner_size([980.0, 460.0])
            .with_min_inner_size([820.0, 400.0])
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon/seventy3-lite-256.png"))
                    .unwrap_or_default(),
            ),
        renderer: if opengl { eframe::Renderer::Glow } else { eframe::Renderer::Wgpu },
        ..Default::default()
    };
    eframe::run_native("Seventy3 Lite", options, Box::new(move |cc| Ok(Box::new(LiteApp::new(cc, settings, launch)))))
}

#[cfg(test)]
mod tests {
    #[test]
    fn icon_decodes() {
        assert!(eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon/seventy3-lite-256.png")).is_ok());
    }
}
