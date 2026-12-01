# Architecture decision records

Significant decisions about Seventy3's architecture, one short file each.

- Name: `NNNN-short-title.md`, numbered in order; numbers are never reused.
- Sections: **Status**, **Context**, **Decision**, **Consequences**,
  **Alternatives considered**.
- Status: *Proposed* → *Accepted* (or *Rejected*); a later ADR can make an
  earlier one *Superseded by NNNN*. Accepted ADRs are not rewritten. A
  change of mind is a new ADR.

| ADR | Title | Status |
|---|---|---|
| [0001](0001-record-architecture-decisions.md) | Record architecture decisions | Accepted |
| [0002](0002-workspace-and-shared-crates.md) | Cargo workspace with shared crates for Seventy3, Seventy3 Lite and the CLI | Accepted |
| [0003](0003-parameter-registry.md) | A typed parameter registry is the single source of truth for DSP parameters | Accepted |
| [0004](0004-profiles-are-declarative-data.md) | NR profiles are versioned, declarative data, strictly validated | Accepted |
| [0005](0005-one-engine-live-and-offline.md) | Live and offline processing use one engine | Accepted |
| [0006](0006-metrics-and-pesq.md) | In-app metrics exclude PESQ; reference-free and reference-based kept apart | Accepted |
| [0007](0007-lite-separate-binary-same-release.md) | Seventy3 Lite is a separate binary in the same repository and release | Accepted |

| [0008](0008-platforms-and-signing.md) | Lite and the CLI on Windows, Linux and macOS; no paid code signing | Accepted |

Background for 0002–0008: [`docs/design/nr-platform-proposal.md`](../design/nr-platform-proposal.md).
