#!/usr/bin/env bash
set -euo pipefail
echo "Checking agent core boundary (--no-default-features)..."
cargo build -p quarterdeck-core --lib --no-default-features
echo "Core boundary check passed: core compiles without adapter code."
