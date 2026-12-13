# Changelog

All notable changes to Seventy3 are listed here. The release workflow copies
each version's section into its GitHub release and into the signed update
manifest, so it is what the in-app "What's new" shows.

## [0.5.0] - 2026-12-13

### Added

- **Seventy3 and Lite won't transmit outside your licence privileges.**
  With your US licence class set (Seventy3: Settings > Display; Lite:
  Settings > Transmit), PTT, Space, VOX, the voice keyer and a tune are
  refused wherever your class may not send the radio's mode, and the PTT
  area says *Outside General privileges* (point at it for the reason and
  where on the band you can go). The whole signal has to fit: SSB takes
  2.8 kHz on its side of the dial, so a General on 40 m LSB can't key at
  7.176. Seventy3 also follows split and XIT, and unkeys if you tune out of
  your privileges while transmitting. The rig's own microphone PTT can't be
  stopped from the computer.
- **POTA spots you can't answer are marked**: faded, with the frequency
  struck through in red in the list and a red outline on the panadapter;
  the tooltip says why.
- The band plan now covers 2200 m and 630 m and the VHF, UHF and microwave
  bands to 24 GHz, for Lite on any radio.
- `seventy3 --settings [tab]` opens Settings at start, at a tab such as
  `transmit`.

### Fixed

- **Windows that didn't fit on a 13-inch laptop.** Settings now keeps its
  tabs in view and scrolls the page when it's taller than the main window
  (Headset TX, Audio). The main window, which opened at 1440x880 even on
  a smaller screen, now shrinks to the screen and opens maximized there.
  The Recordings, Audio Lab, profiles and tuning windows open no larger
  than the screen, with their bottom on screen.
- **Lite's Settings and other windows going behind the main window.**
  They now stay in front of it while you're using Lite, like a dialog,
  and go back to ordinary windows when you switch to another program.

## [0.4.4] - 2026-12-13

### Changed

- The **Headset** button on the headset row is now labelled **Headset TX**:
  it switches what you transmit with (the headset microphone or the
  radio's own), not where you hear the radio, which follows the headset
  on its own.

## [0.4.3] - 2026-12-13

### Fixed

- **"A sound card stopped (unplugged?)" every so often while receiving.**
  Windows reports a brief gap in a sound card's input (common with USB
  microphones and the DigiRig) as a glitch, and Seventy3 took any such
  report for the card going away: it closed and reopened every sound card,
  which also cut a recording or the QSO log short. Glitches are now
  ignored; only a card that really stops (unplugged, or taken over by
  Windows) is reopened.

## [0.4.2] - 2026-12-13

### Fixed

- **The headset just works.** On Automatic, the receive audio, the
  microphone and the monitor now go to the headset while one is connected
  and back to the laptop's speakers and microphone when it is unplugged,
  within a couple of seconds and without stopping the radio's audio or a
  recording. A transmission, a keyer message or a recording in progress is
  never interrupted: the microphone moves once it ends.
- A USB headset is no longer mistaken for the DigiRig. Many use the same
  chip and the same name ("USB Audio Device"); Seventy3 now goes by what
  Windows says the device is (headset, headphones, speakers), so Automatic
  never takes a headset for the radio's sound card, nor the radio's card
  for your speakers or microphone.
- The receive audio and the headset monitor no longer end up on different
  devices when both are on Automatic.

## [0.4.1] - 2026-12-12

### Changed

- The headset row is always on the main window: **Headset** switches the
  headset microphone on and off right there, next to **VOX**, the keyer
  buttons **F1** to **F4** and **↻ Repeat**, which are larger and easier to
  hit. A keyer button for a message not yet recorded says where to record
  it.

## [0.4.0] - 2026-12-12

### Added

