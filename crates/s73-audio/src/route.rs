//! Which sound card does what when a device is left on Automatic, and
//! keeping up with headsets being plugged in and out.
//!
//! Two kinds of device never mix:
//!
//! - **The radio's sound card** (DigiRig and the like): the receive audio
//!   comes in from it and the transmit audio goes out to it. Automatic picks
//!   the most DigiRig-like USB card, and never a headset.
//! - **The operator's own audio**: where you listen (speakers or headset)
//!   and the microphone you talk into. Automatic picks the headset while one
//!   is connected, otherwise the computer's default (the laptop's own
//!   speakers and microphone), and never the radio's sound card.
//!
//! Windows reports what an endpoint is (speakers, headphones, headset) and
//! how it connects (USB, Bluetooth, built in), which tells a USB headset
//! from a DigiRig even when both use the same chip and are both called
//! "USB Audio Device". The card itself is named in brackets: "Speakers
//! (2- USB Audio Device)" and "Microphone (2- USB Audio Device)" are the
//! two sides of the same card.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::engine::{DeviceInfo, DeviceList, list_devices};

/// The card an endpoint belongs to: the part of the name in brackets.
/// "Speakers (Realtek(R) Audio)" is on "Realtek(R) Audio".
pub fn card(name: &str) -> &str {
    match name.find(" (") {
        Some(i) if name.ends_with(')') && i + 2 < name.len() - 1 => &name[i + 2..name.len() - 1],
        _ => name,
    }
}

/// Whether two endpoints are on the same sound card.
pub fn same_card(a: &str, b: &str) -> bool {
    card(a).eq_ignore_ascii_case(card(b))
}

const HEADSET_WORDS: [&str; 7] = ["headset", "headphone", "earphone", "earbud", "hands-free", "airpods", "buds"];
const RADIO_WORDS: [&str; 6] = ["digirig", "cm108", "cm119", "signalink", "usb pnp", "rigblaster"];

/// From the endpoint's name alone: a headset, headphones or earphones.
pub fn looks_like_headset(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    HEADSET_WORDS.iter().any(|k| n.contains(k))
}

/// Named like a radio interface (never a headset by its name).
fn named_like_radio(d: &DeviceInfo) -> bool {
    let n = d.name.to_ascii_lowercase();
    !d.headset && RADIO_WORDS.iter().any(|k| n.contains(k))
}

fn is_camera(d: &DeviceInfo) -> bool {
    let n = d.name.to_ascii_lowercase();
    n.contains("webcam") || n.contains("camera")
}

/// The operator's own speakers or microphone, when set to Automatic: the
/// headset if one is connected, otherwise the system default, otherwise
/// the first device that isn't the radio's. `radio` names the radio's
/// sound card endpoints (either side), which are never chosen.
pub fn pick_personal(default: Option<&str>, devices: &[DeviceInfo], radio: &[&str]) -> Option<String> {
    let score = |d: &DeviceInfo| {
        let mut s = 0;
        if d.headset {
            s += 8;
        } else if d.usb {
            // Plugged in by hand and not the radio: likely a headset that
            // doesn't say so, or USB speakers.
            s += 6;
        }
        if default == Some(d.name.as_str()) {
            s += 4;
        }
        s
    };
    devices
        .iter()
        .filter(|d| !radio.iter().any(|r| same_card(&d.name, r)))
        .filter(|d| !named_like_radio(d) && !is_camera(d))
        // The first of equals, so the order Windows lists them in decides.
        .fold(None::<(&DeviceInfo, i32)>, |best, d| match best {
            Some((_, b)) if b >= score(d) => best,
            _ => Some((d, score(d))),
        })
        .map(|(d, _)| d.name.clone())
}

/// What the operator hears and talks into on Automatic, worked out from one
/// device list: (speakers, microphone).
pub fn personal(list: &DeviceList, radio: &[&str]) -> (Option<String>, Option<String>) {
    (
        pick_personal(list.default_output.as_deref(), &list.outputs, radio),
        pick_personal(list.default_input.as_deref(), &list.inputs, radio),
    )
}

/// Keeps an up-to-date device list, so the audio threads can follow a
/// headset being plugged in or out without listing the devices themselves
/// (which can take long enough on Windows to break up the audio).
pub struct DeviceWatch {
    shared: Arc<WatchShared>,
}

#[derive(Default)]
struct WatchShared {
    users: AtomicUsize,
    generation: AtomicU64,
    latest: Mutex<Option<Arc<DeviceList>>>,
}

/// How often the device list is checked while someone is watching.
const WATCH_EVERY: Duration = Duration::from_secs(2);

impl DeviceWatch {
    /// Starts watching (one shared thread for the whole app; it only lists
    /// the devices while at least one watch is alive).
    pub fn start() -> DeviceWatch {
        static SHARED: OnceLock<Arc<WatchShared>> = OnceLock::new();
        let shared = SHARED
            .get_or_init(|| {
                let shared = Arc::new(WatchShared::default());
                let s = Arc::clone(&shared);
                let spawned = std::thread::Builder::new().name("device-watch".into()).spawn(move || {
                    loop {
                        if s.users.load(Ordering::Relaxed) > 0 {
                            let list = Arc::new(list_devices());
                            let changed = s.latest.lock().map(|mut l| {
                                let changed = l.as_deref() != Some(&*list);
                                if changed {
                                    *l = Some(list);
                                }
                                changed
                            });
                            if changed.unwrap_or(false) {
                                s.generation.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        std::thread::sleep(WATCH_EVERY);
                    }
                });
                if let Err(e) = spawned {
                    log::warn!("audio: can't watch for headsets: {e}");
                }
                shared
            })
            .clone();
        shared.users.fetch_add(1, Ordering::Relaxed);
        DeviceWatch { shared }
    }

    /// Goes up by one each time the devices (or the defaults) change.
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Relaxed)
    }

