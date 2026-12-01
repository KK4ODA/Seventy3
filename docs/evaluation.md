# Evaluating and tuning noise reduction

`s73` measures noise reduction settings on audio and tunes them, with the
same DSP engine the apps run (processing is checked bit for bit against the
live chain). Everything here runs offline; nothing leaves the computer.

## Datasets

A dataset is one of:

- **Your recording library** (`Documents/Seventy3/Recordings`, or any folder
  of recordings). Recordings marked *Use for tuning* with confirmed segments
  are used: *noise only* stretches for the noise measures, *speech + noise*
  for speech kept, *CW* and *impulse* for theirs. There is no clean
  reference, so intelligibility can't be measured directly.
- **A mixture set** made by `s73 mix` (or converted from the 0.2.5 bench with
  `tools/nr-bench/export_mix.py`): clean speech mixed with band noise you
  recorded, at set SNRs, through a model of the rig's AGC, with the clean
  reference kept. This gives ground truth for your own station.

```bash
s73 mix --speech clean-speech/ --noise ~/Documents/Seventy3/Recordings --out mix80 --snr 0,5,10,15
```

`--speech` is a folder of WAV files, one subfolder per speaker. `--noise` is
a WAV of band noise, or a library whose *noise only* segments are used. The
receiver's passband is estimated from the noise and applied to the speech;
`--agc none` leaves out the AGC model.

### Sets for tuning, checking and the final test

Items are split by **session** (a day and band, or a speaker), never by
pieces of one recording, so a setting can't look good by having heard the
audio it is judged on. A recording's *Set* in the library (or `split` in a
mixture index) fixes it; otherwise about 30 % of the sessions go to the
checking set, chosen by the seed. The final-test set is never used by the
optimiser.

Before tuning means much, a dataset should have at least 3 minutes of noise
only, 5 minutes of speech, and two sessions. `s73` says when it doesn't.

## Measures

| Measure | Needs | Notes |
|---|---|---|
| Noise removed (dB) | noise-only stretches | Read together with musical noise and speech kept |
| Noise removed between words (dB) | mixtures | Where the clean speech is silent |
| Speech kept (dB) | speech | Median level change of the loudest third of the speech frames: against the reference for mixtures, against the input for recordings. 0 is perfect |
| ESTOI, ESTOI (SSB bands), STOI | mixtures | Intelligibility. The SSB variant uses the one-third-octave bands up to 2.7 kHz. Agrees with `pystoi` to within ±0.005 (measured 0.0023 at most on the bench) |
| SI-SDR, log-spectral distance | mixtures | Distortion diagnostics, not objectives |
| Musical noise (index) | noise only | Log kurtosis ratio of the power spectra (Uemura et al.): about 0 natural, 1 and more chirping. Blind to level |
| Musical noise (audible) | noise only | The same with independent noise 35 dB below the band noise added to both, as a listener's room and ears would: residue far under the noise stops counting. Used by the objectives |
| Residual warble (dB) | noise only | Extra fluctuation of the band levels |
| Level wobble (dB) | noise only | Extra pumping of the noise level |
| Onset smearing (ms) | speech | How much later syllables reach full level. Compare between settings only |
| CW tone SNR gain (dB) | CW stretches | |
| Impulse peaks lowered (dB) | impulse stretches | |
| Delay, clipping, CPU | always | |

The first 3 s of every item are never scored: noise estimators are still
settling. Averages come with 95 % bootstrap intervals **over recordings**;
differences inside them are ties.

On the 0.2.5 bench the Rust measures reproduce the Python bench's: NR2
removes 18.2 dB with musical noise 0.32 and speech kept −1.4 dB (bench:
18.1 dB, 0.32, −1.3 dB); NR2 with WDSP's constants 19.7 dB, 1.00, −2.8 dB;
NR4 10.4 dB, 0.52, −0.7 dB.

```bash
s73 eval --dataset mix80 --profile factory:ssb-nr2 --profile my-profile.json --report report.md
```

## Objectives

| Objective | Maximises | Limits |
|---|---|---|
| `balanced` | noise removed + 3 × speech kept (+ 10 × ESTOI with references) | musical noise ≤ 0.4, delay ≤ 120 ms |
| `weak-signal` | 30 × ESTOI (SSB bands) + 3 × speech kept | noise removed ≥ 6 dB |
| `maximum-quiet` | noise removed | speech kept no more than 1 dB below the start, musical noise ≤ 0.6 |
| `natural` | −(10 × musical noise + residual warble) | noise removed ≥ 8 dB |
| `cw` | CW tone SNR gain | delay ≤ 60 ms |
| `low-latency` | as balanced | delay ≤ 40 ms |

Breaking a limit costs in proportion to how far it is broken, and a setting
that breaks one ranks below every one that doesn't.

## The optimiser

```bash
s73 optimise --dataset mix80 --start factory:ssb-nr2 --objective balanced --budget 150 \
    --compare factory:ssb-nr2 --out tuned/
```

1. **Screening.** Each tunable parameter of the start's noise reducer is
   tried at both ends of its recommended range; those that barely move the
   score on this dataset are left alone (at most 6 are tuned, `--max-params`).
2. **Search.** CMA-ES over the remaining parameters on the tuning set,
   within their recommended ranges, until the budget is spent.
3. **Trade-offs.** Every setting tried that nothing else beat on noise
   removed, speech kept, musical noise and delay is listed.
4. **Check.** The best setting and the start are compared on the checking
   set, with a paired bootstrap over recordings: *better*, *worse*, or a
   *tie*. If it isn't better there, keep the start.

`tuned/profile.json` is the result as an NR profile (its provenance records
the objective, seed, dataset fingerprint and the check),
`tuned/report.md` the report and `tuned/results.json` every trial. The same
dataset, start, budget and seed give the same result on any machine.

Load the profile in Seventy3 by dropping it on the window (Settings →
profiles), or with `s73 eval` first to see how it compares.

## On the 0.2.5 bench

The bench's mixtures (8 tuning items from two speakers, 16 checking items
from four others; `tools/nr-bench/export_mix.py`), objective `balanced`,
seed 7:

- **From the hand-tuned 0.2.5 NR2** (`factory:ssb-nr2`, 120 evaluations):
  one change, `nr2.ae.zeta` 0.5 → 0.35, is better on the checking set
  (score +2.1, 95 % interval +0.7 to +3.8): speech kept −1.4 → −0.7 dB with
  the same noise removed (18.2 dB) and musical noise (0.32 → 0.31). Not
  adopted as the default yet: that's for listening to decide.
- **From WDSP's constants** (150 evaluations): better than that start on
  the checking set (+7.4), but its musical noise there is 0.82, over the
  limit, though it was 0.23 on the tuning set: a few checking recordings
  chirp (4.2, 1.5, 1.1) where none of the eight tuning recordings did. The
  report says to keep the start. Eight recordings with 40 s of noise
  between them are too few to tune on; the readiness check warns about it.