- **Transmit from the laptop headset.** Seventy3 and Seventy3 Lite can send
  the headset microphone to the radio through the DigiRig (or any USB sound
  card on the radio's data input) while you hold Space, click PTT, or use
  VOX. The receive audio stays in the headset. In Seventy3, PTT keys the
  TS-480 with `TX1;` so it takes its audio from the data port; the rig's
  own microphone (`TX0;`) is still the default. See
  [`docs/headset.md`](docs/headset.md).
- **Transmit audio processing**: mic gain, a 300-2700 Hz voice filter
  (adjustable), a compressor for punch in a pileup, a limiter that never
  lets the level to the radio pass the setting you choose, and a TX meter.
- **VOX** with threshold, hang time and a short look-ahead, so the first
  syllable isn't lost while the radio switches. Esc turns VOX off; the
  transmit timeout turns it off too.
- **Voice keyer**: record up to four messages from the headset, listen to
  them in the headset, and send them with F1 to F4. ↻ repeats a call
  (CQ POTA) with a listening gap, and stops when someone answers (VOX,
  Space) or after a set number of calls.
- **Hear yourself**: a quiet monitor of your transmitted audio in the
  headset, if you want it.
- **QSO rec**: one WAV file of both sides of your contacts, what you heard
  after noise reduction and what you sent, in `Documents/Seventy3/QSOs`.
- **Seventy3 Lite can transmit**, if you turn it on in Settings > Transmit
  (it is off by default, and Lite never keys the radio otherwise): through
  the RTS or DTR line of a serial port (a DigiRig keys on RTS), or a CAT
  command for Kenwood/Elecraft, Yaesu, the FT-817 family, Hamlib rigctld
  and flrig. With transmit on, Space is PTT instead of bypass. A transmit
  timeout (3 minutes by default) unkeys a stuck PTT, and closing Lite
  unkeys the radio first.

## [0.3.6] - 2026-12-10

### Fixed

- Seventy3 Lite: Settings > About said a new version was available but had
  no way to install it; it now has **Install and restart** (or a download
  link where Lite can't replace itself), as the bar at the top of the
  window does. After installing, Lite restarts by itself, unless a
  recording is running. If an install fails, the bar says why instead of
  disappearing. On Linux, a copy not run as the AppImage now offers the
  download rather than an install that can't work.

## [0.3.5] - 2026-12-07

### Changed

- When you tune, the part of the waterfall that comes into view shows what
  was there, instead of staying black until new lines fill it. Seventy3
  now keeps a second, wider and coarser history (eight times the span, or
  everything the RTL-SDR receives at the widest zooms) under the zoomed
  one, matched to its noise floor, so turning the knob by up to a few spans
  never leaves a gap. It costs about 2 % of one processor core.

## [0.3.4] - 2026-12-06

### Fixed

- The toolbar's REC button could slide under Spots when the window was
  narrow or the display scaled up, and at the smallest window size the TUNE
  button covered the 10 m and 6 m buttons. Each row now measures what fits
  and hides the least-used controls first (all of them are in Settings
  too): the Hz/bin readout, the palette, Peak, Last min (also in REC's
  right-click menu now), the range, the volume slider; in the top row, the
  title, then the logo.
- When the POTA spots can't be fetched, the spots panel says why in plain
  words ("Can't reach pota.app: is the internet connection down?"), how
  old the spots shown are, and when it will try again. It retries after
  15 s, then less often, instead of waiting the full refresh interval. The
  full error is in the log.

## [0.3.3] - 2026-12-02

### Added

- Seventy3 Lite reads Yaesu radios (Settings > Radio, `docs/lite.md`):
  the text CAT of the FT-991/991A, FT-891, FT-710, FTDX10, FTDX101,
  FT-450/450D, FT-950, FT-2000 and FTDX1200/3000/5000, with an optional
  RTS/CTS handshake for radios whose CAT RTS setting is on; and the binary
  CAT of the FT-817, FT-818, FT-857 and FT-897.

### Changed

- Seventy3 Lite holds the CAT port's RTS and DTR lines low (Linux and
  macOS raised them when opening the port), so an interface that keys the
  radio on either can't transmit. While waiting for an answer it now skips
  messages the radio sends by itself (auto-information), and Settings >
  Radio no longer lists the serial ports on every frame.
- If Seventy3 or Seventy3 Lite crashes, the reason is now in its log file.

## [0.3.2] - 2026-12-01

### Fixed

- Windows: Seventy3 0.3.0 and 0.3.1, and Seventy3 Lite, opened console
  windows over and over and stopped responding, while the radio audio kept
  playing. They looked up the Documents folder with a command-line program
  several times a second; now they ask Windows once. If 0.3.0 or 0.3.1 is
  stuck, end `seventy3.exe` (or `seventy3-lite.exe`) in Task Manager, then
  download this version and put it in place of the old file.

## [0.3.1] - 2026-12-01

### Fixed

- Seventy3 Lite: while a WAV file plays, or a recording from the Library
  plays through the noise reduction, **BYPASS** (and holding Space) now
  plays it unprocessed and in step, as it does for the sound card; it did
  nothing before. The live spectrogram now shows the file as well; it
  stayed blank.

## [0.3.0] - 2026-12-01

### Added

- **Seventy3 Lite** (`docs/lite.md`): the noise reduction, recording,
  library, profiles and Audio Lab for any radio's receive audio (a USB sound
  card, the radio's own USB audio, a line input, or a WAV file), on
  Windows, Linux (AppImage) and macOS (Apple silicon and Intel). A compact
  window with input and output meters, the noise reducers with a depth
  control, a big bypass (or hold Space) that plays the unprocessed audio in
  step with the processed, REC and Last min, a live spectrogram; optional
  read-only CAT (Kenwood/Elecraft serial, Hamlib rigctld, flrig) for
  recording details and profiles by band and mode; a loopback test that
  finds the output feeding back into the input; signed updates.
- `s73` for Linux and macOS as well as Windows.
- **Recording.** REC in the toolbar records the receive audio into a library
  (Documents\Seventy3\Recordings): *paired* (the audio before and after noise
  reduction, sample-aligned, the default), *raw* (the sound card's own
  samples), *processed* (what you hear) or *IQ + audio* (the IF tap as IQ as
  well, 0 Hz at the dial). Each recording has a JSON sidecar with the
  frequency, mode, the radio's AGC/NR/NB/preamp/attenuator/RF gain, your
  station, the sound card and every DSP setting. Recording never makes the
  audio wait for the disk, survives a crash with at most a second lost, and
  stops cleanly when the disk is nearly full. **Last min** saves the minute
  before you pressed it. Details: `docs/recordings.md`.
- **Recording library** (toolbar > Library): search and filter, play
  recordings as recorded or through the current noise reduction, mark
  stretches (noise only, speech, CW, impulse noise, challenging, exclude)
  on the waveform or have them suggested, classes, ratings and notes. Drop
  WAV files on the window to import them.
- Input channel choice for stereo sound cards (Settings > Audio).
- `s73 recording list|import|repair|suggest`.
- **NR profiles in the app**: a profile menu beside the NR switch (a `*`
  marks changes since it was chosen) and a profile manager: save the
  current settings as a profile, update, rename, mark it for bands and
  modes, compare any two, roll back to any earlier version, delete, import
  by dropping a `.json` file on the window. Optionally switches profile by
  band and mode.
- **Measuring and tuning noise reduction** (`docs/evaluation.md`):
  - `s73 eval` scores profiles on your recording library or on mixture
    sets: noise removed, speech kept, musical noise (and a version that
    ignores residue far below the band noise), residual warble, level
    pumping, onset smearing, CW tone SNR, impulse peaks, delay, CPU; with
    clean references also STOI, ESTOI (and an SSB-band version), SI-SDR
    and log-spectral distance. Averages come with bootstrap intervals over
    recordings. Agrees with the 0.2.5 Python bench and with `pystoi`.
  - `s73 mix` builds test sets from clean speech and band noise you
    recorded, shaped by your receiver's passband and through a model of
    the TS-480's AGC.
  - `s73 optimise` tunes a profile for an objective (balanced, weak signal,
    maximum quiet, natural, CW, low latency): screening, then CMA-ES on the
    tuning set, the trade-offs found, and a check against the start on
    recordings it wasn't tuned on. Reproducible with a seed.
  - `s73 metrics` for one processed file against its clean original.
- **Tuning wizard** (Profiles > Tune with your recordings…;
  `docs/ai-tuning.md`): on the recordings marked for tuning, run the
  built-in optimiser with progress and a verdict on recordings it wasn't
  tuned on, or export a package for an AI coding agent: the dataset with
  fixed splits, the start profile, the schemas, the `s73` tool and a
  generated prompt, with the location and callsign only as you choose.
  Results come back by dropping the profile on the window; the profile
  manager shows where a profile came from and has Undo after Use.
- `s73 package`.
- **Audio Lab** (Library > Open in Lab; `docs/audio-lab.md`): a stretch of
  a recording as it is and through two settings, switched instantly at the
  same place, loudness-matched, with spectrograms and measures; settings
  edited live and heard within a fraction of a second; save as profile;
  export the whole recording (identical to `s73 process`); blind A/B test.

- **`s73`, a command-line tool** that processes recordings with exactly the
  DSP engine the app uses (checked bit for bit against 0.2.5), validates NR
  profiles and prints the parameter schema: `s73 process`, `s73 batch`,
  `s73 profile list|show|validate|diff|default`, `s73 schema`.
- **NR profiles and a parameter registry**: every DSP setting is defined once
  (type, unit, default, recommended range, hard limits, dependencies, effect),
  and profiles are versioned JSON documents, strictly validated. The
  parameter reference is in `docs/nr-parameters.md`. Factory profiles: SSB
  (NR2), SSB gentle (NR4), SSB neural (NR3 + voice guard), SSB Thetis NR2,
  Bypass.
- More of the DSP is adjustable through profiles: the noise blanker's
  isolation time, NR1 and auto-notch LMS settings, NR2's tuning constants and
  NR4's frame size (defaults unchanged).
- Noise reduction switches off in FSK (RTTY decoders do better without it);
  Settings > Audio > Data modes.

### Changed

- The code is now a workspace of shared crates (DSP, audio, offline tooling,
  shared windows, updates) and programs (Seventy3, Seventy3 Lite, `s73`).
  Processing is unchanged at 48 kHz.
- Sound cards that don't run at 48 kHz are converted with a windowed-sinc
  resampler (flat to 0.45 of the lower rate, aliases below -60 dB) in place
  of the cubic one; 48 kHz cards are untouched.
- The log keeps messages from all of Seventy3's parts (recording, the
  library, the engine), not only the app's.

