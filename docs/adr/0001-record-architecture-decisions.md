# 0001. Record architecture decisions

**Status:** Proposed (2026-12-01)

## Context

Seventy3 is growing from one TS-480 application into a platform: two products,
a headless engine, recording and optimisation tooling. Decisions about crate
boundaries, file formats and compatibility will outlive the code that first
implements them, and need to be findable later.

## Decision

Keep architecture decision records in `docs/adr/`, in the format described in
`docs/adr/README.md`.

## Consequences

Decisions get a short, reviewable home; superseding is explicit. Small,
reversible choices stay in commit messages and code comments.

## Alternatives considered

Design notes in the README or wiki only: harder to find and to see what is
current.
