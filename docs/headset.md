# Transmitting from the laptop headset

Seventy3 and Seventy3 Lite can send a headset microphone to the radio, so
you can work a POTA activation from the laptop: hold Space (or use VOX) to
talk, and hear the band in the same headset.

```
 headset mic ──▶ laptop ──▶ DigiRig USB audio out ──▶ radio data input (TS-480: ACC2)
 radio audio ──▶ DigiRig USB audio in ──▶ laptop (noise reduction) ──▶ headset
```

## Setting it up

1. **Receive audio to the headset.** Leave Settings > Audio > *Speakers* on
   *Automatic*: the receive audio plays in the headset while one is
   connected (USB, Bluetooth or the laptop's jack) and on the laptop's
   speakers when it isn't. It moves within a couple of seconds of plugging
   the headset in or out. Pick a device by name only to pin it there.
2. **Turn on headset transmit.**
   - Seventy3: click **Headset TX** at the start of the headset row, under
     the toolbar (the same switch as Settings > **Headset TX** > *Send the
     headset microphone to the radio*). From then on PTT keys the TS-480 with `TX1;`, so it takes
     its audio from the data port instead of the front-panel microphone.
     Untick it to go back to the rig's microphone (`TX0;`). The Tune button
     always uses `TX0;`.
   - Lite: Settings > **Transmit**: choose how to key the radio (RTS for a
     DigiRig), then tick *Send the headset microphone to the radio*.
3. **Devices.** Automatic is right for all of them:
   - *Microphone*: the headset's microphone while the headset is connected,
     the laptop's otherwise. It switches between overs, never while you
     are transmitting.
   - *To the radio*: the DigiRig's output (Automatic finds a USB sound
     card, never a headset, even one with the same name as the DigiRig).
   - *Headset (monitor)*: where keyer previews and the optional monitor
     play: the same device as the receive audio unless you pick another.

   Seventy3 tells a headset from the DigiRig by what Windows says the
   device is. If yours is a headset that Windows lists as plain
   "Speakers", it is still preferred over the laptop's own speakers, but
   if it ever lands on the wrong device, pick each one by name.
4. **Levels.** Talk normally with the radio into a dummy load (or at low
   power) and watch the radio's ALC. Set the radio's data input level menu,
   and *Level to the radio* here, so the ALC barely moves on voice peaks.
   The limiter never lets the level pass that setting. *Mic gain* sets how
   hard the compressor works; the TX meter shows the compression in dB.

## Using it

The headset row on the main window has everything for operating: **Headset TX**
(on/off), **VOX**, the keyer buttons **F1** to **F4**, **↻ Repeat** and the
TX meter, then **QSO rec**. In Lite the row is at the bottom of the window
once transmit is on.

- **Space** (hold) or the **PTT** button transmits. **Esc** always unkeys,
  stops the keyer and turns VOX off.
- **VOX** keys the radio when you speak. The green bar in the settings shows
  the microphone against the threshold (the orange mark). *Hang* is how long
  the radio stays keyed after you stop; *look-ahead* holds your audio back
  slightly (150 ms) so the first syllable isn't lost while the radio
  switches. The transmit timeout also turns VOX off.
- **Voice keyer.** In the settings, *● Record* a message from the headset,
  *■ Stop*, and *▶ Listen* to it in the headset (it never goes on the air
  then). Silence at either end is trimmed. **F1 to F4** (or the buttons on
  the headset row) transmit a message; clicking it again stops it. With
  **↻** on, the message repeats with a listening gap (6 s by default) until
  someone answers: you speak (VOX), press Space, or the call limit is
  reached. Messages are WAV files in `Documents/Seventy3/Keyer`, shared by
  both apps.
- **Hear yourself** plays your transmitted audio quietly in the headset (0:
  off). The receive audio is muted while you transmit unless you untick
  that in Settings > Audio.
- **QSO rec** records both sides of your contacts into one WAV file in
  `Documents/Seventy3/QSOs/<month>`: what you heard (after noise reduction)
  and what you sent, in order.

## Safety

- Nothing reaches the radio's input unless Seventy3 has keyed the radio for
  it; between overs the data input is silent.
- The transmit timeout (Seventy3: Settings > Rig; Lite: Settings > Transmit)
  unkeys a stuck PTT, VOX or keyer.
- Quitting unkeys the radio first; Seventy3 also does on a crash.
- If the TS-480 refuses `TX1;`, Seventy3 unkeys at once and shows *TX
  refused* rather than transmitting a carrier with no audio.

## Not yet tried on real hardware

The transmit chain, VOX, keyer and PTT are covered by automated tests (the
simulated TS-480, simulated serial radios, rigctld), but not yet on a real
radio. Check the first contacts into a dummy load, and reports are welcome.