## [0.2.5] - 2026-12-01

### Changed

- NR2 and NR4 are retuned on real 80 m SSB through a TS-480 and its AGC:
  clean speech mixed with recorded band noise and scored with PESQ, STOI,
  the composite speech-quality measures and a measure of "musical" noise
  (the chirping, "R2D2" background). The bench is in `tools/nr-bench`.
- NR2: the artifact filter now engages only on mostly-noise frames but
  smooths them over three times as many bins, the noisy power is averaged
  over neighbouring bins before the gains are worked out, and no gain goes
  below -21 dB. Against WDSP's constants: the musical noise drops by about
  three quarters, 1.5 dB more of the speech is kept, every speech-quality
  score is better, and 1.6 dB less noise is removed. Settings > Audio has
  an "NR2 floor" (lower is a quieter but chirpier background) and an
  "Original" switch for exactly Thetis's NR2.
- NR4: 46 ms frames instead of 20 ms and full smoothing by default: the
  musical noise drops by about two thirds, 2 dB more noise is removed, and
  every speech-quality score is better. Its delay is 92 ms (was 65 ms).
  Saved settings with NR4 smoothing at 0 % move to 100 % once.

## [0.2.4] - 2026-12-01

### Added

- An app icon ("73" over a spectrum trace) for the window, the taskbar and
  seventy3.exe, also shown in the top bar.
