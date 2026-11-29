#!/bin/sh
# questdb-test/: what the gateway sends, against a real QuestDB in Docker (testcontainers).
# Cargo runs from outside the repo: the repo's .cargo/config.toml builds for the ESP32-S3, and
# Cargo reads config from the working directory up, not from the manifest's.
set -e
repo=$(cd "$(dirname "$0")/.." && pwd)
cd "${TMPDIR:-/tmp}"
cargo +stable test --manifest-path "$repo/questdb-test/Cargo.toml" "$@"
