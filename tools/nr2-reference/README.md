# NR2 reference check

`src/audio/emnr.rs` is a port of WDSP's `emnr.c` (Thetis NR2). This folder
builds the original C code with a tiny harness so the port can be compared
with it sample by sample.

Linux, with `gcc`, `python3` and FFTW (`apt install libfftw3-dev`):

```bash
cd tools/nr2-reference
base=https://raw.githubusercontent.com/ramdor/Thetis/master/Project%20Files/Source/wdsp
mkdir -p src
for f in emnr.c emnr.h calculus.c calculus.h zetaHat.c zetaHat.h FDnoiseIQ.c FDnoiseIQ.h; do
  curl -sSfo src/$f "$base/$f"
done
cp comm.h src/
python3 strip_port.py src/emnr.c src/emnr_core.c
gcc -O1 -w -Isrc -o harness harness.c src/emnr_core.c src/calculus.c src/zetaHat.c src/FDnoiseIQ.c -lfftw3 -lm
cd ../..
NR2_REFERENCE=$PWD/tools/nr2-reference/harness cargo test --release --lib emnr -- --include-ignored --nocapture
```

`comm.h` here replaces WDSP's Windows-only `comm.h` with the few
definitions `emnr.c` needs, and `strip_port.py` drops the Thetis channel
API functions (marked `PORT`), which need the rest of WDSP.

Last run (WDSP `master`, November 2026): gain methods 0 and 1 match
bit for bit; gain method 2 matches to about 147 dB (the port stores the
Gamma tables as f32).
