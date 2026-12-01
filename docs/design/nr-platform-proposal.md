# Seventy3 NR platform: technical design proposal

**Status:** reviewed; the design decisions are recorded in section 13.2
(2026-12-01). Nothing in this document is implemented yet.
**Covers:** native recording, NR profiles, offline evaluation and
optimisation, AI-assisted tuning, Audio Lab, and Seventy3 Lite.
**Baseline:** Seventy3 0.2.5 (commit `bb213ca`).
**Decision records:** [`docs/adr/`](../adr/), accepted 2026-12-01.

**Products.**
- **Seventy3** is the modified-TS-480 application: RTL-SDR on the
  73.095 MHz IF tap, panadapter, CAT control, and receive audio.
- **Seventy3 Lite** is for every *other* radio. It works only with the
  receive audio the radio provides. It has no IF tap, no RTL-SDR, no RF
  display and no transmit control.
- Everything that depends on the IF tap is **Seventy3 only**: IQ
  recording, the pre-AGC receive path, the panadapter and calibration.

---

## 0. Summary

### What exists today

Seventy3 already has most of the hard parts this project needs, though in
the wrong shape for it:

- **One DSP chain** (`audio::chain::Chain`, about 300 lines) that is pure,
  block-based (480 samples at 48 kHz) and deterministic. It has no
  dependence on the sound card, the UI or CAT.
- **Four NR algorithms.**
  - NR1 and the auto-notch are WDSP LMS ports.
  - NR2 is a WDSP EMNR port, checked sample by sample against the
    original C, plus the Seventy3 tuning from 0.2.5.
  - NR3 is RNNoise 0.2 with a voice guard.
  - NR4 is libspecbleach.
  - There is also a noise blanker, an audio band-pass and an AGC.
- **A real-time audio engine** (`audio::engine`, using cpal): its own DSP
  thread, drift control between two sound cards, meters, latency and load
  readouts, and reconnection.
- **An offline research bench** (`tools/nr-bench` and
  `examples/nr_bench.rs`). It mixes clean speech with real station noise
  through a simulated rig AGC, scores with PESQ, STOI, the composite
  measures and a musical-noise index, and was used to tune 0.2.5.
- **A signed updater** whose manifest already lists several files.

The gaps:
- Everything is one crate.
- The `ui::App` struct owns the rig, the SDR, the audio and the UI.
- DSP parameters are hard-coded or exposed ad hoc.
- There is no profile concept beyond `settings.audio.dsp`, and no
  recording.
- The evaluation tooling is Python-only and depends on PESQ.

### What I recommend (details below)

1. **Build a parameter registry first.** Every DSP parameter gets one
   typed definition in Rust. From it come the JSON schema, profile
   validation, the UI controls, the CLI, the docs and the AI prompt.
   Recording metadata and profiles both depend on it, so it comes before
   recording.
2. **Treat the headless engine, the metrics and a built-in optimiser as
   the product.** The AI prompt is a thin, replaceable layer over the same
   CLI. Most users will never run a coding agent; everyone can press
   *Optimise*.
3. **Make listening part of the loop.** In 0.2.5 the standard objective
   measures barely separated sensible configurations: COVL ranged only
   2.27 to 2.34. The decisions were driven by the musical-noise measure
   and by listening. A *Tune by ear* mode would play blind A/B pairs of the
   user's own recordings and fit a preference model. That differentiates
   Seventy3 more than any metric.
4. **Exploit the IF tap in the full product.** Seventy3 can see the signal
   *before* the TS-480's AGC and audio filters, which no audio-domain NR
   product can. In the short term, record IQ alongside audio. In the long
   term, add a software receive path where NR runs before AGC, as it does
   in Thetis. That cures the AGC pumping we keep working around.
5. **Make Seventy3 Lite a separate binary in the same repository and
   release**, built from shared crates. Not a feature-flagged copy of the
   full app.
6. **Reorder the phases:** registry, profiles and CLI before recording;
   Lite before the AI package.

### Where I disagree with the brief (section 15 has the full list)

- **A curated parameter set, not the long illustrative list.** In the 0.2.5
  sweeps, about a third of the roughly 30 knobs tried mattered. Several had
  no measurable effect at all.
- **Expect modest per-station gains.** Within a given algorithm, per-station
  tuning will improve objective scores only a little. The large gains came
  from structural changes (artifact-filter strategy, gain floors, frame
  size). Personal profiles earn their keep in specific noise environments
  (power-line, switching-supply and QRN) and on personal preference.
- **Processed recordings are mostly redundant.** Raw audio plus the exact
  profile and engine version regenerates the processed audio bit for bit.
  Paired recording is still useful, mainly for proving that offline and
  live processing are equivalent.
- **Keep PESQ out of the app.** It is covered by patents and licensing
  terms. Use it only optionally in research tooling.

---

## 1. Current audio and DSP architecture

### 1.1 Modules (0.2.5, about 14,700 lines of Rust)

| Area | Modules | What it does | In Lite? |
|---|---|---|---|
| Receive DSP | `audio::chain`, `audio::blocks`, `audio::emnr`, `audio::lms`, `audio::nr3`, `audio::nr4` (+ `nr4_shim.c`) | The chain: noise blanker, then band-pass, then auto-notch, then NR1/2/3/4, then AGC. Fixed order, 480-sample blocks at 48 kHz. | Yes, unchanged |
| Audio I/O | `audio::engine` | cpal input/output, its own DSP thread, resampling to and from 48 kHz, drift control, meters, mute on TX, reconnection | Yes |
| DSP tests | `audio::fidelity`, `audio::test_signals`, `audio::rig_agc_sim` | Speech fidelity, latency truth, WDSP equivalence, musical-noise regression | Yes |
| RF display | `dsp::spectrum`, `dsp::filters`, `dsp::ifmap`, `dsp::flatten` | IF spectrum frames, IF to RF mapping, IF-hump flattening | No |
| SDR | `sdr` (`rtl`, `synth`) | RTL-SDR thread, demo IF synthesiser | No |
| CAT | `rig` (`protocol`, `serial`, `sim`) | TS-480 protocol, polling thread, TX safety, simulator | Optional, read-only |
| UI | `ui` (`mod.rs` 1,634 lines, `settings`, `panadapter`, `waterfall`, `vfo`, `spots`, `theme`, `palette`) | egui app; `App` owns everything | Theme and widgets only |
| Config | `config` | One `settings.json`, migrations | Pattern reused |
| Updates | `update`, `bin/release-sign` | Ed25519-signed manifest, self-replacement | Yes |
| Misc | `pota`, `bandplan`, `bands`, `calibrate`, `demo`, `logging` | | `bands` and `logging` only |
| Native code | `build.rs`, `third_party/{rnnoise,libspecbleach}` | cc-built C (RNNoise, libspecbleach + PFFFT), icon resource | Yes |
| Tools | `examples/nr_file.rs`, `examples/nr_bench.rs`, `tools/nr-bench`, `tools/wdsp-reference` | Offline processing and scoring | Become the CLI |

### 1.2 Live audio data flow

```text
cpal input callback          audio thread (not real-time priority)                    cpal output callback
─────────────────────        ───────────────────────────────────────────────────      ────────────────────
device format (i16/f32..)    pop ring → peak meter → Resampler(in→48k, cubic)         pop ring → channels
→ f32, average channels  ──► → Chain::process(480) [NB→BP→ANF→NR→AGC]           ──►  → device format
→ ring (0.5 s)               → volume/mute fade → Resampler(48k→out, drift-trimmed)    underrun counter
                             → ring (0.5 s)                                           output peak
```

- Threads: UI, rig (CAT), SDR, audio, plus short-lived network threads
  (POTA, updates).
- Settings reach the audio thread over an `mpsc` channel
  (`Chain::set_settings` rebuilds only what changed).
- Status comes back through a mutex: peaks, latency, DSP load, underruns
  and errors.

### 1.3 Properties that matter for this project

**Good:**
- `Chain` is already the "same engine" the brief asks for. `examples/nr_file.rs`
  and `nr_bench.rs` run it offline today.
- Processing is deterministic. NR2's comfort noise uses a fixed-seed RNG,
  and RNNoise and libspecbleach are deterministic.
- Latency is known exactly (`Chain::latency()`), so paired recording and
  A/B alignment are straightforward.
- At a 48 kHz input, the input resampler is an exact two-sample delay. A
  48 kHz raw recording therefore replays bit-identically.

**Limitations:**

