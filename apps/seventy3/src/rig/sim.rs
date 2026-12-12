//! A simulated TS-480 that speaks the CAT protocol, for demo mode and tests.
//!
//! [`SimShared`] holds the simulated rig's front-panel state so other parts
//! of the demo (the synthetic IF signal) can follow its VFO, and tests can
//! "turn the knob".

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::Transport;
use super::protocol::{self, IfStatus, Mode, VfoSel};

pub struct SimShared {
    pub freq_hz: AtomicU64,
    pub freq_b_hz: AtomicU64,
    /// Mode code as used by `MD`.
    pub mode: AtomicU8,
    pub transmitting: AtomicBool,
    pub high_cut: AtomicU8,
    pub low_cut: AtomicU8,
    /// Test hook: answer `TX0;` with `?;` like firmware that lacks it.
    pub reject_tx0: AtomicBool,
    /// Test hook: answer `TX1;` with `?;`.
    pub reject_tx1: AtomicBool,
    /// The last `TX` parameter received (b'0', b'1', or 0 for plain `TX;`).
    pub tx_param: AtomicU8,
    /// Transmit power setting, watts (`PC`).
    pub power_w: AtomicU64,
    /// How far the first IF moves in each mode, Hz, indexed by the mode's
    /// `MD` digit. Zero in the demo; tests set it to mimic a real TS-480.
    pub if_shift_hz: Mutex<[f64; 10]>,
}

impl SimShared {
    pub fn new(freq_hz: u64) -> Self {
        SimShared {
            freq_hz: AtomicU64::new(freq_hz),
            freq_b_hz: AtomicU64::new(7_074_000),
            mode: AtomicU8::new(Mode::ssb_for(freq_hz).code() as u8),
            transmitting: AtomicBool::new(false),
            high_cut: AtomicU8::new(7),
            low_cut: AtomicU8::new(4),
            reject_tx0: AtomicBool::new(false),
            reject_tx1: AtomicBool::new(false),
            tx_param: AtomicU8::new(0),
            power_w: AtomicU64::new(100),
            if_shift_hz: Mutex::new([0.0; 10]),
        }
    }

    /// IF shift for the current mode, Hz.
    pub fn if_shift(&self) -> f64 {
        let idx = (self.mode().code() as u8 - b'0') as usize;
        self.if_shift_hz.lock().map(|t| t[idx]).unwrap_or(0.0)
    }

    pub fn set_if_shift(&self, mode: Mode, hz: f64) {
        if let Ok(mut t) = self.if_shift_hz.lock() {
            t[(mode.code() as u8 - b'0') as usize] = hz;
        }
    }

    pub fn mode(&self) -> Mode {
        Mode::from_code(self.mode.load(Ordering::Relaxed)).unwrap_or(Mode::Usb)
    }
}

pub struct SimRig {
    shared: Arc<SimShared>,
    inbox: Vec<u8>,
    outbox: VecDeque<u8>,
}

impl SimRig {
    pub fn new(shared: Arc<SimShared>) -> Self {
        SimRig { shared, inbox: Vec::new(), outbox: VecDeque::new() }
    }

    fn reply(&mut self, s: &str) {
        self.outbox.extend(s.bytes());
    }