- The "ADC overload" warning is clickable: each click lowers the RF gain one
  step (from Auto, to manual just below the default) and says what it is.
- The broad hump of noise the rig's first IF puts around the dial (it stays
  put when you tune) is flattened out of the spectrum and waterfall. The
  shape is learned in a few seconds whenever the span is 60 kHz or wider
  and applied at every zoom. Settings > Display, on by default.

### Changed

- In SSB, clicking the waterfall now puts the carrier (the dial) where you
  click: click a signal's carrier edge and the voice lands in the
  passband. Centring the passband on the click is still in Settings >
  Tuning.

### Fixed

- NR3 still removed the speech of real SSB signals, strong ones included.
  Measured on a recording of a 40 m QSO: RNNoise took out all but a few
  words (the voiced parts came out 35 dB down). It recognises a voice by
  harmonics lined up on its pitch, and on HF they often aren't: being tuned
  15-20 Hz off, or multipath echo, is enough. NR3 now has a voice guard
  (Settings > Audio, on by default): NR2 runs alongside, and wherever NR2
  hears speech that RNNoise removed, NR2's output is used. On the
  recording the speech now comes through (1.3 dB down) and the background
  drops 17.5 dB, more than NR2's 14.4. NR3's delay is 90 ms with the
  guard.

- On a Windows PC in light mode, buttons turned white and some text (the
  span readout, for one) went black on the dark panels: the app followed
  the system's light theme. It now always uses its own dark theme.