| Limitation | Effect on this project |
|---|---|
| Input is always averaged to mono, in the callback | A stereo device with the signal on one channel loses 6 dB. Raw multichannel recording is impossible today. |
| The device's default format and rate are used; no choice | Rate is uncontrolled. On Windows, WASAPI shared mode may already have resampled, and may apply the device's "audio enhancements". |
| Cubic (Catmull-Rom) resampler without an anti-alias filter | Fine from 44.1/48 kHz. Aliases from 88.2/96 kHz inputs. |
| Reconnection by polling every 2–3 s; no hot-plug events | Acceptable; recording must cope with gaps. |
| No file source or virtual input | Audio Lab, Lite's "WAV as input" and tests need one. |
| DSP constants hard-coded: NB isolation 13 ms, AGC timings, LMS taps/delay/μ/leak, NR3 guard thresholds, NR3 pitch helper | Candidates for the registry (advanced or expert tier only). |
| Chain is not mode-aware | NR stays on in CW, FSK and data, where it can harm decoders. |
| CAT polls only `ID;`, `IF;`, `FB;`, `SH;`, `SL;` and `PC;` | The rig's AGC, NR, NB, notch, beat cancel, preamp/attenuator and RF gain are not known. Metadata needs `GT;`, `NR;`, `NB;`, `NT;`, `BC;`, `PA;`, `RA;` and `RG;`. |
| All settings live in one `settings.json`; DSP settings are nested under `audio.dsp` | They have to be migrated into profiles. |

---

## 2. Existing NR algorithms: limitations and parameters

