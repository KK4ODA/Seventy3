<img src="assets/icon/seventy3-128.png" width="72" alt="Seventy3 icon" align="right">

# Seventy3

A panadapter, waterfall and CAT controller for the **Kenwood TS-480**, built
for working POTA. An RTL-SDR tapped onto the rig's **73.095 MHz first IF**
shows the band around the dial; the rig's COM port does the tuning, mode
changes and PTT. The TS-480 still does all the receiving and transmitting.
Seventy3 shows you the band, steers the radio, and (with a DigiRig) plays
the rig's audio through the computer with Thetis-style noise reduction.

The noise reduction is also available for any radio. Three programs are
released together:

| | What it's for | Runs on |
|---|---|---|
| **Seventy3** | The TS-480 with an RTL-SDR on its IF: panadapter, waterfall, CAT control, POTA spots, and the rig's receive audio with noise reduction | Windows |
| **Seventy3 Lite** | Any radio's receive audio: the same noise reduction, recording, library and Audio Lab, without the IF tap | Windows, Linux, macOS |
| **`s73`** | The command line: process, measure and tune noise reduction on recordings, with the same DSP engine | Windows, Linux, macOS |

![Seventy3 in demo mode: 240 kHz of 20 m with the band plan, POTA spots on the panadapter and in the list](docs/screenshot.png)

*Seventy3 in demo mode: a simulated rig and band, so you can try it without hardware.*

