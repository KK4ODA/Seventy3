# 0008. Lite and the CLI on Windows, Linux and macOS; no paid code signing

**Status:** Accepted (2026-12-01)

## Context

Seventy3 Lite serves radios other than the modified TS-480, whose owners use
Windows, Linux and macOS. The full Seventy3 depends on the RTL-SDR (WinUSB)
and is tested on Windows. Code signing certificates (Azure Trusted Signing,
Apple Developer Program) cost money every year.

## Decision

- Seventy3 Lite and the `s73` CLI ship for Windows (portable `.exe`), Linux
  (x86_64 AppImage) and macOS (universal `.app` in a `.zip`) from Lite's first
  release. The full Seventy3 stays Windows-only.
- No paid code signing. Integrity of updates continues to rest on the
  Ed25519-signed release manifest. macOS builds are ad-hoc signed (free;
  required for Apple Silicon binaries) but not notarised.
- First-run steps are documented per platform: Windows SmartScreen *More info
  → Run anyway*; macOS *System Settings → Privacy & Security → Open Anyway*
  (or `xattr -dr com.apple.quarantine`).
- The updater swaps the right artefact per platform (`.exe`, AppImage, `.app`)
  and falls back to opening the release page if it can't.

## Consequences

- CI gains Linux and macOS build, test and packaging jobs.
- Audio-device heuristics are tested per platform.
- Some first-run friction for new users, mitigated by the guides.

## Alternatives considered

Paid signing on Windows and macOS (smoother first run, ongoing cost); Windows
first with other platforms later (less work at launch, smaller audience).