| Algorithm | Implementation | Latency | Exposed now | Internal constants | Main limitations (measured or known) |
|---|---|---|---|---|---|
| Band-pass | 4th-order Butterworth HP+LP | 0 (IIR phase) | on, low/high cut | order | none relevant |
| NB | level-tracking impulse blanker with isolation rule | 986 samples (20.5 ms) | on, threshold | isolation 13 ms, hold/taper | Audio-domain blanking of impulses the rig's filter has already stretched; weak on static crashes |
| ANF | WDSP `anf.c` LMS port | 0 | on | taps 64, delay 16, μ, leakage | Thins voices; tracks a single tone poorly when several are present |
| NR1 | WDSP `anr.c` LMS port | 0 | — | taps 64, delay 16, μ, leakage | Light; "hollow" voices |
| NR2 | WDSP `emnr.c` port; 4096-pt frames, 75 % overlap | 4095 samples (85 ms) | gain method, noise estimator, artifact filter, post-proc + level, Original, floor | `EmnrTuning`: ξ floor, gain floor, DD α, q, noise scale, AE ζ/ψ, MMSE α/ε, γ smoothing | Runs after the rig's AGC (pumping); 85 ms; decision-directed musical noise (largely tamed in 0.2.5) |
| NR3 | RNNoise 0.2 (Thetis model) + pitch helper + voice guard (NR2 alongside) | 1440 (30 ms); 4335 (90 ms) with guard | guard on/off | guard 5 ms block, −6 dB/6 dB thresholds, helper 200 Hz/×4 | Rejects voices mistuned by more than about 15 Hz or with multipath; no tunable internals |
| NR4 | libspecbleach adaptive, 46 ms frames | 4416 (92 ms) | reduction, smoothing, whitening, estimator | `Nr4Advanced`: ~14 parameters, most inert in adaptive mode | Above about 10 dB of reduction the musical noise returns; Brandt estimator fails with the rig's AGC |
| AGC | simple hang AGC | 0 | on | attack, hang, decay | Off by default (the rig's AGC is upstream) |

**Evidence from the 0.2.5 tuning** (`tools/nr-bench/README.md`) about which
parameters are worth exposing:
- **Strong, monotonic, understandable effect:**
  - NR2: floor, artifact-filter ζ and ψ, γ smoothing, the decision-directed α, noise scale.
  - NR4: frame size, smoothing, reduction.
- **Little or no effect:**
  - NR2: q, a release limit, SPP weighting.
  - NR4: masking depth, aggressiveness, the 2D smoothing modes.
- **Worse in every setting tried:** NR2's OSMS and MCRA estimators with the
  rig's AGC, and NR4's Brandt estimator.

This is the basis for the curated registry in section 5.

---

## 3. Proposed shared architecture

### 3.1 Options considered

| Option | For | Against |
|---|---|---|
| A. One crate, two `[[bin]]` targets, cargo features | Smallest change | UI code fills with `cfg` branches; Lite becomes "the full app minus features", which the brief rightly rejects; slow builds of everything |
| B. **Cargo workspace with shared library crates and three binaries** | Clean dependency direction; each app composes its own UI; CLI without egui or wgpu; C libraries built once | A one-off restructuring; some churn in `use` paths |
| C. Separate repositories | Independent releases | Duplicated DSP, which the brief rules out |

**Recommendation: B** ([ADR-0002](../adr/0002-workspace-and-shared-crates.md)).
Do it incrementally:
- Phase 1 extracts only `s73-dsp` and `s73-audio`.
- Later crates appear when their first feature needs them.

### 3.2 Crates

```text
crates/
  s73-dsp       pure DSP: Chain, NB/BP/ANF/NR1–4/AGC, parameter registry, profiles (types,
                validation, JSON schema), deterministic Processor API. C libraries (build.rs).
                No egui, no cpal, no I/O beyond what tests need.
  s73-eval      WAV I/O, recording metadata and dataset manifests, metrics, semi-synthetic
                mixing, optimiser, reports, optimisation-package and prompt generation.
                Depends on s73-dsp.
  s73-audio     live I/O on cpal: devices, engine thread, recording taps and writer, file source,
                pre-roll buffer, meters. Depends on s73-dsp (+ s73-eval for WAV/metadata).
  s73-rig       CAT: the TS-480 driver (full control, from today's `rig`) and read-only metadata
                providers (TS-480 read-only, Hamlib rigctld, flrig).
  s73-ui        egui widgets shared by both apps: theme, meters, profile picker, recording bar,
                library, Audio Lab, optimisation wizard, settings pages, update banner.
  s73-update    the signed updater (today's `update`), parameterised by product.
apps/
  seventy3      the full app: SDR, RF display, panadapter, CAT control, POTA, calibration.
  seventy3-lite the compact audio instrument.
  s73-cli       headless: process / eval / optimise / validate / schema / mix / package.
```

Dependency direction:
- Apps depend on `s73-ui`, `s73-audio`, `s73-rig`, `s73-eval` and `s73-dsp`.
- `s73-ui` depends on egui and the domain crates.
- Nothing depends on an app crate.
- The CLI never links egui or wgpu, so it stays small, about 5 MB instead of
  25 MB.

### 3.3 Settings, data and versions

| What | Where | Shared? |
|---|---|---|
| App settings (devices, window, display, update prefs) | `%APPDATA%\Seventy3\config\settings.json` and `%APPDATA%\Seventy3 Lite\config\settings.json` | No: each app has its own |
| Station library: stations, radios, antennas, NR profiles and history, recordings, datasets, optimisation runs | `Documents\Seventy3\` (user-visible, configurable) | **Yes**, both apps |
| Factory profiles | Compiled into `s73-dsp` | Read-only |

The shared library uses one file per object, atomic writes (temp file then
rename) and no database. An index cache is rebuilt from the sidecar files,
so two apps running at once cannot corrupt anything.

Versioning:
- One product version for both apps (0.3.0 and on).
- **Separately, a `dsp_engine` version and per-algorithm versions.** These
  gate profile compatibility (section 5.4).
- Profile, recording, dataset and report formats each carry their own
  `format_version`.

---

## 4. Recording and dataset management

### 4.1 Taps

```text
device frames (native format, all channels)
   │  tap R0 "device raw"     archival: exactly what the OS delivered
   ▼
channel select/mix → resample to 48 kHz
   │  tap R1 "DSP input"      48 kHz mono f32: what Chain receives. Replays bit-exactly.
   ▼
Chain (NB/BP/ANF/NR/AGC)
   │  tap R2 "DSP output"     48 kHz mono f32, before volume/mute. Processed audio.
   ▼
volume/mute → output resampler → speakers
```

**Modes:**
- **Raw** writes R0. R1 is regenerated from it with the same resampler (or
  written too when the device rate is not 48 kHz, which is cheap).
- **Processed** writes R2.
- **Paired** writes R1 and R2 from the same thread and clock, so they are
  sample-aligned by construction. The metadata records the chain latency,
  so tools can either shift R2 or leave it as heard. Paired recordings also
  feed the offline-equals-live test (section 11).

**Implementation:**
- **Taps run in the audio thread, never in the device callback.** The input
  callback stops averaging channels. It pushes interleaved native-channel
  frames, and channel selection moves into the audio thread. That also adds
  the missing L/R/mix choice.
- **Writer.** The audio thread pushes samples into a lock-free ring
  (`ringbuf`, about 10 s). A writer thread does all file I/O. If the disk
  stalls and the ring overflows, the audio thread never blocks: the gap is
  written to the metadata as a dropout with its sample position.
- **Format.**
  - PCM WAV in the source resolution: 16- or 24-bit integer where the
    device delivers that, IEEE float32 for the DSP taps.
  - `WAVE_FORMAT_EXTENSIBLE` above two channels or 16 bits.
  - Never normalised.
  - Files roll over every hour (`…_part02.wav`), well under the 4 GB RIFF
    limit, instead of RF64, which many tools mishandle.
- **Crash safety.**
  - The header is rewritten every second, and the file is flushed every 10 s.
  - A `.partial` marker is removed on a clean close.
  - At startup, files left as partial get their headers repaired from the
    file length, and their metadata is marked `"ended": "recovered"`.
- **Disk space.** Free space is checked at start and every 10 s. The
  recording stops cleanly below a margin (default 500 MB), with a visible
  reason.
- **Device loss.** The recording finalises with `"ended": "device_lost"`.
  The engine's existing reconnection then resumes listening; it does not
  resume the recording.
- **Durations.** Manual, fixed length, or "until the band or mode changes".

**Addition (differentiator): retroactive capture.** The audio thread always
keeps the last 60–120 s of R1 in memory (60 s is 11 MB). A *Save last 60 s*
button writes it out. Interesting noise and fades are usually noticed after
they happen, and this one feature will do more for dataset quality than any
amount of metadata.

### 4.2 Metadata (`<name>.json` beside `<name>.wav`)

The sidecar has these sections:
- **Identification:** `format`, `id`, and the start time in UTC.
- **App:** product, version and DSP engine version.
- **`audio`:** the device, its rate, bit depth and channel layout. What
  each file contains, the chain latency, and any dropouts.
- **`radio`:** the model, frequency, band and mode. A `radio.processing`
  block lists the radio's own AGC, NR, NB, notch, beat cancel, filter,
  preamp, attenuator and RF gain. Every value records its source: CAT, the
  user, or unknown.
- **`station`:** a snapshot of the station, antenna and location (a grid
  square, if the user chooses).
- **`dsp`:** the active profile and its complete parameter set.
- **`labels`:** classes, segments, rating, notes, and the dataset split.

```json
{
  "format": "seventy3.recording", "format_version": 1,
  "id": "2026-12-01T04-12-07Z_80m_LSB_7c1e",
  "utc_start": "2026-12-01T04:12:07.120Z", "duration_s": 61.25,
  "app": {"product": "seventy3", "version": "0.3.0", "dsp_engine": 3},
  "audio": {
    "device": "Microphone (USB Audio Device)", "host_api": "WASAPI-shared",
    "device_rate": 48000, "device_format": "f32", "channels": 2, "channel_used": "left",
    "files": [{"tap": "R0", "file": "….wav", "rate": 48000, "format": "pcm16", "channels": 2},
              {"tap": "R2", "file": "…_out.wav", "rate": 48000, "format": "float32", "channels": 1}],
    "chain_latency_samples": 4095, "dropouts": [], "ended": "user"
  },
  "radio": {
    "model": "Kenwood TS-480SAT", "source": "cat",
    "freq_hz": 3860000, "band": "80m", "mode": "LSB",
    "processing": {
      "note": "Raw audio is after the radio's own processing listed here.",
      "agc": {"value": "slow", "source": "cat"}, "nr": {"value": "off", "source": "cat"},
      "nb": {"value": "off", "source": "cat"}, "notch": {"value": "off", "source": "cat"},
      "filter_hz": {"low": 300, "high": 2700, "source": "cat"},
      "preamp": {"value": true, "source": "cat"}, "att": {"value": false, "source": "cat"}
    }
  },
  "station": {"id": "home", "antenna": "Inverted L, 40 m wire", "grid": "EM73", "notes": ""},
  "dsp": {"profile_id": "factory:ssb-balanced", "profile_rev": 1, "params": {"…": "…"}},
  "labels": {
    "classes": ["weak-ssb"], "user_classes": [], "rating": null, "notes": "",
    "segments": [{"start_s": 0.0, "end_s": 4.1, "label": "noise-only"},
                 {"start_s": 4.1, "end_s": 30.0, "label": "speech+noise"}],
    "dataset": {"include": true, "split": "auto"}
  }
}
```

**Avoiding friction:**
- **Station records.** Radio, antenna and location live in a reusable
  station record, picked once and remembered.
- **Asked per recording:** nothing. Labels and notes are optional and can
  be added later in the library.
- **CAT reads.** In the full app, the extra rig-state queries (`GT;`,
  `NR;`, `NB;`, `NT;`, `BC;`, `PA;`, `RA;`, `RG;`) run once when a
  recording starts. They are not polled.
- **Without CAT (Lite).** The user can enter the frequency and mode, or
  leave them unknown.

### 4.3 Recording library

**Storage:**
- One folder per recording session (a day), holding the WAV files and
  their sidecars.
- A rebuildable `library-index.json` cache.
- The sidecars are the source of truth: copying a folder in by hand works.

**Features:**
- A table with filters (class, band, mode, date, station, rating,
  included).
- A waveform and spectrogram view with region selection.
- Playback with looping, region marking, multi-select classes, user-defined
  classes, and include/exclude.
- A bulk "assign to dataset" action.

**Labels:**
- The brief's eleven classes are built in. They are not hard-coded in the
  format: classes are strings, and the built-in ones are a list.
- Segment labels: `noise-only`, `speech+noise`, `cw`, `impulse`,
  `challenging`, `exclude`.

**Assisted labelling.** An automatic pass proposes `noise-only` and speech
segments for the user to accept or adjust. It uses an energy and
spectral-flatness detector, plus RNNoise's voice-activity output as a
second opinion. Noise-only intervals drive half the reference-free metrics,
so making them cheap to mark matters.

**Datasets** (`dataset.json`): a list of recording ids and segments, with
`split` set to `optimise`, `validate` or `test`. The split is by recording
session (date and band), never by segments of one recording (section 7.4).

---

## 5. NR parameters and profile schemas

### 5.1 Parameter registry: the single source of truth

[ADR-0003](../adr/0003-parameter-registry.md)

Each parameter is a static `ParamDef` in `s73-dsp`:

```rust
pub struct ParamDef {
    pub id: &'static str,             // stable: "nr2.floor_db"
    pub kind: Kind,                   // Bool | Int | Float | Enum(&[&str])
    pub unit: Unit,                   // dB, Hz, ms, ratio, bins, samples, none
    pub default: Value,
    pub recommended: Range,           // what the optimiser searches by default
    pub limits: Range,                // hard: outside is rejected
    pub scale: Scale,                 // Linear | Log (for search and sliders)
    pub step: Option<f64>,            // quantisation (e.g. 1 dB, integer bins)
    pub tier: Tier,                   // Basic | Advanced | Expert
    pub optimisable: bool,
    pub requires: &'static [Cond],    // e.g. nr.mode == "nr2"
    pub modes: ModeSet,               // SSB, AM, CW, FM, DATA
    pub apply: Apply,                 // Live | ResetState | Rebuild (re-init, re-converge)
    pub latency: LatencyEffect,       // None | Fixed(samples) | Function
    pub cost: CostClass,              // relative CPU
    pub effect: &'static str,         // one-line, user-facing
    pub since: DspVersion,            // when it appeared / last changed meaning
}
```

Generated from the registry:
- the JSON Schema for profiles (`s73 schema`);
- validation;
- UI controls (tier decides visibility; `scale` and `step` shape the
  slider);
- CLI help;
- the parameter section of the AI prompt;
- the Markdown parameter reference in the docs.

Constraints that span several parameters are declared as named rules, for
example `chain.filter.high_hz - chain.filter.low_hz >= 300`. They are not
free-form code.

### 5.2 Proposed v1 parameter set

The full list is in the registry. This is a summary.

| Id | Type, unit | Default | Recommended | Limits | Tier | Apply |
|---|---|---|---|---|---|---|
| `chain.filter.enabled` | bool | true | — | — | Basic | Live |
| `chain.filter.low_hz` / `high_hz` | float Hz | 150 / 3000 | 50–600 / 1800–4000 | 20–2000 / 500–12000 | Basic | Rebuild filter |
| `chain.nb.enabled`, `chain.nb.threshold` | bool, ratio | off, 8 | 4–20 | 2–50 | Basic | Live |
| `chain.nb.isolation_ms` | float ms | 13 | 8–25 | 3–50 | Expert | Rebuild NB (latency) |
| `chain.anf.enabled` | bool | off | — | — | Basic | Live |
| `chain.anf.taps`, `.delay`, `.mu`, `.leak` | int, int, float, float | 64, 16, WDSP, WDSP | — | WDSP-safe ranges | Expert | ResetState |
| `chain.nr.mode` | enum off/nr1/nr2/nr3/nr4 | nr2 (factory SSB) | — | — | Basic | Rebuild (latency) |
| `chain.agc.enabled` (+ attack, hang, decay; Expert) | bool, ms | off | — | — | Basic | Live |
| `nr1.taps`, `.delay`, `.mu`, `.leak` | as ANF | WDSP | — | — | Expert | ResetState |
| `nr2.gain_method` | enum gaussian-lin/gaussian-log/gamma | gamma | — | — | Advanced | Live |
| `nr2.noise_estimator` | enum osms/mmse/mcra | mmse | — | — | Advanced | ResetState |
| `nr2.tuning` | enum seventy3/wdsp | seventy3 | — | — | Advanced | Live |
| `nr2.floor_db` | float dB | −21 | −30 to −14 | −40 to −6 | **Basic** | Live |
| `nr2.ae.enabled`, `.zeta`, `.psi` | bool, ratio, bins | on, 0.5, 60 | 0.35–0.75, 20–80 | 0.1–0.95, 1–120 | Advanced | Live |
| `nr2.gamma_smooth` | int bins | 2 | 0–3 | 0–6 | Advanced | Live |
| `nr2.dd_alpha` | float | 0.98 | 0.95–0.995 | 0.8–0.999 | Expert | Live |
| `nr2.noise_scale` | float | 1.0 | 0.8–1.5 | 0.5–3 | Advanced | Live |
| `nr2.mmse.eps_h1_db` | float dB | 15 | 10–20 | 5–25 | Expert | Live |
| `nr2.post.enabled`, `.level` | bool, % | off, 15 | 5–30 | 0–50 | Advanced | Live |
| `nr3.guard.enabled` | bool | on | — | — | Basic | Rebuild (latency) |
| `nr3.guard.speech_db`, `.lost_db` | float dB | −6, 6 | −10 to −3, 3–10 | — | Expert | Live |
| `nr4.frame_ms` | enum 20/30/46/64 | 46 | — | — | Advanced | Rebuild (latency) |
| `nr4.reduction_db` | float dB | 10 | 6–15 | 0–40 | **Basic** | Live |
| `nr4.smoothing`, `.whitening` | ratio | 1.0, 0 | 0.5–1, 0–0.5 | 0–1 | Advanced | Live |
| `nr4.estimator` | enum spp-mmse/martin | spp-mmse | — | — | Advanced | ResetState |

**Fixed in v1**, documented as fixed:
- NR2's 4096-point frame and 75 % overlap. WDSP's constants assume them, so
  changing them is a v2 research item.
- RNNoise's model.
- The block size (480) and the rate (48 kHz).

**Not exposed**, with the evidence: libspecbleach's masking depth,
aggressiveness, 2D modes and low-latency mode; NR2's q, release limit and
SPP weighting; NR4's Brandt estimator. Every exclusion is listed in the
registry docs, so nobody re-adds it blindly.

**Basic UI.** A "Depth" control per algorithm (NR2 floor, NR4 reduction)
and a "Smoothness" control.

**Missed opportunity worth taking.** Phase 3's optimiser produces a Pareto
front for each algorithm and environment: the best quality at each
noise-reduction depth. The basic **Depth knob can move along that front**,
changing several advanced parameters together, instead of moving one raw
parameter. One knob, always the best trade-off the data supports.

### 5.3 Profiles

[ADR-0004](../adr/0004-profiles-are-declarative-data.md)

```json
{
  "format": "seventy3.nr-profile", "format_version": 1,
  "id": "0b5c…", "name": "80 m night SSB, home",
  "revision": 4, "created_utc": "…", "modified_utc": "…",
  "derived_from": {"id": "factory:ssb-balanced", "revision": 1},
  "app": {"product": "seventy3-lite", "version": "0.3.0"},
  "dsp": {"engine": 3, "algorithms": {"nr2": "emnr-wdsp+s73.2", "nr4": "libspecbleach-7823f32+s73.1"}},
  "applies_to": {"radios": ["Kenwood TS-480"], "stations": ["home"], "antennas": [],
                  "bands": ["80m"], "modes": ["LSB", "USB"], "environment": ["rural", "night"], "tags": []},
  "params": {"chain.nr.mode": "nr2", "nr2.floor_db": -19, "nr2.ae.psi": 70, "…": "…"},
  "provenance": {
    "method": "s73-optimise cmaes", "seed": 7, "objective": "balanced",
    "dataset": {"id": "…", "recordings": 23, "minutes": 41.5, "sha256": "…"},
    "validation": {"metrics": {"…": "…"}}, "tool": {"product": "s73-cli", "version": "0.3.0"},
    "report": "report.md"
  },
  "notes": ""
}
```

**Format:**
- `params` stores the **complete** parameter set of the active chain, not
  a diff, for reproducibility. The validator fills defaults when a profile
  was written by an older schema.

**Management:**
- Create, duplicate, rename, import, export (a single `.s73profile.json`),
  compare (a table of differing parameters), delete.
- History: every save writes `Profiles/.history/<id>/<revision>.json`;
  rollback restores a revision.
- **Factory presets** live in the binary. They can be duplicated, never
  overwritten. *Restore defaults* re-selects a factory preset.
- Proposed factory set: *SSB balanced* (today's default), *SSB weak signal*
  (lower floor, NR2), *SSB light* (NR4 10 dB), *CW*, *AM broadcast*, and
  *Bypass*.

**Automatic selection:**
- Optional, off by default.
- Rules are `applies_to` matches on band and mode from CAT, plus the
  station. The most specific match wins.
- A manual choice is sticky until the band or mode changes.
- The active profile and why it was picked are always shown.

Further automatic selection, such as classifying the noise environment
automatically, is a Phase 7 idea, not v1.

**Mode-aware chain (missing from the brief):**
- **DATA/FSK** defaults to bypass. NR harms decoders such as FT8 and RTTY,
  which have their own matched filtering.
- **CW** gets its own factory profile. It disables NR3, which is voice-only.

### 5.4 Validation on import

[ADR-0004](../adr/0004-profiles-are-declarative-data.md)

| Check | Result |
|---|---|
| Size limit (1 MB); UTF-8 JSON; `format` and `format_version` known | reject |
| Unknown top-level or parameter keys | reject (strict parsing) |
| Each parameter: type, enum membership, hard limits | reject, with id, value and limits |
| Outside the recommended range | accept, with a visible warning |
| Cross-parameter rules | reject, naming the rule |
| `dsp.engine` newer than the app | reject ("made by a newer Seventy3") |
| Algorithm version differs (older) | accept, with "may sound different" and an Audio Lab preview offered |
| Estimated latency and CPU (from the registry) above the user's limits | warn |
| `provenance` | stored, displayed, never acted on |

Profiles are data only:
- no expressions, no file paths that are followed, no URLs fetched, no
  scripts;
- strings are length-limited and shown as plain text.

---

## 6. Headless DSP evaluation interface

[ADR-0005](../adr/0005-one-engine-live-and-offline.md)

The `s73-cli` binary (`s73`) drives **the same `s73-dsp` `Processor` that the
live engine drives**. There is no second implementation.

```text
s73 schema [--format json|markdown]                  # parameter + profile schemas
s73 profile validate|show|diff <file> [<file>]
s73 process  --profile P --in a.wav --out b.wav [--align] [--tap r0|r1]
s73 batch    --profile P --dataset D --out DIR [--jobs N]
s73 eval     --profile P --dataset D [--metrics …] [--json out.json] [--jobs N]
s73 mix      --speech S --noise D --snr 0,5,10,15 --agc rig|none --out DIR      # semi-synthetic sets
s73 optimise --dataset D --start P --objective balanced --budget 300 --seed 7 --out DIR
s73 package  --dataset D --start P --objective … --out DIR                      # AI optimisation package
```

**Reproducibility:**
- Fixed 480-sample blocks.
- Single-threaded processing per file; `--jobs` only parallelises across
  files.
- Fixed seeds.
- Raw input at a device rate other than 48 kHz is converted with the
  **same `Resampler`** as live.
- Every result records the CLI version, DSP engine version, profile hash
  and dataset hash.

**Warm-up:** each file is processed with a configurable warm-up of
noise-only lead-in (default 3 s, discarded). Noise estimators take seconds
to converge, and scoring their convergence would bias short clips. Live
listening has the same convergence, which is shown separately as a
"convergence time" metric.

**Performance reporting:**
- the real-time factor;
- per-block time percentiles (p50, p99, max);
- peak memory;
- algorithmic latency from `Processor::latency()`.

**Output.** A versioned JSON results document (`seventy3.eval-results`)
holding per-file, per-segment and aggregate metrics.

**Optimisation strategy.** Cost per evaluation: about 1 s of CPU per minute
of audio for NR2 plus the metrics. A 10-minute dataset on 4 cores gives
roughly 300 evaluations in 15 minutes. The effective dimension is 3–8
continuous parameters plus 1–3 categorical ones. That suggests:

1. **Screening.** One-at-a-time (Morris) sensitivity analysis drops inert
   parameters for *this* dataset.
2. **Categorical outer loop.** Algorithm and estimator: a few values each,
   enumerated.
3. **Continuous inner loop.** **CMA-ES** with box constraints, or a
   coarse-to-fine grid when there are 3 or fewer parameters. With cheap,
   noisy evaluations it is more robust than Gaussian-process Bayesian
   optimisation, and simpler to ship in pure Rust. Bayesian optimisation
   would pay off only if evaluations became expensive, such as with neural
   metrics or very large datasets.
4. **Multiple objectives.** Keep the non-dominated set (a light NSGA-II
   archive) over:
   - noise removed,
   - speech preservation,
   - musical noise,
   - latency.
   Then pick by the declared objective, a weighted, constrained scalar such
   as "maximise preservation subject to musical noise ≤ 0.4 and noise
   removed ≥ the factory value".
5. **Confidence.** Bootstrap over recordings, not frames. Report
   differences smaller than the bootstrap spread as ties.

The **built-in optimiser** is these steps behind one button and one CLI
command. It is the reproducible baseline an AI-driven run must beat on the
held-out split.

---

## 7. Evaluation metrics and their limits

### 7.1 Two families, kept separate in every report

**A. Reference-based.** Needs clean speech, so it applies only to
synthetic or semi-synthetic sets.

| Metric | Use | Limits for SSB |
|---|---|---|
| STOI / ESTOI | intelligibility | Designed at 10 kHz with one-third-octave bands up to 4.3 kHz. Above the passband (about 2.7 kHz) the bands hold no speech and add noise, so use a band-limited variant matched to the receiver filter. ESTOI copes better with modulated noise. Neither notices musical noise. |
| SI-SDR | overall fidelity | Penalises any level or phase change. Spectral NR is zero-phase, but SI-SDR punishes gain floors in pauses that sound fine. Use it to diagnose distortion, not as an objective. |
| LSD on speech frames | spectral distortion | No perceptual weighting. |
| segSNR | classic | Dominated by pauses. |
| PESQ (narrowband), CSIG/CBAK/COVL | perceptual quality | Covered by patents and licensing; **not bundled** ([ADR-0006](../adr/0006-metrics-and-pesq.md)), available only in the Python tooling if the user installs it. In 0.2.5 COVL compressed the differences (2.27–2.34) that listening and the musical-noise index showed clearly. |

**B. Reference-free.** Works on real recordings, using labelled segments.

| Metric | Needs | Notes |
|---|---|---|
| Noise removed (dB) | noise-only segments | Must be read with C. |
| **Musical-noise index**: log kurtosis ratio of power spectra (Uemura et al.) | noise-only segments | Validated in 0.2.5; 0 is natural, ≥1 is clearly chirping. |
| Residual tonality and modulation | noise-only | Catches "watery" and "R2D2" residue that kurtosis misses. |
| Level stability after overs | the AGC recovery region | The pumping metric from 0.2.5. |
| Speech preservation: change in high-SNR voiced frames, and change in harmonic-to-noise ratio | speech segments | A proxy, but robust. |
| Onset preservation: envelope rise-time change at syllable and keying onsets | speech, CW | Smearing from long frames and smoothing. |
| Clipping, peak and crest change | any | Sanity. |
| Neural MOS (DNSMOS P.835, NISQA) | any | Trained on wideband speech, not SSB. Use only once correlated with our own listening tests; optional, not bundled at first (model licences to check). |

**C. Mode-specific.**
- **CW.**
  - Tone SNR gain (keyed against unkeyed).
  - Keying-envelope fidelity: rise and fall times, correlation with the
    keying waveform.
  - Timing jitter.
  - The real objective: **decode accuracy** of a reference CW decoder on
    synthetic CW at known speed and SNR.
- **DATA.** Not optimised; bypass by default.

**D. Human.**
- In-app blind A/B with a pairwise-preference model (Bradley–Terry).
- A MUSHRA-lite mode for comparing three to five profiles.
- Ten minutes of listening produces information no metric gives (section
  9.1).

**E. System.** Latency, real-time factor, p99 block time, memory, and
underruns in a soak test.

### 7.2 Semi-synthetic, station-specific test sets

This is the most useful way to get ground truth on a user's own station.
`s73 mix` builds the sets automatically from the library:
- **Speech.** Two sources:
  - The user's own **strong** recordings, using voiced segments with an
    estimated SNR of at least 20 dB, as pseudo-clean speech (their rig's
    filter and their operators' voices).
  - Public clean corpora, shaped by the rig's estimated passband.
- **Noise.** Mixed in from their **noise-only** segments at set SNRs, then
  run through a rig-AGC model.

Limitations:
- Pseudo-clean speech carries its own noise, about 20 dB down, so scores at
  15 dB SNR and above are biased.
- The AGC model is approximate. Read section 9.2 first.

### 7.3 Objectives offered to users

| Objective | Optimises | Constraints |
|---|---|---|
| Balanced | speech preservation + noise removed | musical noise ≤ 0.4; latency ≤ 120 ms |
| Weak signal | ESTOI (semi-synthetic) + speech preservation | noise removed ≥ 6 dB |
| Maximum quiet | noise removed | preservation ≥ factory − 1 dB; musical noise ≤ 0.6 |
| Natural | musical noise ↓, tonality ↓ | noise removed ≥ 8 dB |
| CW | decode accuracy, envelope fidelity | latency ≤ 60 ms |
| Low latency | any of the above | latency ≤ 40 ms (excludes NR2 and NR4 at 46 ms) |

### 7.4 Avoiding overfitting

- **Split by recording session** (date and band), never by segments of one
  recording; group k-fold when data is scarce.
- **Readiness checks.** Before optimising, the dataset must contain at
  least 3 minutes noise-only, 5 minutes speech, and 2 sessions.
- **Do no harm.** Report the factory profile on the same held-out split.
  An optimised profile that does not beat it there is reported as such.
- **Trade-offs.** Reports show the trade-off table and Pareto plot, not a
  single "winner".

---

## 8. AI-assisted optimisation workflow

### 8.1 Position

The coding agent is an **orchestrator of the `s73` CLI**:
- it designs experiments;
- runs `s73 eval` and `s73 optimise`;
- inspects results;
- explains trade-offs;
- writes the report.

It must never re-implement the DSP, listen and guess, or edit recordings.
The built-in optimiser (section 6) is the baseline the agent's result must
beat on the held-out split.

### 8.2 *Optimise NR with AI* wizard

1. Choose recordings: a dataset or filtered library selection. A readiness
   check shows minutes per label and sessions, with what is missing.
2. Choose the station and radio, pre-filled.
3. Choose the modes.
4. Choose the starting profile.
5. Choose the objective and limits: latency, CPU class.
6. Choose the output:
   - copy the prompt;
   - export `PROMPT.md`;
   - **export an optimisation package**.

### 8.3 Package layout

```text
S73-optimise_80m-SSB_2026-12-01/
  README.md                human instructions (what to give the AI, privacy notes)
  PROMPT.md                the generated prompt (also copied to the clipboard)
  dataset/manifest.json    recordings, segments, splits, SHA-256 of every file
  dataset/recordings/      raw WAV + metadata (copied, or hard-linked when possible)
  station.json             radio, antenna, location at the granularity the user chose
  start-profile.json
  schema/                  nr-profile, parameters, eval-results and report JSON Schemas
  tools/s73(.exe)          the CLI for this platform + version.txt + how to get other platforms
  results/                 empty; the agent writes runs, the profile and the report here
```

**Privacy** (shown before export):
- Recordings contain other stations' transmissions and the user's
  location.
- Location detail can be reduced to none, a 4-character grid or a
  6-character grid.
- The callsign can be included or left out.
- **Nothing is ever uploaded automatically.**

### 8.4 Prompt outline (generated from the registry and the dataset)

1. **Role and rules.**
   - Use only the `s73` CLI in `tools/`.
   - Never modify `dataset/`.
   - Treat profiles as data.
   - Validate every candidate with `s73 profile validate`.
2. **The station, radio, modes and objective** with numeric constraints.
3. **The algorithms available in this build**, and the full parameter
   table (id, type, unit, default, recommended range, limits, dependencies,
   latency and CPU effect, apply class) from `s73 schema --format markdown`.
4. **The dataset:** the manifest summary, the splits, and what each label
   means.
5. **The required procedure:**
   1. Run the baseline on all splits.
   2. Run sensitivity screening.
   3. Optimise on `optimise` only, either with `s73 optimise` or the
      agent's own search driving `s73 eval`.
   4. Select on `validate`.
   5. Report once on `test`.
   6. Run a robustness check by SNR and session.
6. **Metrics:** what each measures, its limits (section 7), and which are
   reference-free.
7. **Overfitting rules:** no parameter choices from `test` results;
   report the bootstrap spread; treat ties as ties.
8. **Deliverables:**
   - `results/profile.s73profile.json` (schema-valid, with provenance);
   - `results/report.md` (a fixed template: data, method, baseline,
     Pareto table, chosen point and why, risks, listening suggestions);
   - `results/runs/` (every eval JSON).
9. **A browser chatbot warning.** A chat assistant without file access or
   code execution cannot do this. It can only read the report and help
   interpret it.

### 8.5 Import

**Profiles** > **Import**:
1. Validation (section 5.4).
2. Provenance and report summary.
3. *Preview in Audio Lab* against the current profile on the dataset's
   held-out recordings.
4. Activate, which writes a history entry. *Undo* is a rollback.

---

## 9. Possible improvements to the NR algorithms

Ordered by expected value. These form Phase 7, but items 1 and 2 shape
earlier phases.

### 9.1 Tune by ear (preference learning)

A short session plays blind A/B pairs on the user's own recordings. A
Bradley–Terry model, plus the optimiser's Pareto set, picks the next pairs
(active learning, about 20–40 judgments) and returns a personal point on the
front.

Hearing-aid fitting works this way. Nobody does it for radio. It also
creates the human ratings needed to check which metrics predict this
user's ears.

### 9.2 Before the rig's AGC (full product only, using the IF tap)

The RTL-SDR already digitises the 73.095 MHz IF.

**Step 1: IQ recording.** Decimate to a 48 kHz IQ stream around the dial
and record it with the audio (section 4). It is cheap, and it captures what
no audio dataset has: the signal before the rig's AGC and audio filter.

**Step 2: a software receive path.** SSB demodulation, Seventy3's own
filter, **NR before AGC**, then an NR-aware AGC. This removes the pumping
that limits NR2, NR3 and NR4 today, and allows IF-domain impulse blanking
(9.4), where pulses are short.

**Risks:**
- The 8-bit RTL-SDR's dynamic range and the tap level against the rig's
  own audio.
- Needs a research spike: compare the IF-derived audio against the rig's
  audio on weak signals.

### 9.3 Mistuning assistant

From the voice's harmonic structure, estimate the SSB mistuning (the
harmonic-comb fit prototyped during the NR3 investigation):
- Show "voice +35 Hz".
- In the full app, offer one-click RIT or clarifier correction.
- Use it internally to frequency-shift NR3's input.

It is useful to every SSB operator, not just NR users.

### 9.4 Better impulse handling for QRN

Two candidates:
- AR-model interpolation over blanked gaps, instead of muting.
- In the full app, detection in the IF domain.

Measure on labelled `impulse` segments.

### 9.5 Comb notching of power-line and switching-supply interference

- Detect stationary harmonic line sets from the long-term spectrum and
  notch them as a set.
- Track slow drift of switch-mode supplies.
- This is the most common urban noise, and the LMS auto-notch handles it
  poorly.

### 9.6 SSB-specific neural denoiser

- Fine-tune an existing small model (DeepFilterNet: MIT/Apache, about 2M
  parameters, CPU real-time), or train a compact one, on data augmented
  the SSB way:
  - band-limiting,
  - rig-AGC simulation,
  - mistuning,
  - multipath,
  - QRN.
- Training noise comes from users' **opt-in** noise-only recordings.
- Inference with `tract` (pure-Rust ONNX).
- The 0.2.4 RNNoise study shows why off-the-shelf models fail here; domain
  data is the moat.

### 9.7 Smaller items

- Noise-estimate warm start per band (a stored noise PSD), so NR converges
  instantly after a band change.
- A CW-specific path: an auto-tracking peak filter and keying-preserving
  NR.
- A proper polyphase resampler (for example `rubato`) for devices above
  48 kHz.

---

## 10. UI concepts

### 10.1 Full app

- **Toolbar.**
  - `● REC` with a dropdown (Raw / Processed / Paired / IQ+audio), an
    elapsed time and a size indicator.
  - **Save last 60 s**.
  - The profile picker next to the NR selector.
- **Menus.** Library, Audio Lab and Optimise open as separate windows (egui
  viewports), so the panadapter stays visible.

### 10.2 Recording library

```text
┌ Library ─────────────────────────────────────────────────────────────────────────────┐
│ [Filter: class ▾][band ▾][mode ▾][station ▾][★▾][included ▾]  [Search…]   [Import WAV] │
├──────────────────────────────────────┬───────────────────────────────────────────────┤
│ ☑ 12-01 04:12 80m LSB weak-ssb  1:01 │  waveform  ▁▂▅▇▅▂▁▁▂▆█▆▂▁ … [region ▭▭▭]        │
│ ☐ 12-01 04:20 80m LSB noise     0:22 │  spectrogram (0–4 kHz)                         │
│ ☑ 11-30 23:58 40m USB strong    1:00 │  ▶ ⟲ loop  ◀▶ region  │ A/B with profile ▾     │
│ …                                    │  segments: [noise-only][speech][impulse][!]   │
│                                      │  classes: weak-ssb ✕  + add   ★★★☆☆  notes…    │
│ 3 selected · 2:23 · [Add to dataset ▾]│  [Suggest segments]  [Open folder]            │
└──────────────────────────────────────┴───────────────────────────────────────────────┘
```

### 10.3 Audio Lab

```text
┌ Audio Lab · 2026-12-01 04:12 80m LSB ────────────────────────────────────────────────┐
│ spectrogram original │ spectrogram processed (latency-aligned)          [⟲ loop 4–9 s] │
│ [ A original ][ B profile: 80m night ▾ ][ C profile: factory SSB ▾ ]   loudness-matched │
│ ▶ ■   ⟵ instant switch (A/B/C keys), 15 ms crossfade, same timeline position           │
├──────────────────────────────────────────────────────────────────────────────────────┤
│ Basic:  Depth ●────────○──── −21 dB   Smoothness ●───────○──                            │
│ ▸ Advanced  ▸ Expert                       Metrics (this clip): noise −17.9 dB, MN 0.31 │
│ [Blind test] [Export processed WAV] [Save as profile] [Compare profiles…]               │
└──────────────────────────────────────────────────────────────────────────────────────┘
```

**Processing:**
- Clips are processed in a background thread with a 3 s pre-roll before
  the loop start, so estimators have converged.
- A parameter change re-processes from the pre-roll (well under 200 ms for
  a 10 s loop).
- The original is shifted by the chain latency, so A and B line up.
- Loudness matching uses RMS over speech-active frames, not the whole clip,
  because NR changes the noise level.

### 10.4 Optimise wizard

The five steps from section 8.2, one screen each, with plain-language help.
The last screen has:
- **Run built-in optimiser** (a progress view showing the Pareto plot as
  it fills);
- **Prepare for AI** (copy the prompt, export the package);
- **Import result**.

### 10.5 Seventy3 Lite

Lite is for radios *other* than the modified TS-480. It processes the
receive audio the radio provides, from a USB codec, a SignaLink-type
interface, an analogue input, a virtual cable or a WAV file. It has no IF
tap, IQ recording, RTL-SDR or RF display. Recording in Lite is audio only
(raw, processed or paired).

A compact, fixed-layout instrument, about 960×420:

```text
┌ SEVENTY3 LITE ───────────────────────────────────────── 48.0k · 92 ms · 4 % · CAT —  ┐
│  IN ▕████████▌    ▏ −18 dBFS ⚠clip   │  NR  [OFF][NR1][NR2][NR3][NR4]   ┌──────────┐ │
│     USB Audio Device (L) ▾           │  Profile [80 m night SSB ▾] auto │  BYPASS  │ │
│                                      │  Depth  ●───────○── −21 dB       │  (space) │ │
│  OUT ▕██████▌      ▏ −20 dBFS        │  NB [ ]  ANF [ ]  Filter 150–3000 └──────────┘ │
│     Speakers (Realtek) ▾  Vol ●──○   │  ● REC  ⟲ Save 60 s   ▸ Advanced              │
├──────────────────────────────────────┴───────────────────────────────────────────────┤
│ audio spectrogram 0–4 kHz (in | out toggle)                         Library · Lab · ⚙  │
└──────────────────────────────────────────────────────────────────────────────────────┘
```

- It has the same theme as Seventy3.
- The input source can be a device or a **WAV file** (play and loop).
- Bypass is big and bound to the space bar.
- Output safety:
  - The output defaults to the system speakers, never to a USB codec.
  - A *Loopback test* detects an output feeding back into the input
    (correlation), and Lite warns.
- Lite never keys a transmitter. Optional CAT is read-only.

---

## 11. Testing and validation

| Area | Tests |
|---|---|
| Existing behaviour | All 101 current tests kept. `matches_wdsp` (NR2 vs WDSP C) kept as an opt-in. **Golden-output regression**: fixed inputs (FSDD, synthetic, a small curated real-noise set with permission) through every factory profile, against stored outputs, at ≥ 60 dB match (not bit-exact: C SIMD paths may differ across CPUs). |
| Equivalence | `Processor` fed block by block against `s73 process` on the same input gives identical bits. Live engine with a **virtual device** feeding R1: captured R2 equals offline output. A paired-recording round trip. |
| Recording | Header/size integrity at every rollover; crash mid-write then recovery; disk-full simulation; device loss; dropout accounting under forced writer stalls; 8 h soak with flat memory; R1/R2 alignment to the sample. |
| Metadata | CAT simulator with known rig states, read back into metadata; missing CAT gives `unknown`, not wrong values. |
| Profiles | Round trip (export, import, identical); property tests (`proptest`) generating valid and invalid profiles; corpus of hostile files (huge, deep nesting, wrong types, unknown keys, NaN/Inf, injection strings). |
| Resampling | Passband ripple, aliasing at 96 kHz input, drift-control tracking (exists). |
| Performance | Real-time factor and p99 block time per factory profile (reported in CI, thresholds on a reference machine); 2 h live soak with simulated devices: zero underruns, flat memory. |
| Optimisation | Same seed and dataset give the same profile; the built-in optimiser never violates constraints; results file schema-valid. |
| Products | Lite and full both read and write the same profile and recording formats; Lite runs with no CAT, no SDR and no network (CI job with network disabled). |

---

## 12. Build, installer, update and release

[ADR-0007](../adr/0007-lite-separate-binary-same-release.md)

- **One repository, one version, one release tag.** Assets:
  - `seventy3.exe`,
  - `seventy3-lite.exe`,
  - `s73.exe` (CLI),
  - the guides,
  - `release.json` listing all of them,
  - its signature.
- **Updates.** Each app updates **only its own file**. The manifest format
  already supports several files, and `program_name()` becomes
  per-product. One signing key.
- **Changelog.** Sections marked *Both / Seventy3 / Lite*. "What's new"
  shows the parts relevant to the running product.
- **Installers.** Both apps stay portable executables (as now). Add an
  optional per-user installer only if users ask.
- **Code signing: none paid (decision 7).** Releases stay protected by
  Seventy3's own Ed25519-signed update manifest. First-run friction is
  handled in the guides instead:
  - **Windows:** SmartScreen's *More info → Run anyway*, as today.
  - **macOS:** builds are **ad-hoc signed** (free, and required for Apple
    Silicon binaries to run at all), but not notarised. Since macOS 15 the
    first open is refused, and the user allows it once in *System Settings
    → Privacy & Security → Open Anyway* (or runs `xattr -dr
    com.apple.quarantine` on the app). The Lite guide shows this with
    screenshots.
  - **Linux:** no signing needed.
  - Updates downloaded by the app itself carry no quarantine flag, so only
    the first install meets Gatekeeper.
- **Platforms (decision 6): Lite and the CLI on Windows, Linux and macOS at
  launch.**
  - Lite artefacts:
    - Windows: a portable `.exe`.
    - Linux: an AppImage for x86_64 (tarball as fallback).
    - macOS: a `.app` in a `.zip` (universal arm64 + x86_64).
  - The `s73` CLI ships for all three.
  - The full Seventy3 stays Windows-only. It needs the RTL-SDR (WinUSB) and
    is tested there.
  - CI adds Linux and macOS jobs: build, test, and package Lite and the
    CLI.
  - Audio-device handling (USB detection, default-device rules,
    hot-plugging) is tested per platform. CoreAudio and ALSA/PipeWire name
    and present devices differently from WASAPI.
  - The updater learns each platform's swap:
    - Windows: the `.exe` rename it does today.
    - Linux: the AppImage file.
    - macOS: the `.app` bundle, replaced beside itself and relaunched.
    - If a platform's swap fails, it falls back to opening the release
      page.
- **Licences.** Unchanged:
  - GPL-3.0-or-later overall.
  - libspecbleach is LGPL; static linking inside a GPL program is fine and
    the source is public.
  - RNNoise is BSD.
  - `THIRD_PARTY_CRATES.txt` is generated per binary.

---

## 13. Risks, dependencies and open decisions

### 13.1 Risks

| Risk | Impact | Mitigation |
|---|---|---|
| Scope: many features, two products | Slipping, half-finished UI | Phases ship independently; each has acceptance criteria; Lite reuses widgets |
| Metric validity on SSB | Optimiser chases numbers listeners don't value | Reference-free and musical-noise metrics, "do no harm" constraints, human A/B, Tune by ear |
| Windows audio path alters "raw" (shared-mode resampling, *audio enhancements*, AGC on "microphone" devices) | Raw isn't raw | Record and show host API, rate and format; detect enhancements where the OS exposes them; document the Windows settings |
| cpal: no WASAPI exclusive mode, no hot-plug events | Can't guarantee bit-transparent input; slow recovery | Accept and document; poll; keep retry; consider exclusive mode later if needed |
| egui multi-viewport maturity | Library and Lab windows on Windows | Fall back to in-window panels |
| C libraries' SIMD differences across CPUs | Golden tests flaky | Tolerance-based golden tests; bit-exact only within one machine |
| AI-generated profiles: invalid or overfitted | Bad audio, user trust | Strict validation, held-out comparison, Audio Lab preview, history and rollback |
| Privacy: voices, callsigns, locations in packages | Users overshare | Explicit export dialog, location granularity, no automatic upload |
| Disk use from long or paired recordings | Full disks | Size estimate on screen, free-space guard, retention hints |
| Lite feedback loops or TX audio routing | Interference, accidental transmission of received audio | Speaker-only default, loopback test, no TX controls, warnings when the output is a USB codec |
| Maintenance of two UIs | Duplication | Shared `s73-ui` widgets; Lite's main window is small by design |

### 13.2 Decisions (2026-12-01)

| # | Question | Decision | Consequence |
|---|---|---|---|
| 1 | Code structure | **Cargo workspace with shared crates** ([ADR-0002](../adr/0002-workspace-and-shared-crates.md)) | Phase 1 moves code into `crates/` and `apps/` with `git mv` |
| 2 | Shared data folder | **`Documents\Seventy3`** (`~/Documents/Seventy3` on Linux and macOS), changeable in Settings, with *Open folder* ([ADR-0007](../adr/0007-lite-separate-binary-same-release.md)) | Recordings, profiles, stations, datasets and runs are visible and easy to back up |
| 3 | Versioning | **One version, one release** for Seventy3, Lite and the CLI ([ADR-0007](../adr/0007-lite-separate-binary-same-release.md)) | One signed manifest listing every platform's files; each app updates only itself |
| 4 | PESQ | **Research tools only** ([ADR-0006](../adr/0006-metrics-and-pesq.md)) | Apps and CLI use openly usable metrics; PESQ stays optional in `tools/nr-bench` |
| 5 | IF-tap IQ recording (Seventy3 only) | **Phase 2, alongside audio recording** | 48 kHz IQ around the dial as a recorder option in the full app; the software receive path stays in Phase 7 |
| 6 | Lite platforms | **Windows, Linux and macOS at launch** ([ADR-0008](../adr/0008-platforms-and-signing.md)) | Phase 5 grows; CI gains Linux and macOS jobs; the full app stays Windows-only |
| 7 | Code signing | **No paid signing** ([ADR-0008](../adr/0008-platforms-and-signing.md)) | Windows SmartScreen step and macOS *Open Anyway* step documented; macOS builds ad-hoc signed |
| 8 | Test data | **Noise-only excerpts of the 80 m recordings may be committed** | Phase 1 adds checked noise-only clips (no voices, no callsigns) as real-noise regression fixtures |

---

## 14. Phased roadmap

Relative sizes: S, M, L, XL. Each phase is releasable on its own.

### Phase 1: core extraction, registry and CLI (L)

*Was: "audit and modularise". The registry and profile v1 move here
because everything later depends on them.*

**Work:**
- Workspace with `s73-dsp` and `s73-audio`.
- `ParamDef` registry for every current parameter.
- `Profile` v1 type, validator and JSON Schema export.
- `Processor` built from a profile.
- Migration of `settings.audio.dsp` to an active user profile (lossless).
- `s73 schema | profile validate | process | batch`.
- Mode-aware bypass for DATA (behind a setting).
- Real-noise regression fixtures (decision 8). Short excerpts from
  `noise.wav`, and the gap after the strong station's over in
  `Strong.wav`. Each is checked by spectrogram and voice-activity detector
  to contain no voices or callsigns before it is committed. Tests on them
  guard NR2 and NR4 musical noise and noise removal.

**Acceptance:**
- All existing tests pass.
- With default settings, output is **bit-identical to 0.2.5** on the golden
  set.
- The settings migration loses nothing (round-trip test).
- The schema validates all factory profiles and rejects the hostile corpus.
- `s73 process` equals the in-app chain bit for bit.

### Phase 2: recording, metadata and library (L)

**Work:**
- Native-channel input path with an L/R/mix choice.
- R0/R1/R2 taps, writer thread, rollover, crash recovery, disk guard.
- Retroactive "Save last 60 s".
- One-shot CAT rig-state reads.
- Station records.
- Library window: list, play, loop, classify, segment, suggested segments,
  datasets.
- **Seventy3 only:** *IQ + audio* recording (decision 5). The RTL-SDR
  stream is decimated to 48 kHz complex IQ centred on the dial and written
  as a 2-channel float32 WAV beside the audio. It is time-aligned to the
  audio, and the IF-map calibration goes in the metadata.

**Acceptance:**
- 8 h recording with no dropouts and flat memory.
- Paired files sample-aligned with the recorded latency.
- Kill -9 mid-recording, then a recovered file.
- Disk-full and device-unplug scenarios end cleanly with a reason in the
  metadata.
- Metadata fields match the CAT simulator.
- *IQ + audio* (Seventy3): IQ and audio stay aligned to within 10 ms over
  an hour (checked with the demo's synthetic IF and a known tone).

### Phase 3: evaluation engine, built-in optimiser, profile management (XL)

**Work:**
- `s73-eval` metrics (sections 7.1 B, C and E, plus STOI/ESTOI/SI-SDR/LSD
  in Rust).
- `s73 mix`.
- `s73 eval | optimise` (screening, CMA-ES, Pareto archive, bootstrap).
- Report template.
- Profile manager UI (create … delete, compare, history and rollback,
  factory presets), with auto-selection by band and mode.
- Pareto-driven Depth knob (optional at the end of the phase).

**Acceptance:**
- Rust metrics agree with `tools/nr-bench` within stated tolerances on its
  mixtures.
- The optimiser is reproducible with a seed and respects constraints.
- On the 80 m bench it reproduces or beats the hand-tuned 0.2.5 profile on
  the validation split without violating "do no harm".
- Import and export round trip.

### Phase 4: Audio Lab (M)

**Work:** the Audio Lab of section 10.3, with blind-test mode and multiple
profiles.

**Acceptance:**
- A/B switching click-free and aligned to ±1 sample (measured).
- A parameter change audible within 200 ms on a 10 s loop.
- Exported audio equals `s73 process`.

### Phase 5: Seventy3 Lite on Windows, Linux and macOS (XL)

*Moved before the AI package.* Lite is mostly a re-composition of Phase 1–4
components, broadens the audience, and proves the shared architecture
early.

**Work:**
- Lite app.
- File input source.
- Device robustness: hot-plug polling, recovery, channel choice, rate
  handling, polyphase resampler.
- Bypass and loopback test.
- Optional read-only CAT (TS-480, Hamlib `rigctld`, flrig).
- Compact UI.
- Multi-product, multi-platform updater and release:
  - Windows `.exe`, Linux AppImage, macOS `.app` (ad-hoc signed).
  - The `s73` CLI for all three.
  - CI jobs per platform.
- Per-platform first-run guide (SmartScreen; macOS *Open Anyway*).

**Acceptance:**
- Works with no CAT, SDR or network.
- 24 h soak: zero underruns, flat memory.
- Survives unplugging and replugging the device.
- Profiles and recordings interchangeable with the full app and across
  operating systems.
- Update path tested from 0.3.x to 0.3.y for both products, on each
  platform.
- On each platform:
  - a USB codec is found and preferred for input;
  - output never defaults to a USB codec;
  - unplugging and replugging recovers.

### Phase 6: AI optimisation package, prompt and import (M)

**Work:**
- The wizard of section 8.2.
- Package exporter with privacy options.
- Prompt generator (templated from the registry and dataset).
- Import with validation, preview and rollback.
- Provenance display.

**Acceptance:**
- A fresh coding agent given only the package (no repository) runs the
  baseline, optimises, and returns a schema-valid profile and report.
- The hostile-profile corpus is rejected with clear messages.
- Nothing leaves the machine unless the user exports it.

### Phase 7: research track (XL, iterative)

**Work:** Tune by ear; the pre-AGC software receive path (full app);
mistuning assistant; QRN impulse handling; comb notch; SSB-trained neural
NR. Each is gated by the Phase 3 bench.

**Acceptance:** each gives a measured improvement on held-out data **and**
wins a blind listening comparison before it becomes a default.

### Why this order differs from the brief's

- **Registry and profiles in Phase 1, not Phase 3.** Recording metadata
  needs "complete parameter sets in a versioned schema", and the CLI needs
  profiles. Building recording first means inventing an interim format
  only to migrate it later.
- **Lite in Phase 5, not 6.** It depends on the modular core, the library
  and the Lab, not on the AI package. It is the bigger user-facing win.
- **AI package last.** It is the thinnest layer, depends on everything
  else, and sits in the fastest-changing ecosystem. Building it last means
  it describes tools that exist.

---

## 15. Critique of the brief, and opportunities

### 15.1 Where I would change course

1. **The AI prompt is not the centrepiece.** The valuable, durable assets
   are the dataset tooling, the CLI, the metrics and the built-in
   optimiser. The prompt is a generated document that will need rewriting
   as agents change.
2. **Fewer, better parameters.** The brief's long illustrative list would
   produce exactly the "arbitrary sliders" it warns against. In the 0.2.5
   sweeps about two thirds of the knobs tried were inert or redundant. Expose the effective
   few, tier the rest, and document every exclusion.
3. **Personalisation should be sold honestly.** Expect small objective
   gains from re-tuning one algorithm. Expect large gains from structural
   work (pre-AGC processing, impulse and comb handling) and from fitting
   personal preference.
4. **Processed recordings.** Raw plus profile plus engine version is
   strictly more useful. Keep paired mode for validation and demos.
5. **"Preserve native sample rate".** Yes for archiving. The canonical
   evaluation input is the 48 kHz DSP-domain stream, and the conversion to
   it is deterministic and part of the engine.
6. **Metadata completeness can become friction.** Station records and CAT
   fill almost everything; nothing should be asked per recording.
7. **Automatic profile selection.** Keep it to band and mode rules. Noise
   classification is research, not v1.
8. **Lite and CAT.** Rather than generalising Seventy3's TS-480 driver,
   read from Hamlib `rigctld` and flrig. That supports hundreds of radios
   read-only with about two simple network clients.

### 15.2 What could make Seventy3 different

- **Signal before the rig's AGC** (full app): IQ datasets and a pre-AGC NR
  path. Unique to the IF tap.
- **Tune by ear:** active preference learning on your own recordings.
- **One knob on the Pareto front:** basic controls that always sit on the
  best measured trade-off.
- **Retroactive capture:** *Save last 60 s*, so interesting noise is never
  missed.
- **Mistuning assistant:** voice-harmonic zero-beat estimate and one-click
  correction.
- **Mode-aware chain:** no NR in DATA by default; a CW path that keeps the
  keying intact.
- **Station-specific semi-synthetic benchmarks:** your strong signals plus
  your noise give ground truth for your station.
- **SSB-trained neural NR**, built later on opt-in, community-contributed
  noise recordings. The datasets this project creates are what make it
  possible.

### 15.3 What this proposal deliberately does not include

- Automatic uploads or any cloud service.
- A bundled AI provider.
- Executable or scriptable profiles.
- A Python runtime inside the apps.
- RF64 files.
- A database.
