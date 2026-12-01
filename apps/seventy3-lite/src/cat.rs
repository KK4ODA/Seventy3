//! Optional, read-only CAT: the radio's frequency and mode, for recording
//! metadata and choosing a profile by band and mode. Seventy3 Lite never
//! sends anything that changes the radio, and never keys it.
//!
//! - Kenwood (TS-480, TS-590, TS-2000...) and Elecraft (K3, KX2, KX3) over
//!   a serial port: `FA;` and `MD;`.
//! - Hamlib's `rigctld` over TCP: `f` and `m` (works with most radios).
//! - flrig's XML-RPC server: `rig.get_vfo` and `rig.get_mode`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::{Deserialize, Serialize};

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

struct Kenwood {
    port: Box<dyn serialport::SerialPort>,
}

impl Kenwood {
    fn ask(&mut self, cmd: &str) -> Result<String, String> {
        self.port.write_all(cmd.as_bytes()).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        let mut b = [0u8; 1];
        let deadline = std::time::Instant::now() + Duration::from_millis(600);
        while std::time::Instant::now() < deadline {
            match self.port.read(&mut b) {
                Ok(1) if b[0] == b';' => return Ok(String::from_utf8_lossy(&out).into_owned()),
                Ok(1) => out.push(b[0]),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        Err("the radio didn't answer".into())
    }
}

impl Source for Kenwood {
    fn read(&mut self) -> Result<(u64, Option<String>), String> {
        let fa = self.ask("FA;")?;
        let hz = fa.strip_prefix("FA").and_then(|d| d.trim().parse::<u64>().ok()).ok_or("unexpected answer to FA;")?;
        let md = self.ask("MD;").unwrap_or_default();
        let mode = md.strip_prefix("MD").and_then(|d| d.chars().next()).and_then(kenwood_mode).map(String::from);
        Ok((hz, mode))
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
        CatSettings::Kenwood { port, baud } => {
            let p = serialport::new(port, *baud)
                .timeout(Duration::from_millis(100))
                .open()
                .map_err(|e| format!("{port}: {e}"))?;
            Ok(Box::new(Kenwood { port: p }))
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
