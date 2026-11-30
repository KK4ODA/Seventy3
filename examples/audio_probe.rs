//! Lists the sound cards and runs the receive audio path for a few seconds,
//! printing its status: `cargo run --release --example audio_probe [input] [output]`.

use seventy3::audio::{AudioEngine, AudioSettings};

fn main() {
    let list = seventy3::audio::engine::list_devices();
    for d in &list.inputs {
        println!("in : {}{}", d.name, if d.usb { "  [usb]" } else { "" });
    }
    for d in &list.outputs {
        println!("out: {}{}", d.name, if d.usb { "  [usb]" } else { "" });
    }
    let mut args = std::env::args().skip(1);
    let settings = AudioSettings {
        enabled: true,
        input_device: args.next().unwrap_or_default(),
        output_device: args.next().unwrap_or_default(),
        ..AudioSettings::default()
    };
    let mut settings = settings;
    settings.dsp.nr = match std::env::var("NR").as_deref() {
        Ok("1") => seventy3::audio::NrMode::Nr1,
        Ok("2") => seventy3::audio::NrMode::Nr2,
        Ok("3") => seventy3::audio::NrMode::Nr3,
        Ok("4") => seventy3::audio::NrMode::Nr4,
        _ => seventy3::audio::NrMode::Off,
    };
    settings.dsp.nb = std::env::var("NB").is_ok();
    settings.dsp.anf = std::env::var("ANF").is_ok();
    let engine = AudioEngine::start(settings);
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        println!("{:?}", engine.status());
    }
}
