//! Rig control: a background thread that owns the CAT port, keeps a snapshot
//! of the rig's state up to date by polling, and applies commands from the UI.
//!
//! Transmit safety is enforced here rather than in the UI:
//! * a transmit timeout unkeys the rig after a configurable time;
//! * with a licence class set, the rig is keyed only where that class may
//!   transmit the rig's mode, and unkeyed if it's tuned out while keyed;
//! * dropping the [`RigHandle`] (normal exit or a panic unwinding through the
//!   UI) sends `RX;` before the port is closed.

pub mod protocol;
pub mod serial;
pub mod sim;

use std::io;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use protocol::{Answer, Mode, cmd};

use crate::bandplan::{self, Emission, LicenceClass, Signal};

/// A byte stream to the rig: a serial port, or the simulator.
pub trait Transport: Send {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()>;
    /// Returns the bytes available now, waiting a few milliseconds at most.
    /// `Ok(0)` means nothing arrived in that time.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
}

/// Opens the transport. Called on the rig thread, again after each failure.
pub type Opener = Box<dyn FnMut() -> io::Result<Box<dyn Transport>> + Send>;

/// Called whenever the rig state changes, to wake the UI.
pub use s73_app::Notify;

#[derive(Debug, Clone)]
pub struct RigOptions {
    /// How often to read the rig's status.
    pub poll_interval: Duration,
    /// Unkey automatically after this long in transmit. `None` disables it.
    pub tx_timeout: Option<Duration>,
}

impl Default for RigOptions {
    fn default() -> Self {
        RigOptions { poll_interval: Duration::from_millis(100), tx_timeout: Some(Duration::from_secs(180)) }
    }
}

/// What the UI knows about the rig.
#[derive(Debug, Clone, Default)]
pub struct RigState {
    /// The port is open and the rig has answered recently.
    pub connected: bool,
    /// Value answered to `ID;` (20 for a TS-480).
    pub rig_id: Option<u16>,
    /// Receive frequency, Hz. Zero until the first status answer.
    pub freq_hz: u64,
    pub freq_b_hz: Option<u64>,
    pub mode: Option<Mode>,
    pub split: bool,
    pub rit_on: bool,
    pub xit_on: bool,
    pub rit_xit_hz: i32,
    /// The rig reports it is transmitting (from any source: our PTT, the
    /// microphone's PTT, a foot switch...).
    pub transmitting: bool,
    /// Seventy3 has keyed the rig and not yet unkeyed it.
    pub ptt_engaged: bool,
    /// When Seventy3 keyed the rig.
    pub ptt_since: Option<Instant>,
    /// The transmit timeout unkeyed the rig. Cleared by the next PTT.
    pub tx_timed_out: bool,
    /// Why the last PTT was refused, if it was. Cleared by the next PTT.
    pub ptt_error: Option<String>,
    /// A tune carrier is on the air (or about to be).
    pub tuning: bool,
    /// Why the last tune didn't happen, if it didn't.
    pub tune_error: Option<String>,
    pub high_cut: Option<u8>,
    pub low_cut: Option<u8>,
    pub power_w: Option<u16>,
    /// Receive settings (AGC, NR, NB, preamp...) from the last
    /// `read_settings`; "unknown" where the rig didn't answer.
    pub settings: std::collections::BTreeMap<String, String>,
    /// When the last `read_settings` finished.
    pub settings_read: Option<Instant>,
    /// Most recent problem, for the status bar.
    pub error: Option<String>,
    /// Your licence class. When set, Seventy3 keys the rig (PTT, VOX, the
    /// keyer, a tune) only inside its privileges.
    pub licence: Option<LicenceClass>,
}

impl RigState {
    /// The frequency the rig transmits on: VFO B in split, plus any XIT.
    /// `None` in split until VFO B has been read.
    pub fn tx_hz(&self) -> Option<u64> {
        let base = if self.split { self.freq_b_hz? } else { self.freq_hz };
        let hz = if self.xit_on { (base as i64 + i64::from(self.rit_xit_hz)).max(0) as u64 } else { base };
        (hz > 0).then_some(hz)
    }

    /// Why your licence doesn't allow transmitting now, if it doesn't: in
    /// the rig's mode, or as a carrier for a tune. Always `None` with no
    /// licence set.
    pub fn privilege_refusal(&self, tune: bool) -> Option<String> {
        let class = self.licence?;
        let Some(hz) = self.tx_hz() else {
            return Some(
                "The rig hasn't reported its transmit frequency yet, so your privileges can't be checked".into(),
            );
        };
        let emission = if tune { Emission::Cw } else { self.mode.map_or(Emission::Phone, emission_of) };
        bandplan::check(class, Signal::at(hz, emission)).err()
    }

    pub fn passband(&self) -> Option<protocol::Passband> {
        self.mode.map(|m| protocol::passband(m, self.high_cut, self.low_cut))
    }
}

/// What the rig sends in `mode` when keyed.
pub fn emission_of(mode: Mode) -> Emission {
    match mode {
        Mode::Lsb => Emission::Lsb,
        Mode::Usb => Emission::Usb,
        Mode::Cw | Mode::CwR => Emission::Cw,
        Mode::Fm => Emission::Fm,
        Mode::Am => Emission::Am,
        Mode::Fsk | Mode::FskR => Emission::Data,
    }
}

