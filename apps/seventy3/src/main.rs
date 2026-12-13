// No console window behind the app in Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::time::Duration;

use seventy3::config::Settings;
use seventy3::ui::settings::Tab;
use seventy3::ui::{App, LaunchOptions};

const HELP: &str = "\
Seventy3: panadapter and CAT control for the Kenwood TS-480

Usage: seventy3 [options]

  --demo                 Run with a simulated rig and IF (no hardware needed)
  --library              Open the recording library at start
  --profiles             Open the NR profiles at start
  --lab                  Open the newest recording in the Audio Lab
  --tune                 Open the noise reduction tuning wizard
  --settings [tab]       Open Settings at start, at a tab: rig, receiver, display,
                         tuning, audio, transmit or about
  --opengl               Use the OpenGL renderer instead of Direct3D/Vulkan/Metal
  --help                 Show this help

Developer options:
  --screenshot <file>    Save a PNG of the window, then quit
  --screenshot-after <s> Seconds to wait before the screenshot (default 6)
  --freq <Hz>            Demo rig's starting frequency
  --demo-qsy <Hz>        Retune the demo rig by this much halfway to the screenshot
  --zoom <0-6>           Starting zoom level
  --size <W>x<H>         Window size in points (at least 980x540); kept even if
                         larger than the screen
";

fn main() -> eframe::Result {
    let mut launch = LaunchOptions { screenshot_after: Duration::from_secs(6), ..LaunchOptions::default() };
    let mut opengl = std::env::var_os("SEVENTY3_OPENGL").is_some();
    let mut size = [1440.0f32, 880.0];
    let mut args = std::env::args().skip(1).peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => {
                launch.demo = true;
                launch.passthrough_args.push(arg);
            }
            "--opengl" => {
                opengl = true;
                launch.passthrough_args.push(arg);
            }
            "--updated" => launch.just_updated = true,
            "--library" => launch.open_library = true,
            "--profiles" => launch.open_profiles = true,
            "--tune" => launch.open_tune = true,
            "--settings" => {
                let tab = args.next_if(|t| Tab::from_name(t).is_some());
                launch.open_settings = Some(tab.and_then(|t| Tab::from_name(&t)).unwrap_or_default());
            }
            "--lab" => {
                launch.open_library = true;
                launch.open_lab = true;
            }
            "--screenshot" => launch.screenshot = args.next().map(Into::into),
            "--screenshot-after" => {
                if let Some(s) = args.next().and_then(|v| v.parse::<f64>().ok()) {
                    launch.screenshot_after = Duration::from_secs_f64(s);
                }
            }
            "--freq" => launch.demo_freq_hz = args.next().and_then(|v| v.parse().ok()),
            "--demo-qsy" => launch.demo_qsy_hz = args.next().and_then(|v| v.parse().ok()),
            "--zoom" => launch.zoom = args.next().and_then(|v| v.parse().ok()),
            "--size" => {
                let v = args.next().unwrap_or_default();
                match v.split_once('x').and_then(|(w, h)| Some([w.parse().ok()?, h.parse().ok()?])) {
                    Some(s) => {
                        size = s;
                        launch.fixed_size = true;
                    }
                    None => eprintln!("--size takes WxH, such as 1280x800"),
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
        // The previous version is still closing: give it a moment to release
        // the COM port and the RTL-SDR (both are retried anyway).
        std::thread::sleep(Duration::from_secs(1));
    }
    seventy3::logging::init(seventy3::config::project_dirs().map(|d| d.data_local_dir().join("seventy3.log")));
    log::info!("Seventy3 {} starting", env!("CARGO_PKG_VERSION"));
    let settings = Settings::load();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Seventy3")
            .with_inner_size(size)
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon/seventy3-256.png"))
                    .unwrap_or_default(),
            )
            .with_min_inner_size([980.0, 540.0]),
        renderer: if opengl { eframe::Renderer::Glow } else { eframe::Renderer::Wgpu },
        ..Default::default()
    };
    eframe::run_native("Seventy3", options, Box::new(move |cc| Ok(Box::new(App::new(cc, settings, launch)))))
}

#[cfg(test)]
mod tests {
    #[test]
    fn icons_decode() {
        for png in [
            &include_bytes!("../assets/icon/seventy3-256.png")[..],
            &include_bytes!("../assets/icon/seventy3-64.png")[..],
        ] {
            let icon = eframe::icon_data::from_png_bytes(png).expect("icon PNG");
            assert_eq!(icon.width, icon.height);
            assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
        }
    }
}
