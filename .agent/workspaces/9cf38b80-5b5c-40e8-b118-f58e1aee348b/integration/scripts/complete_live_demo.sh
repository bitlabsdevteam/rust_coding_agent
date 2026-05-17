#!/usr/bin/env bash

set -euo pipefail

TASK_TYPE="${1:-html}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

bash "$SCRIPT_DIR/run_live_demo.sh" "$TASK_TYPE"
echo
bash "$SCRIPT_DIR/inspect_latest_run.sh"
echo
bash "$SCRIPT_DIR/validate_live_demo.sh" "$TASK_TYPE"