/// Where the rig takes its transmit audio from when Seventy3 keys it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum TxSource {
    /// The microphone on the rig's front panel (`TX0;`).
    #[default]
    RigMic,
    /// The data port, fed by the computer's sound card (`TX1;`): the
    /// laptop headset and the voice keyer.
    DataPort,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RigCommand {
    SetFreq(u64),
    SetMode(Mode),
    Ptt(bool),
    /// Where the next PTT takes its audio from. A tune always uses `TX0;`.
    SetTxSource(TxSource),
    /// Key a steady low-power carrier for an antenna tuner: switch to
    /// `mode`, drop to `power_w`, transmit for at most `duration`, then put
    /// the power and mode back.
    Tune {
        power_w: u16,
        mode: Mode,
        duration: Duration,
    },
    /// End a tune early (also restores power and mode).
    TuneStop,
    /// Read the receive settings once (for recording metadata).
    ReadSettings,
    Shutdown,
}

/// Handle to the rig thread. Dropping it unkeys the rig and stops the thread.
pub struct RigHandle {
    tx: Sender<RigCommand>,
    state: Arc<Mutex<RigState>>,
    thread: Option<JoinHandle<()>>,
}

impl RigHandle {
    pub fn spawn(opener: Opener, options: RigOptions, notify: Notify) -> RigHandle {
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(Mutex::new(RigState::default()));
        let thread_state = state.clone();
        let thread = std::thread::Builder::new()
            .name("rig".into())
            .spawn(move || run(opener, rx, thread_state, options, notify))
            .expect("spawn rig thread");
        RigHandle { tx, state, thread: Some(thread) }
    }

    pub fn state(&self) -> RigState {
        lock(&self.state).clone()
    }

    pub fn send(&self, command: RigCommand) {
        // The thread only stops when told to, so a send can't fail while
        // the handle is alive.
        let _ = self.tx.send(command);
    }

    pub fn set_freq(&self, hz: u64) {
        self.send(RigCommand::SetFreq(hz));
    }

    pub fn set_mode(&self, mode: Mode) {
        self.send(RigCommand::SetMode(mode));
    }

    pub fn ptt(&self, on: bool) {
        self.send(RigCommand::Ptt(on));
    }

    /// Your licence class; `None` turns the privilege check off.
    pub fn set_licence(&self, licence: Option<LicenceClass>) {
        let mut s = lock(&self.state);
        if s.licence != licence {
            s.licence = licence;
            if licence.is_none() && s.ptt_error.as_deref().is_some_and(|e| e.contains("privileges")) {
                s.ptt_error = None;
            }
        }
    }

    pub fn set_tx_source(&self, source: TxSource) {
        self.send(RigCommand::SetTxSource(source));
    }

    /// A handle that can only key and unkey, for other threads (VOX).
    pub fn ptt_switch(&self) -> PttSwitch {
        PttSwitch(self.tx.clone())
    }

    pub fn tune(&self, power_w: u16, mode: Mode, duration: Duration) {
        self.send(RigCommand::Tune { power_w, mode, duration });
    }

    pub fn tune_stop(&self) {
        self.send(RigCommand::TuneStop);
    }

    /// Reads AGC, NR, NB, preamp, attenuator, RF and AF gain; the answers
    /// land in `state().settings`.
    pub fn read_settings(&self) {
        self.send(RigCommand::ReadSettings);
    }
}

/// Keys and unkeys the rig from another thread.
#[derive(Clone)]
pub struct PttSwitch(Sender<RigCommand>);

impl PttSwitch {
    pub fn ptt(&self, on: bool) {
        let _ = self.0.send(RigCommand::Ptt(on));
    }
}

impl Drop for RigHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(RigCommand::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock(state: &Mutex<RigState>) -> MutexGuard<'_, RigState> {
    // A poisoned lock only means another thread panicked mid-update; the
    // snapshot is still usable.
    state.lock().unwrap_or_else(|e| e.into_inner())
}

const RECONNECT_DELAY: Duration = Duration::from_secs(3);
/// A read command with no answer after this long is abandoned.
const ANSWER_TIMEOUT: Duration = Duration::from_millis(500);
/// How long polling pauses after `TX0;` to hear whether it was rejected.
const TX0_VERDICT_WAIT: Duration = Duration::from_millis(300);
/// With no answers at all for this long, the rig is shown as disconnected.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(3);

enum Exit {
    Shutdown,
    Lost(io::Error),
}

fn run(mut opener: Opener, rx: Receiver<RigCommand>, state: Arc<Mutex<RigState>>, options: RigOptions, notify: Notify) {
    loop {
        match opener() {
            Ok(transport) => {
                lock(&state).error = None;
                notify();
                let mut session = Session::new(transport, &state, &options, &notify);
                match session.run(&rx) {
                    Exit::Shutdown => return,
                    Exit::Lost(e) => {
                        log::warn!("CAT port lost: {e}");
                        let mut s = lock(&state);
                        s.connected = false;
                        s.ptt_engaged = false;
                        s.error = Some(format!("CAT port: {e}"));
                    }
                }
            }
            Err(e) => {
                let mut s = lock(&state);
                s.connected = false;
                s.error = Some(format!("Can't open CAT port: {e}"));
            }
        }
        notify();
        // Wait before retrying, but stay responsive to shutdown.
        let deadline = Instant::now() + RECONNECT_DELAY;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match rx.recv_timeout(left) {
                Ok(RigCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
                // PTT and tuning requests are meaningless with no rig; drop them.
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => break,
            }
        }
    }
}

/// Read commands polled in rotation. `IF` carries most of what we need.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Query {
    Id,
    Status,
    FreqB,
    HighCut,
    LowCut,
    Power,
    /// One of `cmd::SETTINGS`.
    Setting(usize),
}

