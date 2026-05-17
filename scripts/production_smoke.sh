#!/usr/bin/env bash
set -euo pipefail

mode="${1:---offline}"

case "$mode" in
  --offline)
    cargo fmt --all -- --check
    cargo test
    ;;
  --live)
    : "${OPENAI_API_KEY:?OPENAI_API_KEY must be set for --live smoke}"
    cargo test
    cargo run --bin agent -- plan "Summarize this repository in one sentence"
    cargo run --bin agent -- chat "What is the purpose of the compact command?"
    cargo run --bin agent -- exec "Create examples/demo/hello.html with a title and one sentence."
    ;;
  *)
    echo "usage: $0 [--offline|--live]" >&2
    exit 1
    ;;
esac
