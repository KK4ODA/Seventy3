# 0003. A typed parameter registry is the single source of truth for DSP parameters

**Status:** Accepted (2026-12-01)

## Context

DSP parameters today are a mix of settings fields (`DspSettings`,
`Nr2Settings`, `Nr4Config`), tuning structs (`EmnrTuning`, `Nr4Advanced`) and
hard-coded constants. Profiles, validation, UI controls, the CLI, the docs and
the AI prompt all need the same facts about each parameter: type, unit,
default, recommended range, hard limits, dependencies, applicable modes,
whether a change needs a rebuild, and its effect on latency and CPU.

## Decision

Define every exposed parameter once, as a static `ParamDef` in `s73-dsp`, with
a stable dotted id (`nr2.floor_db`). Generate the JSON Schema, validation,
UI controls (by tier: basic, advanced, expert), CLI help, the Markdown
parameter reference and the prompt's parameter section from it.
Cross-parameter rules are declared, named constraints, not code in profiles.

Only parameters with a demonstrated, interpretable effect are exposed;
exclusions are documented with the evidence (see `tools/nr-bench/README.md`).

## Consequences

- Adding a parameter is one definition plus its wiring into the algorithm.
- Ids are a compatibility contract: renaming needs a migration entry.
- Prevents "arbitrary sliders": the tier and recommended range are part of
  the definition.

## Alternatives considered

Hand-written JSON Schema and UI per parameter: drifts out of sync.
