# 0007. Seventy3 Lite is a separate binary in the same repository and release

**Status:** Accepted (2026-12-01)

## Context

Seventy3 Lite is an audio-only, radio-agnostic product. It must share the
engine, profiles, recordings and tooling with Seventy3, feel purpose-built,
and update safely without doubling release work.

## Decision

- `seventy3-lite.exe` is built from `apps/seventy3-lite` in the same
  workspace, versioned and released together with `seventy3.exe` and the
  `s73` CLI under one tag and one signed `release.json` (which already lists
  several files). Each app updates only its own executable.
- Each app keeps its own settings file; the station library (stations,
  profiles and history, recordings, datasets, optimisation runs) is a shared,
  user-visible folder both apps use: `Documents\Seventy3` by default
  (`~/Documents/Seventy3` on Linux and macOS), changeable in Settings.
- Seventy3 (modified TS-480 with the IF tap) stays Windows-only; Lite and the
  CLI are built for Windows, Linux and macOS ([ADR-0008](0008-platforms-and-signing.md)).
- Lite needs no CAT, SDR or network; optional CAT is read-only.

## Consequences

- One changelog with sections for Both / Seventy3 / Lite.
- Lite and the CLI can be built for Linux and macOS later at low cost.

## Alternatives considered

Independent versioning per product: more release overhead, profile
compatibility harder to reason about.