- NR3's speech probability and pitch-helper use are available for
  diagnostics (`examples/nr_file.rs` runs a recording through each NR).

## [0.2.3] - 2026-12-01

### Fixed

- NR3 removed most of the speech on SSB. RNNoise recognises a voice partly
  by its pitch (85-250 Hz), and SSB audio usually has nothing below 300 Hz,
  so it took voices for noise. NR3 now rebuilds a pitch region from the
  voice's own harmonics when the audio has none, lets RNNoise hear it, and
  takes it out again afterwards: SSB-band voices come through within a few
  dB, with 25-35 dB less noise.
- NR3 is now RNNoise 0.2 with its large 2024 model, the same code and model
  as Thetis's NR3 (it was a Rust port of the 2017 original). Its delay is
  30 ms.
- Clicking a spot's callsign, park or frequency in the list didn't tune to
  it: the text was selectable and took the click. Spots now show a pointing
  hand and tune wherever you click.

### Added

- Band plan strip above the spectrum: US privileges for Extra, Advanced,
  General and Technician (FCC Part 97, including the 60 m rules in force
  from 13 February 2026), coloured by mode as on the ARRL chart. Your class
  (Settings > Display) is highlighted; point at a segment for details.
- NR2 "Noise post-processing", as in Thetis (Settings > Audio): puts back a
  little of the removed noise to smooth the background. Off by default, as
  in Thetis.

### Changed

- Quick Start Guide: the noise-reduction section describes each mode as it
  now behaves (and its delay), when to use ANF and NB, why AGC is off, and
  troubleshooting for distorted or chopped speech.

## [0.2.2] - 2026-11-30

Every receive-audio processor is now checked with real speech: clean speech
must come through intact, with the delay the processor reports, and noisy
speech must come out cleaner. That turned up two more faults.

### Fixed

- NR3 clipped the start of every word. Its input levelling (copied from
  Thetis's optional AGC mode) raised the gain quickly in each pause and
  lowered it slowly, so each new word went far past full scale. NR3 now uses
  a fixed gain, as Thetis does by default; RNNoise works across the whole
  range of input levels. Its delay is also reported correctly (20 ms, not
  10).
- The noise blanker cut up voiced speech: a voice is a train of glottal
  pulses, each well above the average, and the blanker took them for
  clicks. It now only blanks bursts with nothing else around them for
  13 ms, which leaves speech alone and still removes isolated clicks
  (fences, static crashes). It adds about 20 ms of delay while on.
- NR1 and the auto-notch were checked against WDSP's own code and match it
  sample for sample; NR4 needed no change.

## [0.2.1] - 2026-11-30

### Fixed

- NR2 sounded distorted, with a low warble after each sentence. WDSP's NR2
  only works on blocks of 256, 512 or 1024 samples, as Thetis always gives
  it; Seventy3 gave it 480, which made it drop and repeat bits of the audio
  every 20 ms or so. It now runs on 256-sample blocks (about 85 ms delay).
- NR2 now tracks the noise with its MMSE estimator by default. The TS-480's
  audio has been through the rig's AGC, so the noise dips while someone
  talks and comes back after; Thetis's default estimator (made for audio
  before any AGC) lagged that and let the noise through in pauses.
