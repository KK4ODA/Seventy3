# Recordings

Seventy3 records the receive audio (and, on the TS-480 with the IF tap, the
IF as IQ) into a library of WAV files with JSON sidecars. The recordings are
the raw material for tuning noise reduction on your own band conditions:
label them, mark the stretches that matter, and the evaluation tools (`s73`)
can score settings against them.

## Where they go

`Documents\Seventy3\Recordings` (`~/Documents/Seventy3/Recordings` on Linux
and macOS), one folder per month. Settings > Audio > Recording can point it
elsewhere. Each recording is named after its UTC start time, frequency and
mode, e.g. `2026-12-01_125210Z_3873kHz_LSB`:

| File | What |
|---|---|
| `<name>.json` | The sidecar: everything below |
| `<name>_in.wav` | 48 kHz mono, float: what the noise reduction sees (after channel selection and resampling) |
| `<name>_out.wav` | 48 kHz mono, float: the processed audio, before the volume control |
| `<name>_dev.wav` | The sound card's own samples: its rate, channels and format (16-bit PCM for 16-bit cards, else float) |
| `<name>_iq.wav` | IQ from the IF tap: 2 channels (left I, right Q), float, 60-96 kHz, 0 Hz at the dial frequency |
| `<name>_part02.wav`... | Later parts: files roll over every hour (or sooner for fast IQ, to stay under 4 GB) |

## Kinds

| Kind | Streams | For |
|---|---|---|
| Paired (default) | `in`, `out` | Comparing and tuning NR: the output lags the input by exactly the chain's latency, recorded in the sidecar |
| Raw | `dev` (+ `in` unless the card is 48 kHz mono) | Keeping exactly what the sound card delivered |
| Processed | `out` | Keeping what you heard |
| IQ + audio | `in`, `out`, `iq` | Seventy3 with the IF tap only: re-demodulating later, studying the noise |

**Last min** (toolbar) saves the last 60 s of input (`in` only), for the
signal you wish you'd been recording. The length is adjustable; the buffer
costs about 12 MB of memory a minute.

Offline processing of a paired recording's `in` file with `s73 process` and
the same settings matches its `out` file once the noise estimate has
settled (the live chain had been running before the recording began, so the
first few seconds can differ). If the settings were changed while recording,
`dsp_changes` says what changed and when.

## Safety

- The audio never waits for the disk: if it falls behind, samples are
  dropped and the gap is recorded (`dropouts`).
- WAV headers are rewritten every second, so a crash loses at most a second.
  A `<file>.wav.partial` marker stays beside a file until it is closed
  cleanly; the library offers to repair such files (`s73 recording repair`
  does the same).
- Recording stops below 500 MB free, at the set length (2 hours by default),
  or if the sound card goes away, and the sidecar says which.

## The sidecar (`seventy3.recording`, version 1)

```json
{
  "format": "seventy3.recording",
  "format_version": 1,
  "id": "20261201T125210Z-3fa2",
  "app": { "product": "Seventy3", "version": "0.3.0" },
  "started_utc": "2026-12-01T12:52:10.383Z",
  "ended_utc": "2026-12-01T12:55:41.120Z",
  "ended": "user",
  "kind": "paired",
  "streams": [
    { "role": "input", "files": ["..._in.wav"], "rate": 48000, "channels": 1,
      "encoding": "float32", "frames": 10115520, "start_offset_s": 0.0 },
    { "role": "processed", "files": ["..._out.wav"], "rate": 48000, "channels": 1,
      "encoding": "float32", "frames": 10115520, "start_offset_s": 0.0,
      "latency_samples": 4095 }
  ],
  "audio": { "host": "WASAPI", "device": "USB Audio CODEC", "rate": 48000,
             "channels": 2, "sample_format": "i16", "channel": "mix" },
  "rig": { "model": "TS-480", "freq_hz": 3873000, "band": "80m", "mode": "LSB",
           "settings": { "agc": "005", "nb": "off", "nr": "off", "preamp": "on",
                         "attenuator": "off", "rf_gain": "255", "passband_hz": "300 to 2700" } },
  "station": { "name": "", "radio": "TS-480", "antenna": "80 m dipole", "grid": "", "notes": "" },
  "dsp": { "engine": 1, "algorithms": { "nr2": "wdsp-emnr+s73.2", "...": "..." },
           "params": { "chain.nr.mode": "nr2", "...": "..." }, "profile": null },
  "labels": {
    "title": "Evening net", "classes": ["strong-ssb"], "rating": 4, "notes": "",
    "include": true, "split": null,
    "segments": [ { "start_s": 10.7, "end_s": 15.8, "kind": "noise_only" } ]
  }
}
```

- `ended`: `recording` (still going, or cut short), `user`, `duration`,
  `device_lost`, `disk_full`, `error`, `recovered`, `shutdown`.
- `rig.settings` are read from the radio when recording starts (and every two
  minutes); a value the radio didn't answer is `unknown`. AGC is the radio's
  own `GT` value.
- `dsp.params` uses the parameter ids of [`nr-parameters.md`](nr-parameters.md).
- `labels.segments[].kind`: `noise_only`, `speech_noise`, `cw`, `impulse`,
  `challenging`, `exclude`. Segments with `"suggested": true` were found
  automatically and not yet confirmed; tools ignore them.
- `labels.split` puts a recording in the tuning (`train`), checking
  (`validation`) or final test (`test`) set; `null` leaves it to the tools.
- Top-level fields Seventy3 doesn't know (from a newer version or another
  tool) are kept when it saves the sidecar. File names in
  `files` must be plain names in the sidecar's folder.

## The library window

Toolbar > **Library**. List, search and filter recordings; play them (as
recorded, or through the current noise reduction); drag across the waveform
to select a stretch and mark it; **Suggest** finds stretches that look like
band noise alone, speech or clicks for you to check; classes, a rating,
notes, and whether to use the recording for tuning. Drop WAV files on the
window to import recordings made elsewhere. **Station** stores your call,
radio, antenna and grid, added to every new recording.

## Command line

```bash
s73 recording list
s73 recording import other-recording.wav
s73 recording suggest 2026-12/2026-12-01_125210Z_3873kHz_LSB.json
s73 recording repair
```