    fn handle(&mut self, frame: &str) {
        let sh = self.shared.clone();
        let (prefix, arg) = frame.split_at(frame.len().min(2));
        match (prefix, arg) {
            ("ID", "") => self.reply("ID020;"),
            ("AI", _) => {}
            ("IF", "") => {
                let st = IfStatus {
                    freq_hz: sh.freq_hz.load(Ordering::Relaxed),
                    rit_xit_hz: 0,
                    rit_on: false,
                    xit_on: false,
                    transmitting: sh.transmitting.load(Ordering::Relaxed),
                    mode: Some(sh.mode()),
                    vfo: VfoSel::A,
                    split: false,
                };
                let s = protocol::format_if(&st);
                self.reply(&s);
            }
            ("FA", "") => {
                let s = format!("FA{:011};", sh.freq_hz.load(Ordering::Relaxed));
                self.reply(&s);
            }
            ("FA", digits) => match digits.parse::<u64>() {
                Ok(hz) if digits.len() == 11 => sh.freq_hz.store(hz, Ordering::Relaxed),
                _ => self.reply("?;"),
            },
            ("FB", "") => {
                let s = format!("FB{:011};", sh.freq_b_hz.load(Ordering::Relaxed));
                self.reply(&s);
            }
            ("MD", "") => {
                let s = format!("MD{};", sh.mode().code());
                self.reply(&s);
            }
            ("MD", code) => match code.bytes().next().and_then(Mode::from_code) {
                Some(m) if code.len() == 1 => sh.mode.store(m.code() as u8, Ordering::Relaxed),
                _ => self.reply("?;"),
            },
            ("TX", "0") if sh.reject_tx0.load(Ordering::Relaxed) => self.reply("?;"),
            ("TX", "1") if sh.reject_tx1.load(Ordering::Relaxed) => self.reply("?;"),
            ("TX", p @ ("" | "0" | "1")) => {
                sh.tx_param.store(p.bytes().next().unwrap_or(0), Ordering::Relaxed);
                sh.transmitting.store(true, Ordering::Relaxed);
            }
            ("RX", "") => sh.transmitting.store(false, Ordering::Relaxed),
            ("SH", "") => {
                let s = format!("SH{:02};", sh.high_cut.load(Ordering::Relaxed));
                self.reply(&s);
            }
            ("SL", "") => {
                let s = format!("SL{:02};", sh.low_cut.load(Ordering::Relaxed));
                self.reply(&s);
            }
            ("PC", "") => {
                let s = format!("PC{:03};", sh.power_w.load(Ordering::Relaxed));
                self.reply(&s);
            }
            ("PC", digits) => match digits.parse::<u64>() {
                Ok(w) if digits.len() == 3 && (5..=100).contains(&w) => sh.power_w.store(w, Ordering::Relaxed),
                _ => self.reply("?;"),
            },
            ("GT", "") => self.reply("GT005;"),
            ("NB", "") => self.reply("NB0;"),
            ("NR", "") => self.reply("NR0;"),
            ("PA", "") => self.reply("PA10;"),
            ("RA", "") => self.reply("RA0000;"),
            ("RG", "") => self.reply("RG255;"),
            ("AG", "0") => self.reply("AG0100;"),
            // The simulator has no beat canceller, so this one is unknown.
            _ => self.reply("?;"),
        }
    }
}

impl Transport for SimRig {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.inbox.extend_from_slice(data);
        while let Some(end) = self.inbox.iter().position(|&b| b == b';') {
            let frame: Vec<u8> = self.inbox.drain(..=end).collect();
            let text = String::from_utf8_lossy(&frame[..frame.len() - 1]).into_owned();
            self.handle(&text);
        }
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.outbox.is_empty() {
            // Behave like a serial port with a short read timeout.
            std::thread::sleep(Duration::from_millis(2));
            return Ok(0);
        }
        let n = buf.len().min(self.outbox.len());
        for (dst, src) in buf.iter_mut().zip(self.outbox.drain(..n)) {
            *dst = src;
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exchange(rig: &mut SimRig, out: &str) -> String {
        rig.write_all(out.as_bytes()).unwrap();
        let mut buf = [0u8; 128];
        let n = rig.read(&mut buf).unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }

    #[test]
    fn answers_like_a_ts480() {
        let shared = Arc::new(SimShared::new(14_074_000));
        let mut rig = SimRig::new(shared.clone());
        assert_eq!(exchange(&mut rig, "ID;"), "ID020;");
        assert_eq!(exchange(&mut rig, "FA;"), "FA00014074000;");
        assert_eq!(exchange(&mut rig, "FA00007030000;"), "");
        assert_eq!(shared.freq_hz.load(Ordering::Relaxed), 7_030_000);
        assert_eq!(exchange(&mut rig, "MD3;"), "");
        assert_eq!(exchange(&mut rig, "MD;"), "MD3;");
        assert_eq!(exchange(&mut rig, "XX;"), "?;");
        let status = exchange(&mut rig, "IF;");
        assert_eq!(status.len(), 38);
        assert!(status.starts_with("IF00007030000"));
    }
}