- Seventy3's own AGC is now off by default: on top of the rig's AGC it
  raised the noise in every pause. Both changes apply once to saved
  settings; you can turn either back on in Settings → Audio.

### Added

- While the per-mode display offsets haven't been measured, the status bar
  says so in SSB and CW and opens Calibrate with one click. (Until they are,
  LSB stations can appear beside the passband instead of in it.)

- Licence notices for all the Rust crates Seventy3 is built from
  (`THIRD_PARTY_CRATES.txt`, also shown in Settings → About), generated from
  `Cargo.lock` and checked by CI.

### Changed

- RNNoise (NR3) is now built without its command-line tool, which drops 89
  unneeded crates from the program.

## [0.2.0] - 2026-11-30

Changes from the first tests on a real TS-480.

### Added

- Receive audio: the rig's audio from a DigiRig (or any USB sound card)
  through the speakers, with a Thetis-style chain: noise blanker, audio
  filter, auto-notch, AGC and four noise reducers. NR1 and NR2 are ports of
  WDSP's LMS and EMNR (NR2 matches the original sample for sample), NR3 is
  RNNoise, and NR4 is libspecbleach. The speakers mute while transmitting.
  Toolbar: Audio, volume, NR, ANF, NB; everything else in Settings → Audio.
- Tune button for external antenna tuners: switches to AM (or FM), drops to
  20 W (adjustable), sends a carrier for up to 10 s, then restores your power
  and mode. A second click or Esc stops it.
- Calibrate all modes: steps the rig through AM, USB, LSB, CW, FM and FSK on
  a known carrier and corrects each mode's display offset.
- Fine adjustment of the IF centre: ±1/10/100 Hz buttons in Settings → IF
  receiver, and the arrow keys while the Calibrate window is open.
- Two more zoom steps, down to 7.5 kHz (under 5 Hz per bin).
- Quick Start Guide (PDF) in `docs/`, attached to every release.

### Fixed

- In LSB (and CW), signals were drawn a passband away from where the rig
  hears them. The TS-480 shifts its first LO by mode; Seventy3 now corrects
  for it per mode.
- The waterfall scrolled too slowly: it now shows about 10 seconds at Fast
  (20 s at Medium, 40 s at Slow).
- Transmitting overloaded the RTL-SDR: its gain now drops to minimum while
  transmitting or tuning and comes back on receive, and the overload warning
  stays hidden meanwhile.

## [0.1.0] - 2026-11-22

First release. Tested against the built-in TS-480 simulator; not yet tested
on a real TS-480 and RTL-SDR.

### Added

- Panadapter and waterfall of the TS-480's 73.095 MHz first IF from an
  RTL-SDR, centred on the dial, with zoom from about 1.6 MHz down to 30 kHz.
- The waterfall stays aligned to RF as you tune.
- CAT control over the TS-480's COM port: frequency, mode, band memory, and
  split, RIT and XIT display.
- Click, drag, mouse-wheel and keyboard tuning; SSB clicks centre the signal
  in the passband.
- Transmit from the app: PTT button or hold Space, Esc always unkeys, a
  transmit timeout, and unkey on exit or crash. The waterfall pauses while
  transmitting.
- POTA activator spots, listed and marked on the panadapter; click to tune.
- Calibration against a carrier on a known frequency.
- Demo mode with a simulated TS-480 and band.
- Signed automatic updates from GitHub releases.
