# Rust Coding Agent MVP

This repository contains a CLI-first prototype coding agent written in Rust. It follows the MVP shape from `goal/goal.md`: a planner, an executor with local tools, a verifier stage, short-term Markdown memory, long-term SQLite memory, and OpenAI Responses API integration with default model `gpt-5.4`.

The shared tool registry now also includes a Perplexity-backed `web_search` tool, so execution workers can fetch current web results when `PERPLEXITY_API_KEY` is available.

## Commands

```bash
cargo run -- plan "Add a small helper function"
cargo run -- chat "What does this repository do?"
cargo run -- exec "Create examples/demo/hello.html with a single welcome message"
cargo run -- review
cargo run -- tool add shell-safe --description "Allow a safe command prefix" --command "cargo test"
cargo run -- skill add repo-style --description "Local coding style note" --content "Prefer small patches."
cargo run -- mcp add local-docs --description "Example MCP registration" --command "npx @modelcontextprotocol/server-filesystem ."
```

During `plan`, `chat`, and `exec`, the CLI now prints live `[agent]` progress lines so you can see when the agent is thinking, calling tools, running verification, or repairing a failed pass.

## Configuration

The first run creates `agent.config.json`. Important defaults:

- `model`: `gpt-5.4`
- `reasoning_effort`: `medium`
- `approval_mode`: `prompt`
- `test_command`: `cargo test`
- `build_command`: `cargo check`

Set `OPENAI_API_KEY` before using `plan`, `chat`, `exec`, or provider-backed `review`.
Set `PERPLEXITY_API_KEY` before using the `web_search` tool.
The CLI also auto-loads a local `.env` file if present.
A repo `.gitignore` is included so `.env`, runtime state, and demo outputs are not committed accidentally.

## Memory Design

Short-term memory lives in Markdown under `.agent/runs/<run-id>/`:

- `working-memory.md`: transient findings, tool outputs, verifier notes
- `plan.md`: the run-specific plan
- `summary.md`: final outcome and verification snapshot

Long-term memory lives in SQLite at `.agent/store/runs.sqlite`:

- run metadata
- plan JSON
- tool call history
- patch artifacts
- verification reports

This split keeps volatile run reasoning easy to inspect and edit while preserving durable audit history in a queryable store.

## Demo

The intended live demo is a small edit task with a real API key:

```bash
export OPENAI_API_KEY=...
cargo run -- exec "Create examples/demo/hello.html with a title, a short body, and simple inline CSS."
```

or:

```bash
cp .env.example .env
# edit .env and add your real key
scripts/run_live_demo.sh html
```

If you prefer a code example:

```bash
export OPENAI_API_KEY=...
cargo run -- exec "Create examples/demo/loop.py that prints numbers 0 through 4 using a Python for loop."
```

See `examples/demo-task.md` for a fuller walkthrough.

For a one-command live demo:

```bash
export OPENAI_API_KEY=...
scripts/run_live_demo.sh html
scripts/inspect_latest_run.sh
scripts/validate_live_demo.sh html
```

`scripts/inspect_latest_run.sh` uses Python's built-in SQLite support, so it does not require the `sqlite3` shell tool.
`scripts/validate_live_demo.sh` checks the latest run for execute-mode evidence, verification success, the expected generated file, and Markdown run artifacts.
`scripts/complete_live_demo.sh` chains the live run, inspection, and validation into one command.
