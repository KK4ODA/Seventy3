# Third-party code in Seventy3

Seventy3 is licensed under the GNU GPL, version 3 or later (see `LICENSE`).
It includes or is derived from the following code, whose licences are all
compatible with that.

## WDSP (NR1, NR2, auto-notch)

`src/audio/lms.rs` and `src/audio/emnr.rs` are ports to Rust of WDSP's
`anr.c`, `anf.c` and `emnr.c`, and `src/audio/nr2_gain_tables.bin` holds the
`GG` and `GGS` tables from WDSP's `calculus.c` (as 32-bit floats). WDSP is
the DSP library of the Thetis SDR program.

- Copyright (C) 2012, 2013, 2015, 2025 Warren Pratt, NR0V
- Licence: GNU General Public License, version 2 or (at your option) any
  later version
- Source: https://github.com/ramdor/Thetis (`Project Files/Source/wdsp`)

`tools/wdsp-reference/` checks the ports against the original code.

## libspecbleach (NR4)

Vendored unmodified in `third_party/libspecbleach/` and compiled into
Seventy3 by `build.rs`.

- Copyright 2022 Luciano Dato
- Licence: GNU Lesser General Public License, version 2.1 or (at your
  option) any later version (`third_party/libspecbleach/LICENSE`)
- Source: https://github.com/lucianodato/libspecbleach

## PFFFT (used by libspecbleach)

Vendored in `third_party/libspecbleach/thirdparty/pffft/`.

- Copyright (c) 2013 Julien Pommier, (c) 2019 Hayati Ayguen, (c) 2020
  Dario Mambro; based on FFTPACK, copyright (c) 2004 the University
  Corporation for Atmospheric Research
- Licence: FFTPACK licence, a BSD-style licence
  (`third_party/libspecbleach/thirdparty/pffft/LICENSE.txt`)

## RNNoise (NR3)

Vendored in `third_party/rnnoise/` (RNNoise 0.2, with its large 2024 model,
the same as Thetis's NR3) and compiled into Seventy3 by `build.rs`.

- Copyright (c) 2007-2017, 2024 Jean-Marc Valin; (c) 2023 Amazon;
  (c) 2017 Mozilla; (c) 2005-2017 Xiph.Org Foundation; (c) 2003-2004 Mark
  Borgerding
- Licence: BSD 3-Clause (`third_party/rnnoise/COPYING`), code and model
- Source: https://github.com/xiph/rnnoise

## Test speech

`src/audio/testdata/digits_8k.raw` (used only by the tests) is made from the
Free Spoken Digit Dataset, CC BY-SA 4.0; see `src/audio/testdata/README.md`.

## Rust crates

Seventy3 is built from about 290 other open-source Rust crates (egui, cpal,
rustfft, rtl-sdr-rs, serialport and their dependencies), each under its own
licence, mostly MIT. [`THIRD_PARTY_CRATES.txt`](THIRD_PARTY_CRATES.txt) lists
every crate in the Windows build with its authors and licence text; the
program shows the same list in Settings → About. It is generated from
`Cargo.lock` by `tools/licenses/generate.sh` (cargo-about), and CI fails if
it is out of date or a dependency brings in a licence not accepted in
`tools/licenses/about.toml`.

## Licence texts

### RNNoise (BSD 3-Clause)

```text
Copyright (c) 2007-2017, 2024 Jean-Marc Valin
Copyright (c) 2023 Amazon
Copyright (c) 2017, Mozilla
Copyright (c) 2005-2017, Xiph.Org Foundation
Copyright (c) 2003-2004, Mark Borgerding

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions
are met:

- Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.

- Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.

- Neither the name of the Xiph.Org Foundation nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL THE FOUNDATION
OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### PFFFT and FFTPACK

```text

Copyright (c) 2020  Dario Mambro ( dario.mambro@gmail.com )
Copyright (c) 2019  Hayati Ayguen ( h_ayguen@web.de )
Copyright (c) 2013  Julien Pommier ( pommier@modartt.com )

Copyright (c) 2004 the University Corporation for Atmospheric
Research ("UCAR"). All rights reserved. Developed by NCAR's
Computational and Information Systems Laboratory, UCAR,
www.cisl.ucar.edu.

Redistribution and use of the Software in source and binary forms,
with or without modification, is permitted provided that the
following conditions are met:

- Neither the names of NCAR's Computational and Information Systems
Laboratory, the University Corporation for Atmospheric Research,
nor the names of its sponsors or contributors may be used to
endorse or promote products derived from this Software without
specific prior written permission.  

- Redistributions of source code must retain the above copyright
notices, this list of conditions, and the disclaimer below.

- Redistributions in binary form must reproduce the above copyright
notice, this list of conditions, and the disclaimer below in the
documentation and/or other materials provided with the
distribution.

THIS SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING, BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE CONTRIBUTORS OR COPYRIGHT
HOLDERS BE LIABLE FOR ANY CLAIM, INDIRECT, INCIDENTAL, SPECIAL,
EXEMPLARY, OR CONSEQUENTIAL DAMAGES OR OTHER LIABILITY, WHETHER IN AN
ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS WITH THE
SOFTWARE.

```

The GNU GPL (version 3, which covers WDSP-derived code under its "or any
later version" terms) is in `LICENSE`. The GNU LGPL 2.1 is in
`third_party/libspecbleach/LICENSE`; the complete source of Seventy3,
including libspecbleach, is at https://github.com/KK4ODA/Seventy3.
