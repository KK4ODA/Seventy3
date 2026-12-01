<img src="assets/icon/seventy3-128.png" width="72" alt="Seventy3 icon" align="right">

# Seventy3

A panadapter, waterfall and CAT controller for the **Kenwood TS-480**, built
for working POTA. An RTL-SDR tapped onto the rig's **73.095 MHz first IF**
shows the band around the dial; the rig's COM port does the tuning, mode
changes and PTT. The TS-480 still does all the receiving and transmitting.
Seventy3 shows you the band, steers the radio, and (with a DigiRig) plays
the rig's audio through the computer with Thetis-style noise reduction.

![Seventy3 in demo mode, 120 kHz of 20 m with POTA spots](docs/screenshot.png)

*Demo mode: simulated rig and band, so you can try it without hardware.*

**New to Seventy3?** The [Quick Start Guide](docs/Seventy3-Quick-Start.pdf)
(PDF, 6 pages) walks through setup step by step, with an everyday-use
reference and troubleshooting. It's ready to print or share, and it's also
attached to every [release](https://github.com/KK4ODA/Seventy3/releases/latest).

**Seventy3 Lite** brings the noise reduction, recording and Audio Lab to
any radio's receive audio, on Windows, Linux and macOS, without the IF tap:
see [`docs/lite.md`](docs/lite.md).

## What it does

- **Panadapter and waterfall centred on the dial.** Zoom from about 1.6 MHz
  down to 7.5 kHz (under 5 Hz resolution) by decimating the IF in software.
  The waterfall shows about 10 seconds of history at its fastest.
- **The waterfall stays aligned to RF as you tune.** Each line remembers the
  frequency it was captured at, so signals don't jump sideways when you QSY.
- **Click to tune.** For SSB a click puts the clicked signal in the middle of
  the passband (USB above the dial, LSB below). You can also drag the band,
  use the mouse wheel, or scroll over a digit of the frequency readout.
- **POTA spots** from `api.pota.app`, listed and drawn on the panadapter.
  Click either one to tune to the spot, mode included.
- **Transmit from the app.** Hold Space or click PTT; Esc always unkeys. A
  transmit timeout (3 minutes by default) unkeys a stuck PTT, and quitting or
  crashing sends `RX;` before the port closes. While transmitting, the
  waterfall pauses so your own signal on the IF tap doesn't smear the history.
- **Receive audio with noise reduction.** The rig's audio comes in through a
  DigiRig (or any USB sound card) and plays through the speakers, through a
  Thetis-style chain: noise blanker, audio filter, auto-notch, AGC and four
  noise reducers: **NR1** (WDSP's LMS), **NR2** (WDSP's EMNR spectral NR,
  checked sample for sample against the original), **NR3** (RNNoise) and
  **NR4** (libspecbleach). NR2 and NR4 are tuned on real 80 m audio for a
  smooth background without "musical" chirping (`tools/nr-bench`). Muted
  while you transmit.
- **Recording library.** Record the receive audio before and after noise
  reduction (or the sound card's raw samples, or the IF tap as IQ), with the
  frequency, mode and radio settings stored alongside; save the last minute
  after the fact; label recordings and mark noise, speech and clicks for
  tuning noise reduction later. See [`docs/recordings.md`](docs/recordings.md).
- **Tune button** for an external antenna tuner: drops to 20 W (adjustable)
  in AM, sends a carrier for up to 10 s, then restores your power and mode.
- **Calibration** for the RTL-SDR's crystal error and the rig's offsets.
  *Calibrate all modes* steps the rig through AM, USB, LSB, CW, FM and FSK on
  a known carrier (WWV, CHU) and corrects each mode's offset, so LSB and CW
  signals line up with the passband. Fine adjustment by click, arrow keys or
  ±1/10/100 Hz buttons.
- **Transmit-safe receiver.** The RTL-SDR's gain drops to minimum while
  transmitting or tuning, so your own signal on the IF tap doesn't overload it.
- **Band memory**, DSP filter passband overlay, auto-levelling colour scale,
  four colour palettes, peak hold.
- **Signed automatic updates.** Seventy3 checks for a new version daily and
  installs it with one click (never while you're transmitting).

## Status

Version 0.3.0. The panadapter, CAT control and receive audio have been used
on a real TS-480 with an RTL-SDR on the IF tap. New in 0.3: recording and
the recording library, measuring and tuning noise reduction (`s73`), the
Audio Lab, NR profiles, and Seventy3 Lite for Windows, Linux and macOS.
These are covered by automated tests and have run on simulated sound cards
and the built-in simulator, **but not yet on real hardware**: reports of
how they behave with real radios and sound cards are welcome.

## Hardware

```
 TS-480 first IF (73.095 MHz) ──▶ RTL-SDR ──USB──▶ laptop ◀──USB-serial── TS-480 COM port
 TS-480 data port (audio) ──▶ DigiRig ──USB──▶ laptop ──▶ speakers   (optional)
```

- **IF tap.** Take the tap through a DC-blocking capacitor and enough
  isolation (a buffer amplifier, or at least a series resistor) that the
  RTL-SDR doesn't load the rig's IF. The tap can carry a strong signal while
  you transmit. If Seventy3 shows *ADC overload*, lower the RF gain or add
  attenuation.
- **CAT.** The TS-480's DB-9 COM connector, usually through a USB-to-serial
  adapter. Set the rig's COM speed in menu 56 and pick the same baud rate in
  Seventy3.
- **RTL-SDR.** Any R820T/R828D dongle. A TCXO model (1 ppm) needs less
  recalibration as it warms up. With a strong IF tap, overload from about
  20 dB of gain is normal.
- **Audio (optional).** A DigiRig or similar USB sound-card interface on the
  rig's data port. Seventy3 picks the USB sound card for input automatically,
  never the laptop's own microphone, and never sends audio back to the USB
  card unless you choose it, so it can't trigger VOX.

### Windows setup

1. Install the WinUSB driver for the RTL-SDR once, with
   [Zadig](https://zadig.akeo.ie/): *Options → List All Devices*, choose
   **Bulk-In, Interface (Interface 0)**, select **WinUSB**, and click
   *Replace Driver*. (Skip this if SDR#, SDR++ or HDSDR already work with the
   dongle.)
2. Download `seventy3.exe` from the
   [latest release](https://github.com/KK4ODA/Seventy3/releases/latest), put
   it in a folder you can write to (for example `Documents\Seventy3`, not
   `Program Files`, so it can update itself), and run it. No installer is
   needed. Windows may warn that the program is from an unknown publisher:
   choose *More info → Run anyway*.
3. On the welcome screen choose **Set up my TS-480** and pick the CAT port,
   or **Try the demo**.

## First run on real hardware

1. **CAT.** The status bar should show *TS-480 on COMx*. If it says the rig
   isn't answering, check the baud rate and try *RTS on/off* in
   Settings → Rig (CAT). If the rig keys up when Seventy3 opens the port,
   turn RTS and DTR off.
2. **Waterfall direction.** Tune the rig up a few kHz. Signals should move
   left across the panadapter. If they move right, untick *IF is mirrored* in
   Settings → IF receiver.
3. **Calibrate.** Tune to WWV/CHU (or any carrier on a known frequency),
   click **Calibrate**, enter the carrier's frequency, and click
   **Calibrate all modes**.
4. **Gain.** Raise the RF gain until the noise floor lifts off the bottom of
   the spectrum, then back off if *ADC overload* appears.
5. **Audio.** Click **Audio** in the toolbar. Settings → Audio shows the
   devices in use and the input level; aim for peaks of −20 to −10 dBFS.

## Updates

Seventy3 looks for a new release at startup and once a day (Settings →
About turns this off or checks now). When one is available, a bar offers
*Update and restart*. Every release's file list is signed with the project's
Ed25519 key, and Seventy3 checks that signature and the SHA-256 of the
download before replacing itself, so it installs nothing that didn't come
from this project's release workflow. The previous version is kept as
`seventy3.old.exe` until the new one starts. Releasing is described in
[docs/releasing.md](docs/releasing.md).

## Controls

| Action | Does |
|---|---|
| Click on panadapter | Tune there (SSB: signal centred in the passband) |
| Click a spot label or list row | Tune to the spot and set its mode |
| Drag on panadapter | Slide the band |
| Mouse wheel | Tune by the step (Settings → Tuning), Shift for 10× |
| Ctrl + wheel, `+` / `−` | Zoom in / out |
| `←` / `→` | Tune by the step |
| Scroll over a frequency digit | Change that digit |
| Double-click the frequency | Type a frequency (`14.285`, `14285`, `14285000`) |
| Hold Space | Transmit (can be turned off) |
| Esc | Stop transmitting or tuning, always |
| `←` / `→` with Calibrate open | Nudge the display 10 Hz (Shift 100, Ctrl 1) |

## How it works

The TS-480 up-converts everything it receives to 73.095 MHz using a local
oscillator above the signal, so the dial frequency always sits at the IF
centre and the spectrum there is **mirrored**: a station 1 kHz above the dial
appears 1 kHz below 73.095 MHz. `apps/seventy3/src/dsp/ifmap.rs` captures that mapping and
the calibration.

The RTL-SDR is tuned about 150 kHz above the IF so its DC spike lands away
from the dial. Each block of samples then goes through DC removal, a frequency shift
that puts the dial at 0 Hz, un-mirroring, a cascade of halfband decimators
for zoom, and a Blackman-Harris windowed FFT with 50 % overlap. The output is
spectrum frames whose axis is simply "Hz from the dial"
(`apps/seventy3/src/dsp/spectrum.rs`).

Receive audio runs on its own thread (`crates/s73-audio`): the input sound card's
samples are resampled to 48 kHz and processed in 10 ms blocks (noise
blanker → band-pass → auto-notch → NR → AGC), then resampled to the output
card's rate. A slow control loop trims that resampler so the two cards'
clocks can't drift the delay or starve the output. The DSP chain and the noise
reducers are in `crates/s73-dsp`, shared with the `s73` command-line tool, so
recordings processed offline sound exactly as they would live. NR2 is a port of WDSP's
`emnr.c`, NR1 and the auto-notch of `anr.c` and `anf.c`; `tools/wdsp-reference/`
builds the original C and compares them sample by sample.

The rig thread (`apps/seventy3/src/rig/`) polls `IF;` ten times a second, coalesces rapid
tuning commands, and owns the transmit safety rules. The demo uses the same
code paths with a simulated TS-480 (`apps/seventy3/src/rig/sim.rs`) and a synthetic IF made
of voice, CW, FT8 and carrier signals (`apps/seventy3/src/sdr/synth.rs`).

The repository is a Cargo workspace ([ADR-0002](docs/adr/0002-workspace-and-shared-crates.md)):
`crates/s73-dsp` (DSP, NR, parameter registry, profiles), `crates/s73-audio`
(sound cards), `crates/s73-eval` (WAV and offline tooling), `apps/seventy3`
(this app) and `apps/s73-cli` (the `s73` tool). Design notes are in
[`docs/design/`](docs/design/) and decisions in [`docs/adr/`](docs/adr/).

## Building

Requires Rust 1.88 or newer and a C compiler (for libspecbleach). On Linux,
install the ALSA headers (`libasound2-dev`).

```bash
cargo run --release -- --demo
```

```bash
cargo test --workspace
```

The `s73` tool processes recordings with the same engine and checks NR
profiles (parameters: [`docs/nr-parameters.md`](docs/nr-parameters.md)):

```bash
cargo run --release -p s73-cli -- process --profile factory:ssb-nr2 --in in.wav --out out.wav
```

and manages the recording library (`s73 recording list|import|repair|suggest`,
see [`docs/recordings.md`](docs/recordings.md)).

Settings are saved to `%APPDATA%\Seventy3\config\settings.json`; the log is
`%LOCALAPPDATA%\Seventy3\data\seventy3.log` (`SEVENTY3_LOG=trace` logs every
CAT command). If the window doesn't appear on an older graphics driver, start
with `seventy3.exe --opengl`.

## License

Seventy3 is free software: you can redistribute it and/or modify it under the
terms of the GNU General Public License as published by the Free Software
Foundation, either version 3 of the License, or (at your option) any later
version. See [LICENSE](LICENSE). It comes with no warranty. The noise
reduction includes code from WDSP, libspecbleach, PFFFT and RNNoise; see
[THIRD_PARTY.md](THIRD_PARTY.md).

## Roadmap

- Logging (ADIF export, POTA hunter log) and worked-before marking on spots
- SSB voice keyer: record a CQ and play it through the sound-card interface
- Self-spotting to POTA when activating
- Sharing the rig with WSJT-X and loggers (a rigctld-compatible CAT server)
- Click-to-tune for VFO B / split
