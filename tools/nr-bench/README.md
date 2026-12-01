# NR bench

Objective scoring of the noise reducers on realistic HF SSB audio, used to
tune NR2 and NR4 in 0.2.5. Clean speech is mixed with **real band noise**
recorded from a TS-480 through a DigiRig, after the rig's passband shape
(estimated from that noise) and through a hang AGC like the rig's
(2 ms attack, 1 s hang, 4 dB/s recovery, measured on a real strong signal).
The clean speech after the same AGC gain is the reference.

Each configuration is scored on:

- **PESQ** (ITU-T P.862 narrowband), **STOI**, and Hu & Loizou's composite
  measures **CSIG** (speech distortion), **CBAK** (background intrusiveness)
  and **COVL** (overall), at 8 kHz;
- speech kept (median change of the loudest third of 20 ms frames), noise
  removed in the pauses and after the over (while the AGC recovers), and
  the level wobble there;
- **musical noise**: the log kurtosis ratio of the power spectra (Uemura et
  al.) on the real noise recording, on a stretch of a real recording after
  an over, and on the mixtures' tails. About 0 is noise that keeps its
  character; 1 and more is clearly chirping ("R2D2").

Mixtures come in a tuning set (CMU ARCTIC, speakers slt and bdl) and a
validation set (four LibriSpeech speakers), at 0, 5, 10 and 15 dB SNR.

## Setup

Python 3 with `numpy scipy pesq pystoi` (e.g. in a venv), `ffmpeg`, and:

```bash
cargo build --release -p s73-dsp --example nr_bench
```

Recordings (mono 48 kHz f32le, e.g. `ffmpeg -i noise.wav -f f32le -ac 1 -ar 48000 noise.f32`)
in one folder, given as `S73_RECORDINGS`: `noise.f32` (band noise, no one
talking), `strong.f32` and `weak.f32`. `S73_STRONG_GAP` gives the stretch of
`strong.f32` with no one talking, in seconds: `start,end,clean_start`.

Speech corpora: CMU ARCTIC `cmu_us_slt_arctic` and `cmu_us_bdl_arctic`
(festvox.org) and LibriSpeech `dev-clean-2` (openslr.org, resource 31),
extracted under one folder as `slt/`, `bdl/` and `libri/`.

## Use

```bash
export S73_RECORDINGS=/path/to/recordings S73_BENCH_WORK=/path/to/work
python3 tools/nr-bench/gen_mix.py $S73_RECORDINGS/noise.f32 /path/to/corpora $S73_BENCH_WORK/mix
python3 tools/nr-bench/score.py nr2_app '{"proc":"nr2_app"}'
python3 tools/nr-bench/score.py nr2_wdsp '{"proc":"nr2"}'
python3 tools/nr-bench/score.py nr4_try '{"proc":"nr4","frame_ms":46,"nr4":{"smoothing":1.0}}'
python3 tools/nr-bench/summary.py $S73_BENCH_WORK/results.jsonl
```

`batch.py list.txt` scores one `label spec` per line. The spec format is in
`examples/nr_bench.rs`.

## Results (0.2.5)

Averages over the tuning and validation sets; musical noise is the mean of
the three measures.

| | PESQ | STOI | CSIG | CBAK | COVL | Speech kept | Noise removed | Musical noise |
|---|---|---|---|---|---|---|---|---|
| No NR | 1.52 | 0.779 | 2.31 | 1.94 | 1.87 | | | |
| NR2, WDSP's constants | 1.94 | 0.764 | 2.71 | 2.28 | 2.27 | −2.8 dB | 19.7 dB | 1.14 |
| NR2, Seventy3's tuning | 1.96 | 0.773 | 2.82 | 2.33 | 2.34 | −1.3 dB | 18.1 dB | 0.32 |
| NR4, Thetis's (20 ms, no smoothing) | 1.74 | 0.770 | 2.51 | 2.14 | 2.06 | −0.7 dB | 8.0 dB | 1.82 |
| NR4, Seventy3's (46 ms, full smoothing) | 1.76 | 0.780 | 2.63 | 2.20 | 2.15 | −0.7 dB | 10.0 dB | 0.55 |

What was tried and why it was or wasn't kept:

- NR2: the MMSE noise estimator and the Gamma gain stay (every alternative
  scored worse; minimum statistics pumps after each over). The artifact
  filter engaging only below 50 % kept power but smoothing over 60 bins,
  ±2-bin smoothing of the noisy power before the gain, and a −21 dB gain
  floor gave the table's result. An a-priori-SNR floor, more or less
  decision-directed smoothing, noise over-subtraction, Thetis's noise
  post-processing (good on musical noise, but 5 dB less removed),
  speech-presence-weighted gains, a release limit, cepstral smoothing of the
  gains and cepstro-temporal a priori SNR estimation (Breithaupt et al.) all
  scored worse overall.
- NR4: more reduction than about 10 dB brings the chirping back (2.6 to 3
  at 15 dB) whatever else is set; libspecbleach's 2D smoothing modes
  settled to the plain output on this audio; its low-latency mode halves
  the delay but chirps more; the Brandt estimator loses track while the
  rig's AGC recovers; masking depth and aggressiveness changed nothing.
