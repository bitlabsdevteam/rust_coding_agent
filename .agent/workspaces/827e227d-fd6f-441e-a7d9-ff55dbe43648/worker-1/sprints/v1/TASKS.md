- [x] Task 1: Initialize the Rust CLI project and baseline configuration layout (P0)
  - Acceptance: Cargo project builds; CLI exposes `chat`, `plan`, `exec`, `review`, `tool`, `skill`, and `mcp`; config and workspace paths are defined.
  - Files: `Cargo.toml`, `src/main.rs`, `src/cli.rs`, `src/config.rs`
  - Completed: 2026-05-17 — Rust crate initialized, CLI surface added, and `agent.config.json` bootstraps on first run.

- [x] Task 2: Implement core domain types and SQLite-backed run store (P0)
  - Acceptance: The project can create a run record, persist plans/tool calls/patches/summaries, and read prior run metadata from a local SQLite file.
  - Files: `src/domain.rs`, `src/store.rs`, `src/errors.rs`
  - Completed: 2026-05-17 — SQLite run store persists runs, plans, tool calls, patches, and verification reports.

- [x] Task 3: Implement OpenAI provider adapter and structured planner output (P0)
  - Acceptance: Planner requests use the real OpenAI Responses API, default to `gpt-5.4`, and parse a structured execution plan from the model response.
  - Files: `src/provider/mod.rs`, `src/provider/openai.rs`, `src/planner.rs`
  - Completed: 2026-05-17 — OpenAI Responses API adapter, JSON-schema planning, and structured executor decisions are wired into runtime commands.

- [x] Task 4: Implement local tools, approval policy, and patch artifact generation (P0)
  - Acceptance: The runtime can list files, search files, read files, run approved commands, and apply patch-based file updates while recording diffs.
  - Files: `src/tools.rs`, `src/approval.rs`, `src/patch.rs`
  - Completed: 2026-05-17 — Local file tools, guarded shell execution, `git_*` helpers, and unified diff patch artifacts are implemented.

- [x] Task 5: Implement executor loop, verifier stage, and Markdown short-term memory (P0)
  - Acceptance: `agent exec` can plan, execute one task loop with tool usage, write per-run Markdown notes, run verification, and repair once on verifier failure.
  - Files: `src/executor.rs`, `src/verifier.rs`, `src/memory.rs`
  - Completed: 2026-05-17 — Executor loop, one repair pass, verifier checks, and per-run Markdown memory are working.

- [x] Task 6: Implement `chat` and `review` flows on top of the shared runtime (P1)
  - Acceptance: `chat` can answer repo questions in read-only mode and `review` summarizes the current repo state or latest run using stored evidence.
  - Files: `src/runtime.rs`, `src/review.rs`
  - Completed: 2026-05-17 — Shared runtime dispatches `chat` and `review`, and `review` runs successfully without prior history.

- [x] Task 7: Implement extensibility manifests for tools, skills, and MCP servers (P1)
  - Acceptance: Users can add/list tool, skill, and MCP definitions via CLI commands, persisted under a local `.agent/` directory and loaded into runtime context.
  - Files: `src/extensibility.rs`, `src/cli.rs`, `.agent/.gitkeep`
  - Completed: 2026-05-17 — `tool add/list`, `skill add/list`, and `mcp add/list` persist and reload local manifest files.

- [x] Task 8: Add tests for approval logic, plan parsing, patch generation, memory policy, and store behavior (P1)
  - Acceptance: Targeted tests cover the MVP’s core safety and persistence behavior and pass locally with `cargo test`.
  - Files: `src/*`, `tests/*.rs`
  - Completed: 2026-05-17 — Added seventeen passing tests for CLI behavior, dotenv loading, demo scripts, completion scripts, validation scripts, approval, response parsing, argument validation, diff generation, patch application, verifier logic, store persistence, and Markdown memory writes.

- [x] Task 9: Write demo documentation and verify the agent on a small code generation task (P1)
  - Acceptance: The repo contains concise usage docs, a demo command for creating a small HTML or Python example, and recorded verification notes for the run path.
  - Files: `README.md`, `AGENT.md`, `examples/demo-task.md`
  - Completed: 2026-05-17 — The OpenAI-backed live demo created `examples/demo/hello.html`, wrote Markdown run artifacts, recorded the run in SQLite, and passed validation via `scripts/complete_live_demo.sh html`.
