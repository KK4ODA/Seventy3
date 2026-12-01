# 0005. Live and offline processing use one engine

**Status:** Accepted (2026-12-01)

## Context

Optimisation and evaluation are only meaningful if offline results predict
what is heard live. The current `audio::chain::Chain` is already pure,
block-based (480 samples at 48 kHz) and deterministic; `examples/nr_file.rs`
and `examples/nr_bench.rs` run it offline.

## Decision

A single `Processor` in `s73-dsp`, built from a profile, is driven by the live
audio engine, the Audio Lab and the `s73` CLI alike. Inputs not at 48 kHz are
converted by the same `Resampler` the live engine uses. Processing is
single-threaded per stream with fixed block size and fixed seeds;
parallelism is across files only. No second implementation (Python or
otherwise) is used for optimisation.

## Consequences

- Equivalence is testable: offline output must equal the live chain's output
  for the same input, bit for bit on the same machine.
- Research tooling in Python may compute metrics, but processing always goes
  through `s73`.

## Alternatives considered

A Python or vectorised re-implementation for faster search: diverges from what
users hear, and the Rust engine is already faster than real time by a wide
margin.
