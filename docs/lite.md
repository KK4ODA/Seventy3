# Seventy3 Lite

Seventy3 Lite brings Seventy3's noise reduction, recording, library and
Audio Lab to **any radio's receive audio**: a USB sound card (DigiRig,
SignaLink and the like), a radio's own USB audio, a line input, a virtual
audio cable, or a WAV file. It has no panadapter: that needs the RTL-SDR on
a modified TS-480's IF, which is what Seventy3 itself is for.

Lite never changes the radio's settings. Its CAT connection, if you give it
one, only reads the frequency and mode. Lite transmits only if you turn that
on in Settings > Transmit (see [Transmit](#transmit-optional) below).

## Install and first start

Download from the [releases page](https://github.com/KK4ODA/Seventy3/releases).
Lite isn't signed with a paid certificate, so each system asks once whether
you trust it.

### Windows

1. Download `seventy3-lite.exe` and put it somewhere permanent (a folder in
   Documents is fine); there's no installer.
2. Start it. If SmartScreen says *Windows protected your PC*, choose **More
   info** and then **Run anyway**.
3. If Lite hears nothing: Settings > Privacy & security > Microphone, and
   allow desktop apps to use it.

### Linux

1. Download `Seventy3-Lite-x86_64.AppImage`, make it executable
   (`chmod +x Seventy3-Lite-x86_64.AppImage`) and start it.
2. Choose the sound card by its ALSA or PipeWire name in IN.
3. If it won't start with a FUSE error, install `libfuse2`
   (`sudo apt install libfuse2`), or run it with
   `--appimage-extract-and-run`.

Built on Ubuntu 22.04: it runs on that and newer systems.

### macOS (11 or later, Apple silicon or Intel)

1. Download `Seventy3-Lite-macOS.zip`, open it, and move **Seventy3 Lite**
   to Applications.
2. Open it. macOS says it can't check it for malware: click **Done**, then
   go to System Settings > Privacy & Security, scroll down and click **Open
   Anyway** next to Seventy3 Lite, and confirm.
3. When asked, allow Lite to use the microphone (that is how macOS names
   any audio input). If you said no, turn it on in System Settings >
   Privacy & Security > Microphone.

Updates: on Windows and with the Linux AppImage, Lite offers a new version
in a bar at the top of its window and in Settings > About: **Install and
restart** downloads it, checks its signature, replaces the program and
starts the new one (after any recording in progress has finished). On
macOS, and on Linux when Lite isn't run as the AppImage, it links to the
download instead: download it and replace the app.

## Using it

- **IN**: the sound card carrying the radio's audio. *Automatic* picks a USB
  sound card and never the computer's built-in microphone. For a stereo
  card, choose the channel. Or choose **WAV file** and drop a recording on
  the window: it plays, looping, through the noise reduction.
- **OUT**: your speakers or headphones. *Automatic* is the system's default
  output and never a USB sound card (which could be feeding the radio).
- **NR**: NR2 for SSB, NR4 for a gentler touch, NR3 for the quietest
  background, NR1 for weak CW. **Depth** sets how far the background goes
  down. **Profile** holds complete sets of settings (shared with Seventy3).
- **BYPASS**: click to latch, or hold **Space**, to hear the radio without
  any processing, in step with the processed audio, so the switch is
  instant.
- **REC** and **Last min**: as in Seventy3 (`docs/recordings.md`): paired
  recordings keep the audio before and after noise reduction for the Library
  and the Audio Lab (`docs/audio-lab.md`).
- The strip at the bottom is a live 0-4 kHz spectrogram of the input or the
  output.

Recordings and profiles live in `Documents/Seventy3`, shared with Seventy3,
so the same library and profiles work in both, on any system.

## Radio (CAT), optional

Settings > Radio. Lite reads the frequency and mode once a second:

- **Kenwood / Elecraft (serial)**: TS-480, TS-590, TS-2000, K3, KX2, KX3 and
  others that answer `FA;` and `MD;`. Choose the port and speed.
- **Yaesu (FT-991A, FT-891, FT-710, FTDX10...)**: Yaesu's text CAT, on the
  FT-991/991A, FT-891, FT-710, FTDX10, FTDX101, FT-450/450D, FT-950,
  FT-2000, FTDX1200, FTDX3000 and FTDX5000. Choose the radio's CAT port (on
  a radio with two USB serial ports, the *Enhanced* one) and the speed set
  in its CAT RATE menu. If the radio doesn't answer and its CAT RTS setting
  is on, turn that setting off, or choose the **RTS/CTS** handshake. Only
  use RTS/CTS on the radio's own USB port: on a DigiRig, or any interface
  where RTS is the PTT line, it would key the transmitter.
- **Yaesu FT-817, FT-818, FT-857, FT-897**: their binary CAT, through the
  CAT/ACC jack (a CT-62 cable, a DigiRig and the like). The speed must match
  the radio's CAT RATE menu.
- **Hamlib rigctld**: almost any radio. Run `rigctld` (for example
  `rigctld -m <model> -r <port>`) and point Lite at it (default port 4532).
- **flrig**: point Lite at flrig's XML-RPC server (default port 12345).

With CAT, recordings note the frequency, band and mode; profiles can be
chosen automatically by band and mode; and noise reduction can switch off in
data modes.

Lite holds the serial port's RTS and DTR lines low, so an interface that
keys the radio on either of them can't transmit (except with the RTS/CTS
handshake, above).

## Transmit (optional)

Off by default. Settings > Transmit > **Key the radio with**:

- **RTS line (DigiRig)**: most sound card interfaces key the radio on the
  RTS line of their serial port. Leave the port on *Same as the radio
  connection* when CAT goes through the DigiRig too, or pick the port.
- **DTR line**: for interfaces that key on DTR.
- **CAT command**: Kenwood (`TX1;`, audio from the data port, on the TS-480,
  TS-590 and TS-2000; untick it for Elecraft's `TX;`), Yaesu text CAT
  (`TX1;`/`TX0;`; set the radio's SSB audio source to the rear or USB
  input), the FT-817 family (CAT PTT; these radios take data-jack audio only
  in DIG or PKT mode), Hamlib rigctld (`T 1`) and flrig (`rig.set_ptt`).

With transmit on, a row at the bottom of the window has **PTT** (click, or
hold Space; Space no longer works the bypass), and Esc always unkeys. The
timeout (3 minutes by default) unkeys a stuck PTT, and closing Lite unkeys
the radio first. Lite holds RTS and DTR low at all other times.

**Your licence** (same tab): pick your US licence class and Lite won't key
the radio where that class may not transmit the radio's mode (FCC Part 97,
2200 m to 24 GHz). Lite sends the headset, so it counts as voice in every
mode but CW and FSK, and the whole signal must fit: with a General licence,
LSB at 7.176 MHz is refused because the voice reaches below 7.175. PTT,
VOX and the keyer all stop, and the transmit row says *Outside ...
privileges*; point at it for why and where you can go. The check needs the
radio connection (Settings > Radio) to see the frequency; without one the
row says *Privileges not checked*.

**Headset**: tick *Send the headset microphone to the radio* in the same tab
to talk through the computer, with VOX, the voice keyer and QSO rec. See
[`headset.md`](headset.md). Without it, the radio uses its own microphone
and Lite only keys it.

## The loopback test

Settings > Test plays a short signal to the output and listens for it at
the input. If the speakers or a cable carry Lite's output back into the
radio's audio input, the audio would feed back on itself; the test finds
that and says how late and how loud the echo arrives.

## Where things are

| | Windows | Linux | macOS |
|---|---|---|---|
| Settings | `%APPDATA%\Seventy3 Lite\config` | `~/.config/seventy3lite` | `~/Library/Application Support/Seventy3-Lite` |
| Log | `%LOCALAPPDATA%\Seventy3 Lite\data\seventy3-lite.log` | `~/.local/share/seventy3lite/seventy3-lite.log` | `~/Library/Application Support/Seventy3-Lite/seventy3-lite.log` |
| Recordings, profiles | `Documents\Seventy3` | `~/Documents/Seventy3` | `~/Documents/Seventy3` |
