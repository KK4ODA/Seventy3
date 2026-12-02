//! Optional, read-only CAT: the radio's frequency and mode, for recording
//! metadata and choosing a profile by band and mode. Seventy3 Lite never
//! sends anything that changes the radio, and never keys it.
//!
//! - Kenwood (TS-480, TS-590, TS-2000...) and Elecraft (K3, KX2, KX3) over
//!   a serial port: `FA;` and `MD;`.
//! - Yaesu's text CAT (FT-991/A, FT-891, FT-710, FTDX10, FTDX101, FT-450D,
//!   FT-950, FT-2000, FTDX1200/3000/5000): `FA;` and `MD0;`.
//! - Yaesu's 5-byte binary CAT (FT-817, FT-818, FT-857, FT-897): "read
//!   frequency and mode", `00 00 00 00 03`.
//! - Hamlib's `rigctld` over TCP: `f` and `m` (works with most radios).
//! - flrig's XML-RPC server: `rig.get_vfo` and `rig.get_mode`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPort, StopBits};

use s73_app::Notify;

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CatSettings {
    #[default]
    None,
    Kenwood {
        port: String,
        baud: u32,
    },
    /// Yaesu's text CAT (FT-991/A, FT-891, FT-710, FTDX10, FTDX101...).
    Yaesu {
        port: String,
        baud: u32,
        /// RTS/CTS handshake, for a radio whose "CAT RTS" setting is on.
        /// Off by default: on some interfaces RTS keys the transmitter.
        #[serde(default)]
        rts_cts: bool,
    },
    /// The FT-817, FT-818, FT-857 and FT-897's binary CAT.
    YaesuFt817 {
        port: String,
        baud: u32,
    },
    Rigctld {
        host: String,
        port: u16,
    },
    Flrig {
        host: String,
        port: u16,
    },
}