**New to Seventy3?** The [Quick Start Guide](docs/Seventy3-Quick-Start.pdf)
(PDF, 7 pages) walks through setup step by step, with an everyday-use
reference and troubleshooting. It's ready to print or share, and it's also
attached to every [release](https://github.com/KK4ODA/Seventy3/releases/latest).

## Downloads

Everything is on the [latest release](https://github.com/KK4ODA/Seventy3/releases/latest).
There are no installers: each program is a single file.

| File | |
|---|---|
| `seventy3.exe` | Seventy3 for Windows (64-bit) |
| `seventy3-lite.exe` | Seventy3 Lite for Windows (64-bit) |
| `Seventy3-Lite-x86_64.AppImage` | Seventy3 Lite for Linux (x86-64; Ubuntu 22.04 or newer, or similar) |
| `Seventy3-Lite-macOS.zip` | Seventy3 Lite for macOS 11 or later (Apple silicon and Intel) |
| `s73.exe`, `s73-linux-x86_64`, `s73-macos` | The `s73` tool for each system |
| `Seventy3-Quick-Start.pdf` | The Quick Start Guide for Seventy3 |
| `release.json`, `release.json.sig` | The signed list of the files and their SHA-256, which the updaters check |

## Status

Version 0.4.4. The panadapter, CAT control and receive audio have been used
on a real TS-480 with an RTL-SDR on the IF tap. New in 0.3: recording and
the recording library, measuring and tuning noise reduction (`s73`), the
Audio Lab, NR profiles, and Seventy3 Lite for Windows, Linux and macOS.
New in 0.4: transmitting from the laptop headset, with VOX, a voice keyer
and QSO recording, in Seventy3 and (if you turn it on) in Lite.
These are covered by automated tests and have run on simulated sound cards
and the built-in simulator, **but not yet on real hardware**: reports of
how they behave with real radios and sound cards are welcome. What changed
in each version is in the [changelog](CHANGELOG.md).

## What Seventy3 does

- **Panadapter and waterfall centred on the dial.** Zoom from about 1.6 MHz
  down to 7.5 kHz (under 5 Hz resolution) by decimating the IF in software.
  The waterfall shows about 10 seconds of history at its fastest.
- **The waterfall stays aligned to RF as you tune.** Each line remembers the
  frequency it was captured at, so signals don't jump sideways when you QSY,
  and the part that comes into view as you tune is already filled: a wider,
  coarser history (eight times the span) is kept underneath.
- **Click to tune.** For SSB a click puts the clicked signal in the middle of
  the passband (USB above the dial, LSB below). You can also drag the band,
  use the mouse wheel, or scroll over a digit of the frequency readout.
- **POTA spots** from `api.pota.app`, listed and drawn on the panadapter.
  Click either one to tune to the spot, mode included.
- **Band plan strip** above the spectrum, showing where each US licence
  class may operate.
- **Stays inside your privileges.** Set your licence class (Settings >
  Display) and Seventy3 won't key the rig (PTT, VOX, the voice keyer or a
  tune) where your class may not transmit the rig's mode, counting the whole
  signal, split and XIT. Tune out of your privileges while transmitting and
  it unkeys. POTA spots you can't answer are faded, with the frequency
  struck through in red. Lite has the same check (Settings > Transmit).
- **Transmit from the app.** Hold Space or click PTT; Esc always unkeys. A
  transmit timeout (3 minutes by default) unkeys a stuck PTT, and quitting or
  crashing sends `RX;` before the port closes. While transmitting, the
  waterfall pauses so your own signal on the IF tap doesn't smear the history.
- **Talk through the laptop headset.** The headset microphone goes to the
  rig through the DigiRig (PTT keys with `TX1;`, audio from the data port),
  with a voice filter, compressor and limiter, VOX, a four-message voice
  keyer on F1 to F4 that can repeat your CQ, a quiet monitor of yourself,
  and **QSO rec** for both sides of a contact. See
  [`docs/headset.md`](docs/headset.md).
- **Receive audio with noise reduction.** The rig's audio comes in through a
  DigiRig (or any USB sound card) and plays through the speakers, with the
  noise reduction, recording and tuning tools described
  [below](#noise-reduction-recording-and-tuning). Muted while you transmit.
  Seventy3 can also record the IF tap as IQ alongside the audio.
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

## Noise reduction, recording and tuning

These are in both Seventy3 and Seventy3 Lite, and share one library of
recordings and profiles (in `Documents/Seventy3`).

- **A Thetis-style receive chain**: noise blanker, audio filter, auto-notch,
  AGC and four noise reducers: **NR1** (WDSP's LMS), **NR2** (WDSP's EMNR
  spectral NR, checked sample for sample against the original), **NR3**
  (RNNoise, by default with NR2 as a voice guard) and **NR4** (libspecbleach). NR2 and
  NR4 are tuned on real 80 m audio for a smooth background without "musical"
  chirping (`tools/nr-bench`). By default noise reduction switches off in
  FSK, where RTTY decoders do better without it.
- **NR profiles**: complete, versioned sets of settings. The factory
  profiles are SSB (NR2), SSB gentle (NR4), SSB neural (NR3 + voice guard),
  SSB Thetis NR2 and Bypass. Save your own, compare any two, roll back to an
  earlier version, and have the profile chosen by band and mode. Every
  parameter is listed in [`docs/nr-parameters.md`](docs/nr-parameters.md).
- **Recording.** REC records the receive audio before and after noise
  reduction, sample-aligned (or the sound card's raw samples, or only what
  you hear), with the frequency, mode, radio settings and every DSP setting
  stored alongside. **Last min** saves the minute before you pressed it.
  Recording never makes the audio wait for the disk, and survives a crash
  with at most a second lost. See [`docs/recordings.md`](docs/recordings.md).
- **Recording library**: search and filter, play a recording as recorded or
  through the current noise reduction, and mark stretches (noise only,
  speech, CW, impulse noise) on the waveform or have them suggested. Drop
  WAV files on the window to import them.
- **Audio Lab**: a stretch of a recording as it is and through two
  settings, switched instantly at the same place and matched for loudness,
  with spectrograms and measures. Edit settings and hear the change within
  a fraction of a second, run a blind A/B test, save the result as a
  profile. See [`docs/audio-lab.md`](docs/audio-lab.md).
- **Tuning with your recordings**: the tuning wizard tunes a profile on the
  recordings you've marked, then tells you whether it is better on
  recordings it wasn't tuned on. Or it prepares a package for an AI coding
  agent and takes the agent's profile back. See
  [`docs/ai-tuning.md`](docs/ai-tuning.md).
- **`s73`** does all of this from the command line, with the same engine
  (checked bit for bit against the apps): `process` and `batch` recordings
  through a profile, `eval` profiles on your recordings (noise removed,
  speech kept, musical noise, and STOI, ESTOI and SI-SDR when there is a
  clean reference), `mix` test sets from clean speech and your band noise,
  `optimise` a profile for an objective, and manage profiles and recordings.
  See [`docs/evaluation.md`](docs/evaluation.md).

## Seventy3 Lite

![Seventy3 Lite playing a weak 80 m SSB station through NR2, with the live spectrogram of the output](docs/lite-screenshot.png)

Seventy3 Lite runs the noise reduction on **any radio's receive audio**: a
USB sound card interface (DigiRig, SignaLink and the like), the radio's own
USB audio, a line input, or a WAV file. It has input and output meters, a
big **BYPASS** (or hold Space) that plays the unprocessed audio in step with
the processed, a live spectrogram, REC and Last min, and the Library, Audio
Lab and profiles. Optional read-only CAT (Kenwood, Elecraft and Yaesu
serial, including the FT-817/818/857/897, Hamlib `rigctld`, or flrig) adds
the frequency and mode to recordings and chooses profiles by band and mode. Lite never changes the radio's
settings, and it transmits only if you turn that on (Settings > Transmit): then it keys the radio through the
DigiRig's RTS line or CAT, and has the same headset transmit, VOX, voice keyer and QSO rec as Seventy3.

Download the file for your system from the table above. Lite isn't signed
with a paid certificate, so each system asks once whether you trust it;
[`docs/lite.md`](docs/lite.md) shows what to click on Windows, Linux and
macOS, and how to set up CAT and the loopback test.

## Seventy3 hardware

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
`seventy3.old.exe` until the new one starts.

Seventy3 Lite updates itself the same way on Windows and as a Linux
AppImage. On macOS it tells you when a new version is out and links to it.
Releasing is described in [docs/releasing.md](docs/releasing.md).

## Seventy3 controls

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

## Documentation

- [Quick Start Guide](docs/Seventy3-Quick-Start.pdf): setting up Seventy3
  and the TS-480, everyday use, troubleshooting
- [Seventy3 Lite](docs/lite.md): first start on each system, CAT, the
  loopback test, where files are kept
- [Recordings](docs/recordings.md): recording, the library, and the
  recording file format
- [Audio Lab](docs/audio-lab.md): comparing settings by ear
- [Evaluating and tuning noise reduction](docs/evaluation.md): `s73`'s
  datasets, measures, objectives and optimiser
- [Tuning with your recordings and an AI agent](docs/ai-tuning.md): the
  tuning wizard and its packages
- [NR parameters](docs/nr-parameters.md): every DSP setting, its range and
  its effect
- [Releasing](docs/releasing.md): the release workflow and signing
- [Design notes](docs/design/) and [decisions](docs/adr/)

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
reducers are in `crates/s73-dsp`, shared by both apps and the `s73` tool, so
recordings processed offline sound exactly as they would live. NR2 is a port of WDSP's
`emnr.c`, NR1 and the auto-notch of `anr.c` and `anf.c`; `tools/wdsp-reference/`
builds the original C and compares them sample by sample.

The rig thread (`apps/seventy3/src/rig/`) polls `IF;` ten times a second, coalesces rapid
tuning commands, and owns the transmit safety rules. The demo uses the same
code paths with a simulated TS-480 (`apps/seventy3/src/rig/sim.rs`) and a synthetic IF made
of voice, CW, FT8 and carrier signals (`apps/seventy3/src/sdr/synth.rs`).

The repository is a Cargo workspace ([ADR-0002](docs/adr/0002-workspace-and-shared-crates.md)):

| Path | |
|---|---|
| `crates/s73-dsp` | The DSP chain, the noise reducers, the parameter registry and profiles |
| `crates/s73-audio` | Sound cards and the live engine: recording, playback, bypass |
| `crates/s73-eval` | WAV files, recordings and the library, metrics, datasets, the optimiser |
| `crates/s73-ui` | Windows both apps share: Library, Audio Lab, profiles, tuning wizard |
| `crates/s73-app` | Signed updates and logging |
| `apps/seventy3` | Seventy3 |
| `apps/seventy3-lite` | Seventy3 Lite |
| `apps/s73-cli` | The `s73` tool |

## Building

Requires Rust 1.88 or newer and a C compiler (for libspecbleach and
RNNoise). On Linux, install the ALSA headers (`libasound2-dev`); on macOS,
the Xcode command line tools.

Seventy3 in demo mode:

```bash
cargo run --release -- --demo
```

Seventy3 Lite:

```bash
cargo run --release -p seventy3-lite
```

The tests:

```bash
cargo test --workspace
```

The `s73` tool, for example processing a recording through a factory
profile:

```bash
cargo run --release -p s73-cli -- process --profile factory:ssb-nr2 --in in.wav --out out.wav
```

`tools/package/appimage.sh` packages Lite as an AppImage on Linux, and
`tools/package/macos-app.sh` builds the macOS app and `s73` for both kinds
of Mac.

Seventy3's settings are saved to `%APPDATA%\Seventy3\config\settings.json`;
the log is `%LOCALAPPDATA%\Seventy3\data\seventy3.log` (`SEVENTY3_LOG=trace`
logs every CAT command). If the window doesn't appear on an older graphics
driver, start with `seventy3.exe --opengl` (Lite takes `--opengl` too).
Lite's files are listed in [`docs/lite.md`](docs/lite.md#where-things-are).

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
