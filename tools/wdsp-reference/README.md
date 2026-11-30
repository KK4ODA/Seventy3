# WDSP reference checks

`src/audio/emnr.rs` is a port of WDSP's `emnr.c` (Thetis NR2), and
`src/audio/lms.rs` of `anr.c` and `anf.c` (NR1 and the auto-notch). This
folder builds the original C code with small harnesses so the ports can be
compared with it sample by sample.

Linux, with `gcc`, `python3` and FFTW (`apt install libfftw3-dev`):

```bash
cd tools/wdsp-reference
base=https://raw.githubusercontent.com/ramdor/Thetis/master/Project%20Files/Source/wdsp
mkdir -p src
for f in emnr.c emnr.h calculus.c calculus.h zetaHat.c zetaHat.h FDnoiseIQ.c FDnoiseIQ.h; do
  curl -sSfo src/$f "$base/$f"
done
cp comm.h src/
python3 strip_port.py src/emnr.c src/emnr_core.c
gcc -O1 -w -Isrc -o harness harness.c src/emnr_core.c src/calculus.c src/zetaHat.c src/FDnoiseIQ.c -lfftw3 -lm
cd ../..
NR2_REFERENCE=$PWD/tools/wdsp-reference/harness cargo test --release --lib emnr -- --include-ignored --nocapture
```

NR1 and the auto-notch:

```bash
cd tools/wdsp-reference
base=https://raw.githubusercontent.com/ramdor/Thetis/master/Project%20Files/Source/wdsp
mkdir -p lms/src
for f in anr.c anr.h anf.c anf.h; do curl -sSfo lms/src/$f "$base/$f"; done
cp comm_lms.h lms/src/comm.h
python3 strip_port.py lms/src/anr.c lms/src/anr_core.c
python3 strip_port.py lms/src/anf.c lms/src/anf_core.c
gcc -O1 -w -Ilms/src -o lms_harness lms_harness.c lms/src/anr_core.c lms/src/anf_core.c -lm
cd ../..
LMS_REFERENCE=$PWD/tools/wdsp-reference/lms_harness cargo test --release --lib lms_matches_wdsp -- --ignored --nocapture
```

`comm.h` and `comm_lms.h` here replace WDSP's Windows-only `comm.h` with
the few definitions the files need, and `strip_port.py` drops the Thetis channel
API functions (marked `PORT`), which need the rest of WDSP.

The harness runs WDSP on 256-sample blocks, as the port's core does. WDSP's
NR2 needs a power-of-two block size that divides its 1024-sample frame step
(Thetis's DSP buffer sizes always are); with other sizes its output buffer
drops and repeats pieces of audio. The port puts a small buffer in front so
callers can use any block size.

Last run (WDSP `master`, November 2026): NR2 gain methods 0 and 1 match
bit for bit, gain method 2 to about 147 dB (the port stores the Gamma
tables as f32); NR1 and the auto-notch to over 300 dB.
