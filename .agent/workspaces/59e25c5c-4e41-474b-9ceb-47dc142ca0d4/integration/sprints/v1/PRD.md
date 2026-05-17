# Sprint v1 PRD

## Sprint Overview

Sprint v1 delivers a CLI-first Rust coding agent MVP that can plan work, inspect a local repository, execute safe tools, write patch-based edits, persist short-term and long-term memory, and verify its own changes before finishing. The scope is intentionally narrow: one OpenAI-backed provider, one local runtime, and a clean architecture that can be demoed on small coding tasks without adding multi-agent or cloud complexity.

## Goals

- Ship a runnable Rust CLI with `chat`, `plan`, `exec`, and `review` commands.
- Support a real OpenAI Responses API integration using `OPENAI_API_KEY` and default model `gpt-5.4`.
- Implement local tools, approval policy, patch artifacts, and a one-pass verification loop.
- Persist short-term memory in Markdown files and long-term run history in SQLite.
- Allow users to register tools, skills, and MCP servers through local manifests/config so the prototype is extensible like Codex.

## User Stories

- As a developer, I want to ask the agent for a plan so that I can review the intended work before allowing mutations.
- As a developer, I want the agent to inspect files and run constrained commands so that it can answer repo questions and implement small changes.
- As a developer, I want the agent to produce file patches and verification results so that I can trust what it changed.
- As a developer, I want per-run Markdown memory and SQLite history so that I can replay prior work and understand the agent's decisions.
- As a developer, I want to register tools, skills, and MCP endpoints so that the agent can grow without changing the core runtime.

## Technical Architecture

### Stack

- Rust CLI application
- SQLite for long-term run storage
- Markdown files for short-term memory
- OpenAI Responses API over HTTPS

### Component Diagram

```text
+------------------+      +----------------------+      +------------------+
| CLI Commands     | ---> | Agent Runtime        | ---> | Provider Adapter |
| chat/plan/exec   |      | planner/executor     |      | OpenAI Responses |
| review/tool/...  |      | verifier/memory      |      +------------------+
+------------------+      +----------+-----------+
                                      |
                     +----------------+----------------+
                     |                                 |
                     v                                 v
              +-------------+                   +--------------+
              | ToolRegistry|                   | ApprovalPolicy|
              | files/cmd   |                   | safe/confirm  |
              +------+------+                   +------+-------+
                     |                                  |
                     v                                  v
              +-------------+                   +--------------+
              | Workspace FS|                   | PatchArtifacts|
              +-------------+                   +--------------+
                     |
                     v
       +---------------------------+     +---------------------------+
       | Short-Term Memory (MD)    |     | Long-Term Memory (SQLite) |
       | run notes, plan, summary  |     | runs, plans, tools, diffs |
       +---------------------------+     +---------------------------+
```

### Data Flow

1. User invokes a CLI command with a task.
2. Runtime loads config, `AGENT.md`, manifests, and repo context.
3. Planner produces a structured plan and success criteria.
4. Executor loops through tool calls and patch proposals.
5. Runtime applies edits, records patch artifacts, and writes Markdown working memory.
6. Verifier runs targeted checks and validates diff/summary consistency.
7. Final run summary is stored in SQLite and rendered to the terminal.

## Out of Scope

- Multi-provider support beyond OpenAI
- Background workers or remote orchestration
- IDE/editor integrations
- Browser automation
- Parallel subagents
- Autonomous PR creation or hosted services

## Dependencies

- Rust toolchain with Cargo
- OpenAI API key provided through `OPENAI_API_KEY`
- Network access at runtime for OpenAI API calls
- Local shell environment for safe command execution
