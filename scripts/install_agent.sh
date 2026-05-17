#!/usr/bin/env bash
set -euo pipefail

cargo install --path . --bin agent --force
echo "installed: $(command -v agent)"
