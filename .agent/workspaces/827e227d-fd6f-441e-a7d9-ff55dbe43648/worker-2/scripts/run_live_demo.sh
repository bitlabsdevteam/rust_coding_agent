#!/usr/bin/env bash

set -euo pipefail

TASK_TYPE="${1:-html}"

if [[ -f ".env" ]]; then
  # Load local demo credentials if present.
  set -a
  source .env
  set +a
fi

if [[ -z "${OPENAI_API_KEY:-}" && -n "${openai_OPENAI_API_KEY:-}" ]]; then
  export OPENAI_API_KEY="$openai_OPENAI_API_KEY"
fi

if [[ -z "${OPENAI_API_KEY:-}" ]]; then
  echo "OPENAI_API_KEY is not set."
  echo "Export a real API key or place it in .env, then rerun this script."
  exit 1
fi

case "$TASK_TYPE" in
  html)
    TASK='Create examples/demo/hello.html with a centered heading, a short paragraph, and subtle inline styling.'
    ;;
  python)
    TASK='Create examples/demo/loop.py that prints numbers 0 through 4 using a Python for loop.'
    ;;
  *)
    echo "Unknown task type: $TASK_TYPE"
    echo "Usage: scripts/run_live_demo.sh [html|python]"
    exit 2
    ;;
esac

echo "Running live demo task:"
echo "$TASK"
echo

cargo run -- exec "$TASK"

echo
echo "Expected evidence after a successful run:"
echo "- Generated file under examples/demo/"
echo "- Markdown memory under .agent/runs/<run-id>/"
echo "- SQLite run history in .agent/store/runs.sqlite"
