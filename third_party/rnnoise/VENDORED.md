# RNNoise (vendored)

Seventy3's NR3 is RNNoise 0.2 with its large 2024 model: the same code and
model as Thetis's NR3.

- Source: https://github.com/xiph/rnnoise, commit
  `70f1d256acd4b34a572f999a05c87bf00b67730d` (February 2025). Thetis vendors
  the same files (checked byte for byte), under
  `Project Files/lib/NR_Algorithms_x64/src/rnnoise`.
- Licence: BSD 3-Clause (`COPYING`), code and model.
- Included: the engine sources in `src/` and `src/x86/` (unmodified),
  `include/rnnoise.h`, `COPYING`, `AUTHORS`, `README`, `model_version`.
- `src/rnnoise_data.h`: the large model's layer sizes, as generated with the
  model (upstream doesn't commit it; taken from Thetis's copy).
- `src/rnnoise_data.c`: only the model-loading function `init_rnnoise` from
  the generated file; the weights themselves are not compiled in.
- `model/rnnoise_weights_large.bin`: the large model as a weights blob, from
  Thetis's `rnnoise_weights_large.bin`. Its 43 arrays are identical, value for
  value, to the model Thetis compiles in (built with `DISABLE_DEBUG_FLOAT`,
  as Thetis's `config.h` sets); `model_version` names it.

`build.rs` compiles the portable C engine with `USE_WEIGHTS_FILE` and
`DISABLE_DEBUG_FLOAT`; `src/audio/nr3.rs` loads the blob with
`rnnoise_model_from_buffer`.