    /// The latest device list, once there is one.
    pub fn latest(&self) -> Option<Arc<DeviceList>> {
        self.shared.latest.lock().ok().and_then(|l| l.clone())
    }
}

impl Drop for DeviceWatch {
    fn drop(&mut self) {
        self.shared.users.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, usb: bool, headset: bool) -> DeviceInfo {
        DeviceInfo { name: name.into(), usb, headset }
    }

    #[test]
    fn card_names() {
        assert_eq!(card("Speakers (2- USB Audio Device)"), "2- USB Audio Device");
        assert_eq!(card("Speakers (Realtek(R) Audio)"), "Realtek(R) Audio");
        assert_eq!(card("DigiRig"), "DigiRig");
        assert!(same_card("Speakers (USB Audio Device)", "Microphone (USB Audio Device)"));
        assert!(!same_card("Speakers (USB Audio Device)", "Microphone (2- USB Audio Device)"));
    }

    /// The laptop, a DigiRig, and a USB headset with the same chip and
    /// name as the DigiRig, as Windows lists them.
    fn outputs(headset_in: bool) -> Vec<DeviceInfo> {
        let mut v =
            vec![dev("Speakers (Realtek(R) Audio)", false, false), dev("Speakers (USB Audio Device)", true, false)];
        if headset_in {
            v.push(dev("Headphones (2- USB Audio Device)", true, true));
        }
        v
    }

    fn inputs(headset_in: bool) -> Vec<DeviceInfo> {
        let mut v = vec![
            dev("Microphone Array (Realtek(R) Audio)", false, false),
            dev("Microphone (USB Audio Device)", true, false),
            dev("Microphone (HD Webcam)", true, false),
        ];
        if headset_in {
            v.push(dev("Headset Microphone (2- USB Audio Device)", true, true));
        }
        v
    }

    #[test]
    fn follows_the_headset_in_and_out() {
        let radio = ["Microphone (USB Audio Device)"];
        // Plugged in: the headset, whatever Windows' default is.
        for def in ["Speakers (Realtek(R) Audio)", "Headphones (2- USB Audio Device)"] {
            assert_eq!(pick_personal(Some(def), &outputs(true), &radio).unwrap(), "Headphones (2- USB Audio Device)");
        }
        assert_eq!(
            pick_personal(Some("Microphone Array (Realtek(R) Audio)"), &inputs(true), &radio).unwrap(),
            "Headset Microphone (2- USB Audio Device)"
        );
        // Unplugged: the laptop's own speakers and microphone.
        assert_eq!(
            pick_personal(Some("Speakers (Realtek(R) Audio)"), &outputs(false), &radio).unwrap(),
            "Speakers (Realtek(R) Audio)"
        );
        assert_eq!(
            pick_personal(Some("Microphone Array (Realtek(R) Audio)"), &inputs(false), &radio).unwrap(),
            "Microphone Array (Realtek(R) Audio)"
        );
    }

    #[test]
    fn never_the_radios_card() {
        // Windows made the DigiRig the default (it does, when it is plugged
        // in): still the laptop.
        let radio = ["Speakers (USB Audio Device)"];
        assert_eq!(
            pick_personal(Some("Speakers (USB Audio Device)"), &outputs(false), &radio).unwrap(),
            "Speakers (Realtek(R) Audio)"
        );
        assert_eq!(
            pick_personal(Some("Microphone (USB Audio Device)"), &inputs(false), &radio).unwrap(),
            "Microphone Array (Realtek(R) Audio)"
        );
        // Not knowing which card is the radio: one named like a radio
        // interface is still never the speakers.
        let outs = [dev("Speakers (DigiRig Mobile)", true, false), dev("Speakers (Realtek(R) Audio)", false, false)];
        assert_eq!(pick_personal(Some(&outs[0].name), &outs, &[]).unwrap(), outs[1].name);
        // Only the radio's card: nothing.
        assert_eq!(pick_personal(None, &outputs(false)[1..], &radio), None);
    }

    #[test]
    fn the_default_breaks_ties_between_headsets() {
        let outs = [dev("Headphones (Jabra Evolve)", true, true), dev("Headphones (WH-1000XM4)", false, true)];
        assert_eq!(pick_personal(Some("Headphones (WH-1000XM4)"), &outs, &[]).unwrap(), outs[1].name);
        assert_eq!(pick_personal(None, &outs, &[]).unwrap(), outs[0].name);
        // A plain monitor's HDMI audio as the default loses to a headset.
        let outs = [dev("LG HDR 4K (NVIDIA High Definition Audio)", false, false), dev("Headset (Jabra)", true, true)];
        assert_eq!(pick_personal(Some(&outs[0].name), &outs, &[]).unwrap(), outs[1].name);
    }
}