impl Query {
    fn command(self) -> &'static str {
        match self {
            Query::Setting(i) => cmd::SETTINGS[i].1,
            Query::Id => cmd::READ_ID,
            Query::Status => cmd::READ_STATUS,
            Query::FreqB => cmd::READ_FREQ_B,
            Query::HighCut => cmd::READ_HIGH_CUT,
            Query::LowCut => cmd::READ_LOW_CUT,
            Query::Power => cmd::READ_POWER,
        }
    }
}

struct Session<'a> {
    port: Box<dyn Transport>,
    state: &'a Mutex<RigState>,
    options: &'a RigOptions,
    notify: &'a Notify,
    rx_buf: Vec<u8>,
    /// The read command awaiting an answer, and when it was sent.
    pending: Option<(Query, Instant)>,
    next_poll: Instant,
    poll_count: u64,
    last_heard: Option<Instant>,
    /// When the frequency/mode was last set by us. Status answers to queries
    /// sent before then are stale for those fields.
    last_freq_set: Option<Instant>,
    last_mode_set: Option<Instant>,
    /// The last command written, for attributing a `?;`.
    last_written: Option<(String, Instant)>,
    /// `TX0;` was rejected; key with plain `TX;` instead.
    plain_tx: bool,
    /// `TX0;` was just sent and polling is held off briefly, so that a `?;`
    /// arriving now can only be the rig's verdict on it.
    tx0_probe: Option<Instant>,
    /// `TX1;` was just sent: a `?;` now means the rig can't transmit from
    /// the data port.
    tx1_probe: Option<Instant>,
    tx_source: TxSource,
    ptt: bool,
    ptt_since: Option<Instant>,
    tune: Option<TuneJob>,
    /// Settings still to read (indices into `cmd::SETTINGS`).
    settings_to_read: std::collections::VecDeque<usize>,
}

/// A tune in progress.
struct TuneJob {
    power_w: u16,
    restore_mode: Option<Mode>,
    restore_power: Option<u16>,
    duration: Duration,
    phase: TunePhase,
}

enum TunePhase {
    /// Asked the rig for its power setting (to restore later).
    AwaitPower(Instant),
    /// Carrier on the air until this time.
    Keyed(Instant),
}

/// Give up on a tune if the rig doesn't report its power within this time.
const TUNE_POWER_WAIT: Duration = Duration::from_millis(1500);

impl<'a> Session<'a> {
    fn new(port: Box<dyn Transport>, state: &'a Mutex<RigState>, options: &'a RigOptions, notify: &'a Notify) -> Self {
        Session {
            port,
            state,
            options,
            notify,
            rx_buf: Vec::with_capacity(256),
            pending: None,
            next_poll: Instant::now(),
            poll_count: 0,
            last_heard: None,
            last_freq_set: None,
            last_mode_set: None,
            last_written: None,
            plain_tx: false,
            tx0_probe: None,
            tx1_probe: None,
            tx_source: TxSource::RigMic,
            ptt: false,
            ptt_since: None,
            tune: None,
            settings_to_read: std::collections::VecDeque::new(),
        }
    }

