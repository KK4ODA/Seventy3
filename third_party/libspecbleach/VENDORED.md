# libspecbleach (vendored)

Seventy3's NR4 noise reduction uses libspecbleach in its adaptive mode, as
Thetis does.

- Source: https://github.com/lucianodato/libspecbleach
- Commit: `7823f32c0139bb29490f0c02ba928c24c5d969cd`
- Licence: GNU LGPL 2.1 or later (`LICENSE`). Bundled PFFFT: BSD-like
  (`thirdparty/pffft/LICENSE.txt`).
- Included: `include/`, `src/` and `thirdparty/pffft/`, unmodified. Tests,
  examples and build files are left out; `build.rs` compiles the library.

To update: copy the same directories from a newer commit, update the commit
above, and run `cargo test`.
