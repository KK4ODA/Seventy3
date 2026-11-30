# Test speech

`digits_8k.raw`: real voices counting 0 to 9, two speakers ("jackson" and
"theo") alternating, with pauses; 16-bit little-endian mono at 8 kHz, about
18 s. Made from recordings `{digit}_{speaker}_0.wav` of the
[Free Spoken Digit Dataset](https://github.com/Jakobovski/free-spoken-digit-dataset),
licensed [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/);
changes: concatenated with 0.35 s pauses and stored without a WAV header.
This file is under the same licence.

Real voices matter: RNNoise (NR3) rejects synthetic speech as noise.
