# Test audio

## Speech

`digits_8k.raw`: real voices counting 0 to 9, two speakers ("jackson" and
"theo") alternating, with pauses; 16-bit little-endian mono at 8 kHz, about
18 s. Made from recordings `{digit}_{speaker}_0.wav` of the
[Free Spoken Digit Dataset](https://github.com/Jakobovski/free-spoken-digit-dataset),
licensed [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/);
changes: concatenated with 0.35 s pauses and stored without a WAV header.
This file is under the same licence.

Real voices matter: RNNoise (NR3) rejects synthetic speech as noise.

## Real 80 m band noise

`hf80m_noise.wav` (16 s) and `hf80m_after_over.wav` (5.2 s): band noise
recorded on 80 m with a Kenwood TS-480 and a DigiRig (rig AGC on, no rig NR),
16-bit mono at 48 kHz. **Noise only**: checked by spectrogram to contain no
voices or callsigns. `hf80m_noise.wav` has one click; `hf80m_after_over.wav`
is the stretch just after a strong station stopped, while the rig's AGC
recovers, with a steady carrier near 1990 Hz. Contributed by the project's
maintainer for regression tests; under the project's licence (GPL-3.0-or-later).
