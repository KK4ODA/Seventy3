# Audio Lab

The Audio Lab compares noise reduction settings by ear on a stretch of a
recording. Open it from the Library: select a recording, drag across its
waveform to choose the stretch (or leave the cursor where it should start),
and press **Open in Lab**.

- **A** is the recording as it is, **B** the settings in use, **C** a second
  profile (NR4 if you use NR2, otherwise NR2). Load any profile into B or C
  from the menu.
- **Play loop** plays the stretch over and over. Switch takes with the
  buttons or the keys **1 2 3**: the switch keeps the place and crossfades
  over 15 ms, so you hear only the difference.
- **Match loudness** (on by default) plays every take at the original's
  speech level, measured over the frames where someone is talking, so a
  louder take doesn't sound better just for being louder.
- Every take lines up with the original to the sample: each is moved
  earlier by its chain's delay. (The audio filter's phase shift, a fraction
  of a millisecond at low frequencies, stays, as it does live.)
- **Settings**: the take's DSP parameters, Basic, Advanced or Expert, from
  the same registry as profiles and `s73`. A change is heard within about
  a tenth of a second for NR2 on a 10 s loop with four cores (NR3 and NR4
  take two to three times as long): the loop is rendered in parallel
  pieces, each with the 3 s before it so the noise estimate has settled,
  joined with 20 ms crossfades.
- **Measures** for each take on the stretch: noise removed and musical
  noise on stretches marked noise only, speech kept on stretches marked
  speech (mark them in the Library).
- **Save as profile** keeps the take's settings. **Export recording** writes
  the whole recording through them to `Documents/Seventy3/Exports`, sample
  for sample what `s73 process` produces.
- **Blind test**: six trials of two takes as X and Y in random order; say
  which sounds better (or that you can't tell), then see which you chose.
  Results are added to `Documents/Seventy3/listening.jsonl` for later
  tuning by ear.