    fn run(&mut self, rx: &Receiver<RigCommand>) -> Exit {
        // Quiet the rig's unsolicited reports, then identify it.
        if let Err(e) = self.write(cmd::AUTO_INFO_OFF) {
            return Exit::Lost(e);
        }
        if let Err(e) = self.query(Query::Id) {
            return Exit::Lost(e);
        }
        let mut buf = [0u8; 256];
        loop {
            // 1. Commands from the UI. Consecutive tuning requests are
            //    coalesced so a fast-spinning wheel can't back up the port.
            let mut freq = None;
            let mut mode = None;
            let mut ptt = None;
            let mut tune = None;
            let mut tune_stop = false;
            loop {
                match rx.try_recv() {
                    Ok(RigCommand::SetFreq(hz)) => freq = Some(hz),
                    Ok(RigCommand::SetMode(m)) => mode = Some(m),
                    Ok(RigCommand::Ptt(false)) if self.tune.is_some() => tune_stop = true,
                    Ok(RigCommand::Ptt(on)) => ptt = Some(on),
                    Ok(RigCommand::SetTxSource(src)) => self.tx_source = src,
                    Ok(RigCommand::Tune { power_w, mode, duration }) => tune = Some((power_w, mode, duration)),
                    Ok(RigCommand::TuneStop) => tune_stop = true,
                    Ok(RigCommand::ReadSettings) => self.settings_to_read = (0..cmd::SETTINGS.len()).collect(),
                    Ok(RigCommand::Shutdown) | Err(TryRecvError::Disconnected) => {
                        self.unkey_for_exit();
                        return Exit::Shutdown;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
            let result = self
                .apply_tune(tune, tune_stop)
                .and_then(|_| if self.tune.is_some() { Ok(()) } else { self.apply_ptt(ptt) })
                .and_then(|_| if self.tune.is_some() { Ok(()) } else { self.apply_mode(mode) })
                .and_then(|_| self.apply_freq(freq))
                .and_then(|_| self.check_tx_timeout())
                .and_then(|_| self.check_privileges())
                .and_then(|_| self.check_tune())
                .and_then(|_| self.poll());
            if let Err(e) = result {
                return Exit::Lost(e);
            }

            // 2. Whatever the rig sent.
            match self.port.read(&mut buf) {
                Ok(0) => {}
                Ok(n) => self.receive(&buf[..n]),
                Err(e) => return Exit::Lost(e),
            }

            // 3. Notice a rig that stopped answering (powered off, cable out).
            let silent = self.last_heard.is_none_or(|t| t.elapsed() > SILENCE_TIMEOUT);
            let mut s = lock(self.state);
            if silent && s.connected {
                s.connected = false;
                s.error = Some("Rig not answering".into());
                drop(s);
                (self.notify)();
            } else if silent && s.error.is_none() {
                s.error = Some("Waiting for the rig to answer".into());
            }
        }
    }

    fn write(&mut self, command: &str) -> io::Result<()> {
        log::trace!("CAT > {command}");
        self.port.write_all(command.as_bytes())?;
        self.last_written = Some((command.to_owned(), Instant::now()));
        Ok(())
    }

    fn query(&mut self, q: Query) -> io::Result<()> {
        self.write(q.command())?;
        self.pending = Some((q, Instant::now()));
        Ok(())
    }

    fn apply_freq(&mut self, freq: Option<u64>) -> io::Result<()> {
        let Some(hz) = freq else { return Ok(()) };
        let hz = hz.clamp(protocol::MIN_FREQ_HZ, protocol::MAX_FREQ_HZ);
        self.write(&cmd::set_freq_a(hz))?;
        self.last_freq_set = Some(Instant::now());
        lock(self.state).freq_hz = hz;
        (self.notify)();
        // Confirm promptly.
        self.next_poll = Instant::now();
        Ok(())
    }

    fn apply_mode(&mut self, mode: Option<Mode>) -> io::Result<()> {
        let Some(m) = mode else { return Ok(()) };
        self.write(&cmd::set_mode(m))?;
        self.last_mode_set = Some(Instant::now());
        lock(self.state).mode = Some(m);
        (self.notify)();
        self.next_poll = Instant::now();
        Ok(())
    }

    fn apply_ptt(&mut self, ptt: Option<bool>) -> io::Result<()> {
        let Some(on) = ptt else { return Ok(()) };
        if on && !self.ptt && self.tune.is_none() {
            let refusal = lock(self.state).privilege_refusal(false);
            if let Some(why) = refusal {
                log::warn!("PTT refused: {why}");
                lock(self.state).ptt_error = Some(why);
                (self.notify)();
                return Ok(());
            }
        }
        if on {
            if self.tx_source == TxSource::DataPort && self.tune.is_none() {
                self.write(cmd::TX_DATA)?;
                self.tx1_probe = Some(Instant::now());
            } else if self.plain_tx {
                self.write(cmd::TX_PLAIN)?;
            } else {
                self.write(cmd::TX_MIC)?;
                self.tx0_probe = Some(Instant::now());
            }
            self.ptt = true;
            self.ptt_since = Some(Instant::now());
        } else {
            self.write(cmd::RX)?;
            self.ptt = false;
            self.ptt_since = None;
        }
        let mut s = lock(self.state);
        s.ptt_engaged = self.ptt;
        s.ptt_since = self.ptt_since;
        if on {
            s.tx_timed_out = false;
            s.ptt_error = None;
        }
        drop(s);
        (self.notify)();
        self.next_poll = Instant::now();
        Ok(())
    }

    /// Starts or stops a tune.
    fn apply_tune(&mut self, start: Option<(u16, Mode, Duration)>, stop: bool) -> io::Result<()> {
        if stop && self.tune.is_some() {
            return self.finish_tune();
        }
        let Some((power_w, mode, duration)) = start else { return Ok(()) };
        if self.tune.is_some() || self.ptt {
            return Ok(());
        }
        let refusal = lock(self.state).privilege_refusal(true);
        if let Some(why) = refusal {
            log::warn!("Tune refused: {why}");
            lock(self.state).tune_error = Some(why);
            (self.notify)();
            return Ok(());
        }
        let restore_mode = lock(self.state).mode;
        if restore_mode != Some(mode) {
            self.apply_mode(Some(mode))?;
        }
        // AM carrier power tops out at 25 W on the TS-480.
        let power_w = if mode == Mode::Am { power_w.min(25) } else { power_w }.max(5);
        self.tune = Some(TuneJob {
            power_w,
            restore_mode,
            restore_power: None,
            duration,
            phase: TunePhase::AwaitPower(Instant::now()),
        });
        {
            let mut s = lock(self.state);
            s.tuning = true;
            s.tune_error = None;
        }
        (self.notify)();
        // The answer (Answer::Power) moves the tune on to keying.
        self.write(cmd::READ_POWER)
    }

    /// Called when the rig reports its power while a tune waits for it.
    fn tune_got_power(&mut self, watts: u16) -> io::Result<()> {
        let Some(job) = &mut self.tune else { return Ok(()) };
        if !matches!(job.phase, TunePhase::AwaitPower(_)) {
            return Ok(());
        }
        job.restore_power = Some(watts);
        let (power, duration) = (job.power_w, job.duration);
        job.phase = TunePhase::Keyed(Instant::now() + duration);
        self.write(&cmd::set_power(power))?;
        log::info!("Tune: {power} W carrier for up to {duration:?}");
        self.apply_ptt(Some(true))
    }

    fn check_tune(&mut self) -> io::Result<()> {
        let Some(job) = &self.tune else { return Ok(()) };
        match job.phase {
            TunePhase::AwaitPower(since) if since.elapsed() > TUNE_POWER_WAIT => {
                log::warn!("Tune cancelled: the rig didn't report its power");
                self.finish_tune()?;
                lock(self.state).tune_error = Some("The rig didn't report its power; tune cancelled".into());
                (self.notify)();
                Ok(())
            }
            TunePhase::Keyed(until) if Instant::now() >= until => self.finish_tune(),
            _ => Ok(()),
        }
    }

    /// Unkeys, then puts the power and mode back as they were.
    fn finish_tune(&mut self) -> io::Result<()> {
        let Some(job) = self.tune.take() else { return Ok(()) };
        if self.ptt {
            self.apply_ptt(Some(false))?;
        }
        if let Some(w) = job.restore_power {
            self.write(&cmd::set_power(w))?;
        }
        if let Some(m) = job.restore_mode {
            self.apply_mode(Some(m))?;
        }
        lock(self.state).tuning = false;
        (self.notify)();
        Ok(())
    }

    /// Unkeys if the rig has been tuned (or switched to a mode) outside
    /// your privileges while Seventy3 has it keyed.
    fn check_privileges(&mut self) -> io::Result<()> {
        if !self.ptt {
            return Ok(());
        }
        let tune = self.tune.is_some();
        let Some(why) = lock(self.state).privilege_refusal(tune) else { return Ok(()) };
        log::warn!("Unkeying: {why}");
        if tune {
            self.finish_tune()?;
            lock(self.state).tune_error = Some(why);
        } else {
            self.apply_ptt(Some(false))?;
            lock(self.state).ptt_error = Some(why);
        }
        (self.notify)();
        Ok(())
    }

    fn check_tx_timeout(&mut self) -> io::Result<()> {
        let (Some(limit), Some(since)) = (self.options.tx_timeout, self.ptt_since) else {
            return Ok(());
        };
        if since.elapsed() < limit {
            return Ok(());
        }
        log::warn!("Transmit timeout after {limit:?}; unkeying");
        if self.tune.is_some() {
            self.finish_tune()?;
        } else {
            self.apply_ptt(Some(false))?;
        }
        lock(self.state).tx_timed_out = true;
        (self.notify)();
        Ok(())
    }

    fn poll(&mut self) -> io::Result<()> {
        if let Some(sent) = self.tx1_probe {
            if sent.elapsed() < TX0_VERDICT_WAIT {
                return Ok(());
            }
            self.tx1_probe = None;
        }
        if let Some(sent) = self.tx0_probe {
            if sent.elapsed() < TX0_VERDICT_WAIT {
                return Ok(());
            }
            self.tx0_probe = None;
        }
        if let Some((q, sent)) = self.pending {
            if sent.elapsed() < ANSWER_TIMEOUT {
                return Ok(());
            }
            self.pending = None;
            if let Query::Setting(i) = q {
                self.setting_unknown(i);
            }
        }
        // Settings reads go first, one at a time, between status polls.
        if let Some(i) = self.settings_to_read.pop_front() {
            return self.query(Query::Setting(i));
        }
        let now = Instant::now();
        if now < self.next_poll {
            return Ok(());
        }
        self.next_poll = now + self.options.poll_interval;
        self.poll_count += 1;
        let ssb = lock(self.state).mode.is_some_and(Mode::is_ssb);
        // IF every time; the slower-changing settings now and then.
        let q = match self.poll_count % 20 {
            5 if ssb => Query::HighCut,
            10 if ssb => Query::LowCut,
            15 => Query::FreqB,
            0 if self.poll_count.is_multiple_of(100) => Query::Power,
            _ => Query::Status,
        };
        self.query(q)
    }

    fn setting_unknown(&mut self, i: usize) {
        let mut s = lock(self.state);
        s.settings.insert(cmd::SETTINGS[i].0.to_string(), "unknown".into());
        if self.settings_to_read.is_empty() {
            s.settings_read = Some(Instant::now());
        }
    }

    /// Splits incoming bytes into `;`-terminated frames and applies them.
    fn receive(&mut self, bytes: &[u8]) {
        self.rx_buf.extend_from_slice(bytes);
        while let Some(end) = self.rx_buf.iter().position(|&b| b == b';') {
            let frame: Vec<u8> = self.rx_buf.drain(..=end).collect();
            let text = String::from_utf8_lossy(&frame[..frame.len() - 1]).into_owned();
            log::trace!("CAT < {text};");
            self.apply_answer(protocol::parse(&text));
        }
        // A rig that never sends ';' (wrong baud rate) mustn't grow this forever.
        if self.rx_buf.len() > 1024 {
            self.rx_buf.clear();
        }
    }

    fn apply_answer(&mut self, answer: Answer) {
        let query = self.pending.take();
        if matches!(answer, Answer::CommError | Answer::Other(_)) {
            // Not an answer to our query; keep waiting for it.
            self.pending = query;
        }
        if matches!(answer, Answer::Other(_)) {
            // Usually line noise from a wrong baud rate; say so if nothing
            // valid has been heard yet.
            if self.last_heard.is_none() {
                lock(self.state).error = Some("Unrecognized data from the rig. Check the baud rate.".into());
            }
            return;
        }
        let now = Instant::now();
        self.last_heard = Some(now);
        let query_sent = query.map(|(_, t)| t);
        let stale = |set: Option<Instant>| match (set, query_sent) {
            (Some(set), Some(sent)) => sent < set,
            (Some(set), None) => now.duration_since(set) < ANSWER_TIMEOUT,
            _ => false,
        };
        let freq_stale = stale(self.last_freq_set);
        let mode_stale = stale(self.last_mode_set);

        let mut s = lock(self.state);
        let was_connected = s.connected;
        s.connected = true;
        if was_connected != s.connected || s.error.is_some() {
            s.error = None;
        }
        match answer {
            Answer::Id(id) => {
                s.rig_id = Some(id);
                if id != protocol::TS480_ID {
                    log::warn!("Rig identifies as ID{id:03}, not a TS-480 (ID020)");
                }
            }
            Answer::Status(st) => {
                if !freq_stale {
                    s.freq_hz = st.freq_hz;
                }
                if !mode_stale {
                    s.mode = st.mode.or(s.mode);
                }
                s.split = st.split;
                s.rit_on = st.rit_on;
                s.xit_on = st.xit_on;
                s.rit_xit_hz = st.rit_xit_hz;
                s.transmitting = st.transmitting;
            }
            Answer::FreqA(hz) => {
                if !freq_stale {
                    s.freq_hz = hz;
                }
            }
            Answer::FreqB(hz) => s.freq_b_hz = Some(hz),
            Answer::Mode(m) => {
                if !mode_stale {
                    s.mode = Some(m);
                }
            }
            Answer::HighCut(i) => s.high_cut = Some(i),
            Answer::LowCut(i) => s.low_cut = Some(i),
            Answer::Setting(key, value) => {
                s.settings.insert(key.to_string(), value);
                if self.settings_to_read.is_empty() {
                    s.settings_read = Some(now);
                }
            }
            Answer::Power(w) => {
                s.power_w = Some(w);
                if self.tune.is_some() {
                    drop(s);
                    if let Err(e) = self.tune_got_power(w) {
                        log::warn!("Tune: {e}");
                    }
                    (self.notify)();
                    return;
                }
            }
            Answer::Rejected if matches!(query, Some((Query::Setting(_), _))) => {
                drop(s);
                if let Some((Query::Setting(i), _)) = query {
                    self.setting_unknown(i);
                }
                (self.notify)();
                return;
            }
            Answer::Rejected => {
                let last = self.last_written.as_ref().map(|(c, _)| c.as_str());
                if self.tx1_probe.take().is_some() {
                    // No data-port transmit: unkey rather than send a dead
                    // carrier from the front-panel mic.
                    log::warn!("TX1; rejected; the rig can't transmit from the data port");
                    s.ptt_error =
                        Some("The rig refused TX1; (transmit from the data port), which headset transmit needs".into());
                    drop(s);
                    if self.ptt {
                        let _ = self.apply_ptt(Some(false));
                    }
                    (self.notify)();
                    return;
                }
                if self.tx0_probe.take().is_some() {
                    // Some firmware only knows plain TX;. Retry with it.
                    log::info!("TX0; rejected, falling back to TX;");
                    self.plain_tx = true;
                    drop(s);
                    if self.ptt {
                        let _ = self.write(cmd::TX_PLAIN);
                    }
                    (self.notify)();
                    return;
                }
                log::debug!("Rig rejected {last:?}");
            }
            Answer::CommError | Answer::Other(_) => {}
        }
        drop(s);
        (self.notify)();
    }

    /// Best effort: never leave the rig keyed when Seventy3 stops.
    fn unkey_for_exit(&mut self) {
        if self.tune.is_some() {
            // Unkeys and restores power and mode.
            let _ = self.finish_tune();
        }
        let keyed = self.ptt || lock(self.state).ptt_engaged;
        if keyed {
            log::info!("Unkeying before exit");
            let _ = self.write(cmd::RX);
            let mut s = lock(self.state);
            s.ptt_engaged = false;
            s.ptt_since = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sim::{SimRig, SimShared};
    use super::*;
    use std::sync::atomic::Ordering;

    fn sim_handle(options: RigOptions) -> (RigHandle, Arc<SimShared>) {
        let shared = Arc::new(SimShared::new(14_285_000));
        let s = shared.clone();
        let opener: Opener = Box::new(move || Ok(Box::new(SimRig::new(s.clone())) as Box<dyn Transport>));
        (RigHandle::spawn(opener, options, Arc::new(|| {})), shared)
    }

    fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !cond() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn fast() -> RigOptions {
        RigOptions { poll_interval: Duration::from_millis(10), tx_timeout: None }
    }

    #[test]
    fn connects_and_reads_status() {
        let (rig, _shared) = sim_handle(fast());
        wait_for("status", || {
            let s = rig.state();
            s.connected && s.freq_hz == 14_285_000 && s.rig_id == Some(protocol::TS480_ID)
        });
        assert_eq!(rig.state().mode, Some(Mode::Usb));
    }

    #[test]
    fn reads_the_receive_settings_once() {
        let (rig, _shared) = sim_handle(fast());
        wait_for("connect", || rig.state().connected);
        assert!(rig.state().settings_read.is_none());
        rig.read_settings();
        wait_for("settings", || rig.state().settings_read.is_some());
        let s = rig.state().settings;
        assert_eq!(s.len(), cmd::SETTINGS.len());
        assert_eq!(s["preamp"], "on");
        assert_eq!(s["attenuator"], "off");
        assert_eq!(s["nr"], "off");
        assert_eq!(s["rf_gain"], "255");
        assert_eq!(s["af_gain"], "100");
        assert_eq!(s["agc"], "005");
        assert_eq!(s["beat_cancel"], "unknown", "the simulator rejects BC;");
        // Polling carries on afterwards.
        rig.set_freq(7_100_000);
        wait_for("retune", || rig.state().freq_hz == 7_100_000);
    }

    #[test]
    fn tunes_and_changes_mode() {
        let (rig, shared) = sim_handle(fast());
        wait_for("connect", || rig.state().connected);
        rig.set_freq(7_185_000);
        rig.set_mode(Mode::Lsb);
        // Optimistic update is immediate-ish; the rig itself must follow.
        wait_for("rig retuned", || shared.freq_hz.load(Ordering::Relaxed) == 7_185_000);
        wait_for("mode", || rig.state().mode == Some(Mode::Lsb));
        assert_eq!(rig.state().freq_hz, 7_185_000);
    }

    #[test]
    fn rig_side_tuning_is_reflected() {
        let (rig, shared) = sim_handle(fast());
        wait_for("connect", || rig.state().connected);
        // Someone turns the big knob.
        shared.freq_hz.store(14_300_000, Ordering::Relaxed);
        wait_for("knob", || rig.state().freq_hz == 14_300_000);
    }

    #[test]
    fn ptt_keys_and_unkeys() {
        let (rig, shared) = sim_handle(fast());
        wait_for("connect", || rig.state().connected);
        rig.ptt(true);
        wait_for("tx", || shared.transmitting.load(Ordering::Relaxed));
        wait_for("tx reported", || rig.state().transmitting);
        assert!(rig.state().ptt_engaged);
        rig.ptt(false);
        wait_for("rx", || !shared.transmitting.load(Ordering::Relaxed));
        wait_for("rx reported", || !rig.state().transmitting);
    }

    #[test]
    fn keys_only_inside_your_privileges() {
        let (rig, shared) = sim_handle(fast());
        wait_for("connect", || rig.state().connected);
        rig.set_licence(Some(LicenceClass::General));
        rig.set_mode(Mode::Usb);
        // 14.200 USB: Extra and Advanced only.
        rig.set_freq(14_200_000);
        wait_for("tuned", || rig.state().freq_hz == 14_200_000 && rig.state().mode == Some(Mode::Usb));
        rig.ptt(true);
        wait_for("refused", || rig.state().ptt_error.is_some());
        assert!(rig.state().ptt_error.unwrap().contains("outside General privileges"));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!shared.transmitting.load(Ordering::Relaxed));
        assert!(!rig.state().ptt_engaged);
        // A tune is a CW carrier: General has no CW below 14.025 either.
        rig.set_freq(14_010_000);
        wait_for("tuned low", || rig.state().freq_hz == 14_010_000);
        rig.tune(10, Mode::Am, Duration::from_secs(5));
        wait_for("tune refused", || rig.state().tune_error.is_some());
        assert!(!shared.transmitting.load(Ordering::Relaxed));
        // 14.285 USB is General phone: keys.
        rig.set_freq(14_285_000);
        wait_for("tuned back", || rig.state().freq_hz == 14_285_000);
        rig.ptt(true);
        wait_for("tx", || shared.transmitting.load(Ordering::Relaxed));
        assert!(rig.state().ptt_error.is_none());
        // Tuned out of the segment while keyed: unkeyed, and told why.
        rig.set_freq(14_150_000);
        wait_for("unkeyed", || !shared.transmitting.load(Ordering::Relaxed));
        wait_for("why", || rig.state().ptt_error.is_some());
        assert!(!rig.state().ptt_engaged);
        // No licence, no check.
        rig.set_licence(None);
        assert!(rig.state().ptt_error.is_none());
        rig.ptt(true);
        wait_for("tx anywhere", || shared.transmitting.load(Ordering::Relaxed));
        rig.ptt(false);
    }

    #[test]
    fn transmit_frequency_follows_split_and_xit() {
        let mut s = RigState { freq_hz: 14_285_000, licence: Some(LicenceClass::General), ..RigState::default() };
        s.mode = Some(Mode::Usb);
        assert_eq!(s.tx_hz(), Some(14_285_000));
        assert!(s.privilege_refusal(false).is_none());
        s.split = true;
        assert_eq!(s.tx_hz(), None, "VFO B not read yet");
        assert!(s.privilege_refusal(false).is_some());
        s.freq_b_hz = Some(14_200_000);
        assert!(s.privilege_refusal(false).is_some(), "transmits on VFO B");
        s.split = false;
        s.xit_on = true;
        s.rit_xit_hz = -62_000;
        assert_eq!(s.tx_hz(), Some(14_223_000));
        assert!(s.privilege_refusal(false).is_some(), "XIT moves it below 14.225");
        assert!(s.privilege_refusal(true).is_some(), "General has nothing at 14.223, not even CW");
        s.rit_xit_hz = -57_000;
        assert!(s.privilege_refusal(false).is_none(), "14.228 USB is General phone");
    }

    #[test]
    fn tx_timeout_unkeys() {
        let (rig, shared) = sim_handle(RigOptions {
            poll_interval: Duration::from_millis(10),
            tx_timeout: Some(Duration::from_millis(150)),
        });
        wait_for("connect", || rig.state().connected);
        rig.ptt(true);
        wait_for("tx", || shared.transmitting.load(Ordering::Relaxed));
        wait_for("timeout", || !shared.transmitting.load(Ordering::Relaxed));
        let s = rig.state();
        assert!(s.tx_timed_out);
        assert!(!s.ptt_engaged);
    }

    #[test]
    fn dropping_the_handle_unkeys() {
        let (rig, shared) = sim_handle(fast());
        wait_for("connect", || rig.state().connected);
        rig.ptt(true);
        wait_for("tx", || shared.transmitting.load(Ordering::Relaxed));
        drop(rig);
        assert!(!shared.transmitting.load(Ordering::Relaxed));
    }

    #[test]
    fn falls_back_to_plain_tx() {
        let shared = Arc::new(SimShared::new(14_285_000));
        shared.reject_tx0.store(true, Ordering::Relaxed);
        let s = shared.clone();
        let opener: Opener = Box::new(move || Ok(Box::new(SimRig::new(s.clone())) as Box<dyn Transport>));
        let rig = RigHandle::spawn(opener, fast(), Arc::new(|| {}));
        wait_for("connect", || rig.state().connected);
        rig.ptt(true);
        wait_for("tx via TX;", || shared.transmitting.load(Ordering::Relaxed));
        rig.ptt(false);
        wait_for("rx", || !shared.transmitting.load(Ordering::Relaxed));
    }

    #[test]
    fn headset_keys_from_the_data_port_and_tune_from_the_mic() {
        let (rig, shared) = sim_handle(fast());
        wait_for("connect", || rig.state().connected);
        rig.set_tx_source(TxSource::DataPort);
        rig.ptt(true);
        wait_for("tx", || shared.transmitting.load(Ordering::Relaxed));
        assert_eq!(shared.tx_param.load(Ordering::Relaxed), b'1');
        rig.ptt(false);
        wait_for("rx", || !shared.transmitting.load(Ordering::Relaxed));
        // A tune carrier never comes from the data port.
        rig.tune(20, Mode::Am, Duration::from_millis(100));
        wait_for("tune", || shared.transmitting.load(Ordering::Relaxed));
        assert_eq!(shared.tx_param.load(Ordering::Relaxed), b'0');
        wait_for("tune over", || !rig.state().tuning);
        // And back to the rig's mic.
        rig.set_tx_source(TxSource::RigMic);
        rig.ptt(true);
        wait_for("tx", || shared.transmitting.load(Ordering::Relaxed));
        assert_eq!(shared.tx_param.load(Ordering::Relaxed), b'0');
        rig.ptt(false);
    }

    #[test]
    fn a_rig_without_data_port_transmit_unkeys() {
        let (rig, shared) = sim_handle(fast());
        shared.reject_tx1.store(true, Ordering::Relaxed);
        wait_for("connect", || rig.state().connected);
        rig.set_tx_source(TxSource::DataPort);
        rig.ptt(true);
        wait_for("unkeyed with an error", || {
            let s = rig.state();
            !s.ptt_engaged && s.ptt_error.as_deref().is_some_and(|e| e.contains("TX1"))
        });
        assert!(!shared.transmitting.load(Ordering::Relaxed));
    }

    #[test]
    fn ptt_switch_keys_from_another_thread() {
        let (rig, shared) = sim_handle(fast());
        wait_for("connect", || rig.state().connected);
        let sw = rig.ptt_switch();
        std::thread::spawn(move || sw.ptt(true)).join().unwrap();
        wait_for("tx", || shared.transmitting.load(Ordering::Relaxed));
        rig.ptt(false);
        wait_for("rx", || !shared.transmitting.load(Ordering::Relaxed));
    }

    fn sim_mode(shared: &SimShared) -> Mode {
        shared.mode()
    }

    #[test]
    fn tune_keys_low_power_carrier_then_restores() {
        let (rig, shared) = sim_handle(fast());
        wait_for("connect", || rig.state().connected && rig.state().mode == Some(Mode::Usb));
        rig.tune(20, Mode::Am, Duration::from_millis(400));
        wait_for("keyed", || shared.transmitting.load(Ordering::Relaxed));
        assert_eq!(sim_mode(&shared), Mode::Am);
        assert_eq!(shared.power_w.load(Ordering::Relaxed), 20);
        assert!(rig.state().tuning);
        // It ends by itself and puts everything back.
        wait_for("unkeyed", || !shared.transmitting.load(Ordering::Relaxed));
        wait_for("restored", || sim_mode(&shared) == Mode::Usb && shared.power_w.load(Ordering::Relaxed) == 100);
        wait_for("state", || !rig.state().tuning);
    }

    #[test]
    fn tune_stops_early_on_request_or_esc() {
        for stop_with_ptt in [false, true] {
            let (rig, shared) = sim_handle(fast());
            wait_for("connect", || rig.state().connected && rig.state().mode == Some(Mode::Usb));
            rig.tune(20, Mode::Am, Duration::from_secs(30));
            wait_for("keyed", || shared.transmitting.load(Ordering::Relaxed));
            if stop_with_ptt {
                rig.ptt(false); // what Esc sends
            } else {
                rig.tune_stop();
            }
            wait_for("unkeyed", || !shared.transmitting.load(Ordering::Relaxed));
            wait_for("restored", || sim_mode(&shared) == Mode::Usb && shared.power_w.load(Ordering::Relaxed) == 100);
        }
    }

    #[test]
    fn quitting_mid_tune_unkeys_and_restores() {
        let (rig, shared) = sim_handle(fast());
        wait_for("connect", || rig.state().connected && rig.state().mode == Some(Mode::Usb));
        rig.tune(20, Mode::Fm, Duration::from_secs(30));
        wait_for("keyed", || shared.transmitting.load(Ordering::Relaxed));
        drop(rig);
        assert!(!shared.transmitting.load(Ordering::Relaxed));
        assert_eq!(sim_mode(&shared), Mode::Usb);
        assert_eq!(shared.power_w.load(Ordering::Relaxed), 100);
    }

    #[test]
    fn tune_power_is_capped_in_am() {
        let (rig, shared) = sim_handle(fast());
        wait_for("connect", || rig.state().connected);
        rig.tune(50, Mode::Am, Duration::from_millis(300));
        wait_for("keyed", || shared.transmitting.load(Ordering::Relaxed));
        assert_eq!(shared.power_w.load(Ordering::Relaxed), 25);
        wait_for("done", || !rig.state().tuning);
    }

    #[test]
    fn open_failure_is_reported_and_retried() {
        let attempts = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let a = attempts.clone();
        let opener: Opener = Box::new(move || {
            a.fetch_add(1, Ordering::Relaxed);
            Err(io::Error::new(io::ErrorKind::NotFound, "COM9 not found"))
        });
        let rig = RigHandle::spawn(opener, fast(), Arc::new(|| {}));
        wait_for("error", || rig.state().error.is_some());
        let s = rig.state();
        assert!(!s.connected);
        assert!(s.error.unwrap().contains("COM9"));
        drop(rig); // must not hang in the retry wait
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
    }
}
