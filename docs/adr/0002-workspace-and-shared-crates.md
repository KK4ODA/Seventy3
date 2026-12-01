# 0002. Cargo workspace with shared crates for Seventy3, Seventy3 Lite and the CLI

**Status:** Accepted (2026-12-01)

## Context

Seventy3 is a single crate whose `ui::App` owns the rig, the SDR, the audio
engine and the UI. Seventy3 Lite (an audio-only product) and a headless CLI
must share the DSP, audio I/O, recording, profiles and evaluation code without
duplication, and Lite should be purpose-built, not the full app with panels
disabled.

## Decision

Convert the repository to a Cargo workspace:

- `crates/s73-dsp`: DSP chain, NR algorithms, parameter registry, profiles
  (no UI, no audio I/O); builds the vendored C libraries.
- `crates/s73-eval`: WAV I/O, metadata, datasets, metrics, optimiser,
  reports, optimisation packages.
- `crates/s73-audio`: live audio I/O, recording taps and writer, file source.
- `crates/s73-rig`: TS-480 control and read-only metadata providers
  (TS-480, Hamlib rigctld, flrig).
- `crates/s73-ui`: shared egui widgets and theme.
- `crates/s73-update`: the signed updater, per product.
- `apps/seventy3`, `apps/seventy3-lite`, `apps/s73-cli`.

Extract incrementally: `s73-dsp` and `s73-audio` first (Phase 1); the others
when their first feature needs them. Use `git mv` so history follows.

## Consequences

- Clear dependency direction; the CLI builds without egui/wgpu (small binary).
- Each app composes its own UI from shared widgets.
- One-off churn in module paths; CI builds three binaries.

## Alternatives considered

- One crate with cargo features: `cfg` sprawl in the UI and a Lite that is
  "the full app minus features".
- Separate repositories: duplicated DSP and release machinery.
