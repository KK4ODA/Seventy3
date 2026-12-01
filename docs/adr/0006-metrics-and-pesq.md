# 0006. In-app metrics exclude PESQ; reference-free and reference-based kept apart

**Status:** Accepted (2026-12-01)

## Context

PESQ (ITU-T P.862) and the composite measures built on it were useful in the
0.2.5 tuning, but PESQ is covered by patents and licensing terms, and on SSB
audio it compressed differences that listening and a musical-noise measure
showed clearly. Real recordings have no clean reference.

## Decision

- The apps and the `s73` CLI implement only openly usable metrics: STOI and
  ESTOI (band-limited to the receiver passband), SI-SDR, log-spectral
  distance, segmental SNR (reference-based); noise removed, the musical-noise
  index (log kurtosis ratio), residual tonality, level stability, speech
  preservation, onset preservation, clipping (reference-free); CW decode and
  envelope metrics; latency and CPU.
- PESQ and the composite measures stay optional in `tools/nr-bench` (Python,
  user-installed).
- Every report labels each metric as reference-based or reference-free and
  states its limits; human A/B results are reported alongside.

## Consequences

No licensing exposure in distributed binaries. Optimisation objectives are
built from constrained combinations of these metrics, not a single score.

## Alternatives considered

Bundling PESQ: licensing risk, and not a better guide on this audio.