impl CatSettings {
    pub fn label(&self) -> &'static str {
        match self {
            CatSettings::None => "None",
            CatSettings::Kenwood { .. } => "Kenwood / Elecraft (serial)",
            CatSettings::Yaesu { .. } => "Yaesu (FT-991A, FT-891, FT-710, FTDX10...)",
            CatSettings::YaesuFt817 { .. } => "Yaesu FT-817, FT-818, FT-857, FT-897",
            CatSettings::Rigctld { .. } => "Hamlib rigctld",
            CatSettings::Flrig { .. } => "flrig",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RigInfo {
    pub connected: bool,
    pub freq_hz: Option<u64>,
    /// "USB", "LSB", "CW"...
    pub mode: Option<String>,
    pub error: Option<String>,
}

pub struct Cat {
    info: Arc<Mutex<RigInfo>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Cat {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Kenwood's mode digits.
pub fn kenwood_mode(d: char) -> Option<&'static str> {
    Some(match d {
        '1' => "LSB",
        '2' => "USB",
        '3' => "CW",
        '4' => "FM",
        '5' => "AM",
        '6' => "FSK",
        '7' => "CW-R",
        '9' => "FSK-R",
        _ => return None,
    })
}

/// Yaesu's text CAT mode characters (the last of `MD0x;`), as Hamlib reads
/// them.
pub fn yaesu_mode(c: char) -> Option<&'static str> {
    Some(match c {
        '1' => "LSB",
        '2' => "USB",
        '3' => "CW",
        '4' | 'B' => "FM",
        '5' | 'D' => "AM",
        '6' => "FSK",
        '7' => "CW-R",
        '8' | 'A' | 'C' | 'F' => "DATA",
        '9' => "FSK-R",
        'E' => "C4FM",
        _ => return None,
    })
}

/// The frequency in an `FA` answer (`FA014250000`): Kenwood and Elecraft
/// send 11 digits, Yaesu 8 or 9.
pub fn parse_fa(answer: &str) -> Option<u64> {
    let d = answer.strip_prefix("FA")?.trim();
    (!d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())).then(|| d.parse().ok()).flatten()
}

/// An FT-817/818/857/897 status reply: the frequency in 10 Hz as 8 BCD
/// digits, then the mode (bit 7: narrow).
pub fn ft817_status(b: &[u8; 5]) -> Option<(u64, Option<&'static str>)> {
    let mut f = 0u64;
    for &x in &b[..4] {
        let (hi, lo) = (x >> 4, x & 0x0f);
        if hi > 9 || lo > 9 {
            return None;
        }
        f = f * 100 + u64::from(hi) * 10 + u64::from(lo);
    }
    let hz = f * 10;
    if !(30_000..=1_000_000_000).contains(&hz) {
        return None;
    }
    let mode = match b[4] & 0x7f {
        0x00 => Some("LSB"),
        0x01 => Some("USB"),
        0x02 => Some("CW"),
        0x03 => Some("CW-R"),
        0x04 => Some("AM"),
        0x06 => Some("WFM"),
        0x08 => Some("FM"),
        0x0a | 0x0c => Some("DATA"),
        _ => None,
    };
    Some((hz, mode))
}

/// Hamlib's mode names, shortened to what Seventy3 shows.
pub fn hamlib_mode(m: &str) -> String {
    match m {
        "CWR" => "CW-R".into(),
        "RTTY" | "RTTYR" => "FSK".into(),
        "PKTUSB" | "PKTLSB" | "PKTFM" => "DATA".into(),
        other => other.to_string(),
    }
}

/// The text inside the first `<value>` of an XML-RPC answer.
pub fn xmlrpc_value(xml: &str) -> Option<String> {
    let start = xml.find("<value>")? + "<value>".len();
    let rest = &xml[start..];
    let end = rest.find("</value>")?;
    let inner = &rest[..end];
    // Strip a type tag (<string>, <i4>, <double>) if there is one.
    let inner = match (inner.find('>'), inner.rfind("</")) {
        (Some(a), Some(b)) if inner.trim_start().starts_with('<') && b > a => &inner[a + 1..b],
        _ => inner,
    };
    Some(inner.trim().to_string())
}

trait Source {
    fn read(&mut self) -> Result<(u64, Option<String>), String>;
}

/// Opens a radio's serial port for reading. Lite never keys the radio, and
/// on some interfaces (a DigiRig, for one) RTS or DTR is PTT, so both are
/// held low; Windows opens with them low, Linux and macOS raise them. With
/// the RTS/CTS handshake the driver raises RTS instead, as the radio wants.
fn open_serial(port: &str, baud: u32, stop: StopBits, rts_cts: bool) -> Result<Box<dyn SerialPort>, String> {
    if port.is_empty() {
        return Err("choose the radio's port in Settings > Radio".into());
    }
    let mut p = serialport::new(port, baud)
        .data_bits(DataBits::Eight)
        .parity(Parity::None)
        .stop_bits(stop)
        .flow_control(if rts_cts { FlowControl::Hardware } else { FlowControl::None })
        .dtr_on_open(false)
        .timeout(Duration::from_millis(50))
        .open()
        .map_err(|e| format!("{port}: {e}"))?;
    if !rts_cts && let Err(e) = p.write_request_to_send(false) {
        log::debug!("{port}: couldn't lower RTS: {e}");
    }
    if let Err(e) = p.write_data_terminal_ready(false) {
        log::debug!("{port}: couldn't lower DTR: {e}");
    }
    let _ = p.clear(ClearBuffer::All);
    log::info!("CAT: opened {port} at {baud} baud");
    Ok(p)
}

/// Kenwood, Elecraft and Yaesu's text CAT: `;`-terminated commands and
/// answers.
struct TextCat {
    port: Box<dyn SerialPort>,
    /// `MD;` (Kenwood) or `MD0;` (Yaesu, main receiver).
    mode_cmd: &'static str,
    /// Where the mode character is in the answer (`MD2`, `MD02`).
    mode_at: usize,
    mode_of: fn(char) -> Option<&'static str>,
    /// What to suggest when the radio doesn't answer.
    hint: &'static str,
}

impl TextCat {
    /// Sends `cmd` and returns the first answer that starts with `expect`
    /// (without its `;`), skipping others, such as the radio's
    /// auto-information.
    fn ask(&mut self, cmd: &str, expect: &str) -> Result<String, String> {
        let _ = self.port.clear(ClearBuffer::Input);
        self.port.write_all(cmd.as_bytes()).map_err(|e| e.to_string())?;
        let _ = self.port.flush();
        let mut msg = Vec::new();
        let mut buf = [0u8; 64];
        let deadline = Instant::now() + Duration::from_millis(800);
        while Instant::now() < deadline {
            match self.port.read(&mut buf) {
                Ok(n) => {
                    for &b in &buf[..n] {
                        if b != b';' {
                            msg.push(b);
                            continue;
                        }
                        let m = String::from_utf8_lossy(&msg).trim().to_string();
                        msg.clear();
                        if m == "?" {
                            return Err(format!("the radio doesn't understand {cmd} ({})", self.hint));
                        }
                        if m.starts_with(expect) {
                            return Ok(m);
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        Err(format!("the radio didn't answer ({})", self.hint))
    }
}

impl Source for TextCat {
    fn read(&mut self) -> Result<(u64, Option<String>), String> {
        let fa = self.ask("FA;", "FA")?;
        let hz = parse_fa(&fa).ok_or_else(|| format!("unexpected answer to FA;: {fa}"))?;
        let expect = self.mode_cmd.trim_end_matches(';');
        let mode = self
            .ask(self.mode_cmd, expect)
            .ok()
            .and_then(|md| md.chars().nth(self.mode_at))
            .and_then(self.mode_of)
            .map(String::from);
        Ok((hz, mode))
    }
}

/// The FT-817, FT-818, FT-857 and FT-897's binary CAT.
struct Ft817 {
    port: Box<dyn SerialPort>,
}

impl Source for Ft817 {
    fn read(&mut self) -> Result<(u64, Option<String>), String> {
        let _ = self.port.clear(ClearBuffer::Input);
        // Read frequency and mode status.
        self.port.write_all(&[0x00, 0x00, 0x00, 0x00, 0x03]).map_err(|e| e.to_string())?;
        let _ = self.port.flush();
        let mut b = [0u8; 5];
        let mut got = 0;
        let deadline = Instant::now() + Duration::from_millis(800);
        while got < b.len() && Instant::now() < deadline {
            match self.port.read(&mut b[got..]) {
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        if got < b.len() {
            return Err(
                "the radio didn't answer (check the port, and that the speed matches the radio's CAT rate)".into()
            );
        }
        let (hz, mode) = ft817_status(&b).ok_or_else(|| format!("unexpected answer from the radio: {b:02x?}"))?;
        Ok((hz, mode.map(String::from)))
    }
}

struct Rigctld {
    reader: BufReader<TcpStream>,
}

impl Rigctld {
    fn line(&mut self) -> Result<String, String> {
        let mut s = String::new();
        self.reader.read_line(&mut s).map_err(|e| e.to_string())?;
        if s.is_empty() {
            return Err("rigctld closed the connection".into());
        }
        Ok(s.trim().to_string())
    }
}

impl Source for Rigctld {
    fn read(&mut self) -> Result<(u64, Option<String>), String> {
        self.reader.get_mut().write_all(b"f\n").map_err(|e| e.to_string())?;
        let f = self.line()?;
        let hz = f.parse::<f64>().map_err(|_| format!("rigctld: {f}"))? as u64;
        self.reader.get_mut().write_all(b"m\n").map_err(|e| e.to_string())?;
        let m = self.line()?;
        let _passband = self.line();
        Ok((hz, (!m.starts_with("RPRT")).then(|| hamlib_mode(&m))))
    }
}

struct Flrig {
    url: String,
    agent: ureq::Agent,
}

impl Flrig {
    fn call(&self, method: &str) -> Result<String, String> {
        let body = format!("<?xml version=\"1.0\"?><methodCall><methodName>{method}</methodName></methodCall>");
        let mut r = self
            .agent
            .post(&self.url)
            .header("Content-Type", "text/xml")
            .send(body.as_bytes())
            .map_err(|e| format!("flrig: {e}"))?;
        let text = r.body_mut().with_config().limit(1 << 16).read_to_string().map_err(|e| e.to_string())?;
        xmlrpc_value(&text).ok_or_else(|| "flrig: unexpected answer".into())
    }
}

impl Source for Flrig {
    fn read(&mut self) -> Result<(u64, Option<String>), String> {
        let f = self.call("rig.get_vfo")?;
        let hz = f.parse::<f64>().map_err(|_| format!("flrig: {f}"))? as u64;
        let m = self.call("rig.get_mode").ok().map(|m| hamlib_mode(&m));
        Ok((hz, m))
    }
}

fn open(s: &CatSettings) -> Result<Box<dyn Source>, String> {
    match s {
        CatSettings::None => Err("no CAT".into()),
        CatSettings::Kenwood { port, baud } => Ok(Box::new(TextCat {
            port: open_serial(port, *baud, StopBits::One, false)?,
            mode_cmd: "MD;",
            mode_at: 2,
            mode_of: kenwood_mode,
            hint: "check the port, and that the speed matches the radio's",
        })),
        // Yaesu's manuals don't give the stop bits; Hamlib uses 2, which
        // radios set for 1 accept too.
        CatSettings::Yaesu { port, baud, rts_cts } => Ok(Box::new(TextCat {
            port: open_serial(port, *baud, StopBits::Two, *rts_cts)?,
            mode_cmd: "MD0;",
            mode_at: 3,
            mode_of: yaesu_mode,
            hint: if *rts_cts {
                "check the port, and that the speed matches the radio's CAT RATE"
            } else {
                "check the port and that the speed matches the radio's CAT RATE; \
                 if the radio's CAT RTS setting is on, turn it off or choose the RTS/CTS handshake"
            },
        })),
        CatSettings::YaesuFt817 { port, baud } => {
            let p = open_serial(port, *baud, StopBits::Two, false)?;
            // The radio may still be settling after the port opened.
            std::thread::sleep(Duration::from_millis(300));
            Ok(Box::new(Ft817 { port: p }))
        }
        CatSettings::Rigctld { host, port } => {
            let addr = format!("{host}:{port}");
            let sock = std::net::ToSocketAddrs::to_socket_addrs(&addr)
                .map_err(|e| format!("{addr}: {e}"))?
                .next()
                .ok_or_else(|| format!("{addr}: no address"))?;
            let t = TcpStream::connect_timeout(&sock, Duration::from_secs(2)).map_err(|e| format!("{addr}: {e}"))?;
            t.set_read_timeout(Some(Duration::from_secs(2))).ok();
            Ok(Box::new(Rigctld { reader: BufReader::new(t) }))
        }
        CatSettings::Flrig { host, port } => {
            let agent: ureq::Agent =
                ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(2))).proxy(None).build().into();
            Ok(Box::new(Flrig { url: format!("http://{host}:{port}/RPC2"), agent }))
        }
    }
}

impl Cat {
    /// Starts polling once a second; reconnects every 3 s after a failure.
    pub fn start(settings: CatSettings, notify: Notify) -> Cat {
        let info = Arc::new(Mutex::new(RigInfo::default()));
        let stop = Arc::new(AtomicBool::new(false));
        if settings == CatSettings::None {
            return Cat { info, stop, thread: None };
        }
        let (i, st) = (Arc::clone(&info), Arc::clone(&stop));
        let thread = std::thread::Builder::new()
            .name("cat".into())
            .spawn(move || {
                let wait = |d: Duration| {
                    let end = std::time::Instant::now() + d;
                    while std::time::Instant::now() < end && !st.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                };
                while !st.load(Ordering::Relaxed) {
                    let mut src = match open(&settings) {
                        Ok(s) => s,
                        Err(e) => {
                            *i.lock().unwrap_or_else(|p| p.into_inner()) =
                                RigInfo { error: Some(e), ..RigInfo::default() };
                            notify();
                            wait(Duration::from_secs(3));
                            continue;
                        }
                    };
                    while !st.load(Ordering::Relaxed) {
                        match src.read() {
                            Ok((hz, mode)) => {
                                let new = RigInfo { connected: true, freq_hz: Some(hz), mode, error: None };
                                let mut g = i.lock().unwrap_or_else(|p| p.into_inner());
                                if *g != new {
                                    *g = new;
                                    drop(g);
                                    notify();
                                }
                            }
                            Err(e) => {
                                *i.lock().unwrap_or_else(|p| p.into_inner()) =
                                    RigInfo { error: Some(e), ..RigInfo::default() };
                                notify();
                                break;
                            }
                        }
                        wait(Duration::from_secs(1));
                    }
                    wait(Duration::from_secs(3));
                }
            })
            .ok();
        Cat { info, stop, thread }
    }

    pub fn info(&self) -> RigInfo {
        self.info.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

/// Amateur band names for a frequency (as Seventy3 names them).
pub fn band_of(hz: u64) -> Option<&'static str> {
    const BANDS: [(&str, u64, u64); 14] = [
        ("160m", 1_800_000, 2_000_000),
        ("80m", 3_500_000, 4_000_000),
        ("60m", 5_330_500, 5_406_400),
        ("40m", 7_000_000, 7_300_000),
        ("30m", 10_100_000, 10_150_000),
        ("20m", 14_000_000, 14_350_000),
        ("17m", 18_068_000, 18_168_000),
        ("15m", 21_000_000, 21_450_000),
        ("12m", 24_890_000, 24_990_000),
        ("10m", 28_000_000, 29_700_000),
        ("6m", 50_000_000, 54_000_000),
        ("4m", 70_000_000, 70_500_000),
        ("2m", 144_000_000, 148_000_000),
        ("70cm", 420_000_000, 450_000_000),
    ];
    BANDS.iter().find(|(_, a, b)| (*a..=*b).contains(&hz)).map(|(n, _, _)| *n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn parses_answers() {
        assert_eq!(kenwood_mode('2'), Some("USB"));
        assert_eq!(hamlib_mode("PKTUSB"), "DATA");
        assert_eq!(
            xmlrpc_value(
                "<methodResponse><params><param><value><string>USB</string></value></param></params></methodResponse>"
            ),
            Some("USB".into())
        );
        assert_eq!(xmlrpc_value("<value>14074000</value>"), Some("14074000".into()));
        assert_eq!(band_of(3_873_000), Some("80m"));
        assert_eq!(band_of(9_000_000), None);
    }

    #[test]
    fn parses_yaesu_answers() {
        assert_eq!(parse_fa("FA014250000"), Some(14_250_000), "FT-991A: 9 digits");
        assert_eq!(parse_fa("FA14250000"), Some(14_250_000), "FT-450: 8 digits");
        assert_eq!(parse_fa("FA00014250000"), Some(14_250_000), "Kenwood: 11 digits");
        assert_eq!(parse_fa("FA"), None);
        assert_eq!(parse_fa("FA14.250"), None);
        assert_eq!(yaesu_mode('1'), Some("LSB"));
        assert_eq!(yaesu_mode('2'), Some("USB"));
        assert_eq!(yaesu_mode('C'), Some("DATA"), "DATA-USB");
        assert_eq!(yaesu_mode('9'), Some("FSK-R"), "RTTY-USB");
        assert_eq!(yaesu_mode('0'), None);
        assert_eq!(ft817_status(&[0x01, 0x42, 0x50, 0x00, 0x01]), Some((14_250_000, Some("USB"))));
        assert_eq!(ft817_status(&[0x00, 0x38, 0x73, 0x00, 0x00]), Some((3_873_000, Some("LSB"))));
        assert_eq!(ft817_status(&[0x14, 0x41, 0x50, 0x00, 0x88]), Some((144_150_000, Some("FM"))), "FM-N");
        assert_eq!(ft817_status(&[0x00, 0x70, 0x74, 0x00, 0x0a]), Some((7_074_000, Some("DATA"))), "DIG");
        assert_eq!(ft817_status(&[0x01, 0x4a, 0x50, 0x00, 0x01]), None, "not BCD");
        assert_eq!(ft817_status(&[0x00, 0x00, 0x00, 0x00, 0x01]), None, "0 Hz");
    }

    /// A simulated radio at the far end of a pseudo-terminal (Linux only:
    /// on macOS the serial library sets the speed with an ioctl, IOSSIOSPEED,
    /// that real serial ports support and pseudo-terminals don't). `answer` gets
    /// each command (as `cut` splits them from the input) and returns what
    /// to send back. Returns the port's name for Lite to open.
    #[cfg(target_os = "linux")]
    fn fake_radio(
        cut: fn(&mut Vec<u8>) -> Option<Vec<u8>>,
        answer: impl Fn(&[u8]) -> Vec<u8> + Send + 'static,
    ) -> (String, serialport::TTYPort) {
        let (mut master, slave) = serialport::TTYPort::pair().unwrap();
        let name = slave.name().unwrap();
        std::thread::spawn(move || {
            let mut pending = Vec::new();
            let mut b = [0u8; 64];
            loop {
                match master.read(&mut b) {
                    Ok(n) => pending.extend_from_slice(&b[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                    Err(_) => return,
                }
                while let Some(cmd) = cut(&mut pending) {
                    if master.write_all(&answer(&cmd)).is_err() {
                        return;
                    }
                }
            }
        });
        (name, slave)
    }

    /// Text CAT: up to the `;`.
    #[cfg(target_os = "linux")]
    fn text_command(p: &mut Vec<u8>) -> Option<Vec<u8>> {
        let end = p.iter().position(|&b| b == b';')?;
        let cmd = p[..end].to_vec();
        p.drain(..=end);
        Some(cmd)
    }

    /// Binary CAT: 5 bytes.
    #[cfg(target_os = "linux")]
    fn five_bytes(p: &mut Vec<u8>) -> Option<Vec<u8>> {
        (p.len() >= 5).then(|| p.drain(..5).collect())
    }

    #[cfg(target_os = "linux")]
    fn settle(cat: &Cat) -> RigInfo {
        for _ in 0..100 {
            let i = cat.info();
            if i.connected || i.error.is_some() {
                return i;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        cat.info()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_a_kenwood_over_serial() {
        let (port, _keep) = fake_radio(text_command, |cmd| match cmd {
            b"FA" => b"FA00014250000;".to_vec(),
            b"MD" => b"MD2;".to_vec(),
            _ => b"?;".to_vec(),
        });
        let cat = Cat::start(CatSettings::Kenwood { port, baud: 9600 }, Arc::new(|| {}));
        let i = settle(&cat);
        assert_eq!((i.freq_hz, i.mode.as_deref()), (Some(14_250_000), Some("USB")), "{i:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_a_yaesu_with_text_cat() {
        // With auto-information on, other messages arrive first.
        let (port, _keep) = fake_radio(text_command, |cmd| match cmd {
            b"FA" => b"MD02;FA014074000;".to_vec(),
            b"MD0" => b"FA014074000;MD0C;".to_vec(),
            _ => b"?;".to_vec(),
        });
        let cat = Cat::start(CatSettings::Yaesu { port, baud: 38_400, rts_cts: false }, Arc::new(|| {}));
        let i = settle(&cat);
        assert_eq!((i.freq_hz, i.mode.as_deref()), (Some(14_074_000), Some("DATA")), "{i:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn says_why_when_a_yaesu_refuses() {
        let (port, _keep) = fake_radio(text_command, |_| b"?;".to_vec());
        let cat = Cat::start(CatSettings::Yaesu { port, baud: 4800, rts_cts: false }, Arc::new(|| {}));
        let i = settle(&cat);
        let e = i.error.unwrap_or_default();
        assert!(e.contains("doesn't understand FA;") && e.contains("CAT RTS"), "{e}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_an_ft817_with_binary_cat() {
        let (port, _keep) = fake_radio(five_bytes, |cmd| {
            if cmd == [0, 0, 0, 0, 0x03] { vec![0x00, 0x70, 0x74, 0x00, 0x01] } else { Vec::new() }
        });
        let cat = Cat::start(CatSettings::YaesuFt817 { port, baud: 4800 }, Arc::new(|| {}));
        let i = settle(&cat);
        assert_eq!((i.freq_hz, i.mode.as_deref()), (Some(7_074_000), Some("USB")), "{i:?}");
    }

    #[test]
    fn yaesu_settings_round_trip() {
        let s = CatSettings::Yaesu { port: "COM5".into(), baud: 38_400, rts_cts: true };
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<CatSettings>(&j).unwrap(), s);
        // Saved without the handshake: none.
        let old: CatSettings = serde_json::from_str(r#"{"kind":"yaesu","port":"COM5","baud":4800}"#).unwrap();
        assert_eq!(old, CatSettings::Yaesu { port: "COM5".into(), baud: 4800, rts_cts: false });
        let ft: CatSettings =
            serde_json::from_str(r#"{"kind":"yaesu_ft817","port":"/dev/ttyUSB0","baud":9600}"#).unwrap();
        assert_eq!(ft, CatSettings::YaesuFt817 { port: "/dev/ttyUSB0".into(), baud: 9600 });
    }

    /// A stand-in rigctld.
    #[test]
    fn reads_from_rigctld() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((s, _)) = l.accept() {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut w = s;
                let mut line = String::new();
                while r.read_line(&mut line).is_ok_and(|n| n > 0) {
                    let reply = match line.trim() {
                        "f" => "7185000\n",
                        "m" => "LSB\n2400\n",
                        _ => "RPRT -1\n",
                    };
                    let _ = w.write_all(reply.as_bytes());
                    line.clear();
                }
            }
        });
        let cat = Cat::start(CatSettings::Rigctld { host: "127.0.0.1".into(), port }, Arc::new(|| {}));
        for _ in 0..50 {
            if cat.info().connected {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let i = cat.info();
        assert_eq!((i.freq_hz, i.mode.as_deref()), (Some(7_185_000), Some("LSB")), "{i:?}");
    }
}
