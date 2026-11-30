#!/usr/bin/env bash
# Regenerates THIRD_PARTY_CRATES.txt: the licence notices of the Rust crates
# built into seventy3.exe, which Settings > About shows. Run it after any
# dependency change; CI fails if the file is out of date.
#
# Needs cargo-about 0.9.3:
#   cargo install cargo-about --locked --features cli --version 0.9.3
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo fetch --locked --quiet
cargo about generate --frozen \
    -c tools/licenses/about.toml \
    -o THIRD_PARTY_CRATES.txt \
    tools/licenses/about.hbs
# Some crates' licence files use CRLF; keep one line-ending style.
tr -d '\r' < THIRD_PARTY_CRATES.txt > THIRD_PARTY_CRATES.txt.tmp
mv THIRD_PARTY_CRATES.txt.tmp THIRD_PARTY_CRATES.txt
echo "wrote THIRD_PARTY_CRATES.txt"
