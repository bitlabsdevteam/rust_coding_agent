I want you to build a custom coding agent as below proposed solution.


  # Prototype Coding Agent MVP Plan

  ## Summary

  Build a CLI-first custom coding agent with a 2-agent core:

  - PlannerAgent: turns a user request into a decision-complete task plan
  - ExecutorAgent: explores the repo, uses tools, proposes edits, runs checks, and reports results

  Do not make evaluator a permanent third agent in v1. Instead, implement evaluation as a verification stage that the executor must run before finishing. This keeps the MVP simpler while
  still teaching the same core lessons: planning, tool use, sandboxing, diff generation, and self-checking.

  Target outcome:

  - A local coding agent that can inspect a repo, answer code questions, propose/edit files, run safe commands, and summarize results
  - Strong learning value over production completeness
  - Clean enough architecture that a later v2 can add true subagents and multi-provider support

  ## Implementation Changes

  ### 1. Product shape

  - Build a local CLI app in TypeScript + Node.js
  - Commands:
      - agent chat "<task>"
      - agent plan "<task>"
      - agent exec "<task>"
      - agent review
  - Support two session modes:
      - plan-only: read/search only, no mutations
      - execute: allow file edits and command execution subject to approval policy

  ### 2. Core runtime

  - ProviderAdapter interface for model calls
      - v1 implementation: OpenAI-only
      - keep the interface thin so Anthropic can be added later
  - ToolRegistry with a minimal tool set:
      - read_file
      - search_files
      - list_files
      - run_command
      - apply_patch
      - git_status
      - optional git_diff
  - ApprovalPolicy layer:
      - allow read-only tools by default
      - require confirmation for destructive commands, networked commands, or wide-scope edits
  - RunStore:
      - persist sessions, prompts, plans, tool calls, outputs, and patch summaries in SQLite or local JSON
      - SQLite is preferred for learning because it gives you structured replay/debugging

  ### 3. Agent behavior

  - PlannerAgent
      - receives user task + repo context summary
      - outputs a structured plan with steps, risks, assumptions, and success criteria
      - in plan-only mode, stops after plan output
  - ExecutorAgent
      - executes the approved plan step-by-step
      - maintains a short working memory: findings, open questions, completed steps
      - generates file patches instead of freeform overwrite behavior
  - Verifier stage
      - runs after edits
      - checks:
          - did the requested files change?
          - do targeted tests/build checks pass?
          - are there obvious diff smells?
          - is the final summary consistent with the actual diff?
      - if verification fails, loop once back to executor with the failure reason

  ### 4. Repo and prompt contracts

  - Support project instructions via AGENT.md at repo root
  - Support local config via agent.config.json
  - Proposed config fields:
      - model
      - reasoning_effort
      - approval_mode
      - allowed_command_prefixes
      - test_command
      - build_command
  - Proposed internal types:
      - TaskRequest
      - ExecutionPlan
      - PlanStep
      - ToolCall
      - ToolResult
      - ApprovalDecision
      - PatchArtifact
      - VerificationReport
      - RunSummary

  ### 5. MVP boundaries

  Include:

  - local repo awareness
  - structured planning
  - safe tool use
  - patch-based edits
  - targeted command execution
  - verification loop
  - session logs

  Do not include yet:

  - background cloud workers
  - true parallel subagents
  - IDE extension
  - browser automation
  - autonomous PR creation
  - long-term memory beyond per-run history

  ## Test Plan

  - Unit tests
      - planner output schema validation
      - approval policy decisions
      - tool argument validation
      - verification decision logic
  - Integration tests
      - user asks a repo question and agent answers from file reads only
      - user asks for a small edit and agent produces a patch
      - user asks for a change requiring tests and verifier runs configured checks
      - unsafe command triggers approval instead of executing directly
      - failed verification causes one repair loop
      - “Find the bug in X and propose a fix”
      - “Add a small function and update tests”
      - “Review my current diff for likely regressions”

  ## Assumptions And Defaults

  - Start greenfield; current workspace is empty
  - CLI-first is the correct surface for the prototype
  - OpenAI-first provider abstraction is the right MVP tradeoff
  - Codex-style runtime with Claude-style explicit planning is the recommended design
  - Evaluator should be a stage, not a standalone always-on agent, for v1
  - TypeScript/Node is preferred over Python here because it maps cleanly to CLI/tool orchestration and future IDE integration
  - Success for MVP means: useful on small local repos, understandable architecture, reproducible runs, and safe behavior


Follow below instructions:
1. You will design and split them into sprints prd.md and tasks.md with prd and dev command
2. Build them to ensure it can run with the OpenAI API key in the CLI. Like, Codex
3. Test the entire with a small test like create a single HTML page or a for loop in Python.
4. The coding agent can add tools, skills, and MCP. Like, Codex.
5. YOu will use short-term memory by creating MD files
6. You will use SQLite file based for long-term memory 
7. You will decide what to store as long , short-term memory based on Harness Engineering.
8. You must follow the proposed solution above and Codex. Not overwhelmed. Make it as simple and easy for prototype and MVP.
9. The ultimate outcome must be ready to demo and use for build applications like COdex.
10. You must STOP all tasks and threads when all above are done.


## TECHSTACK
1. RUST
2. SQLIte
3. MD file

## RUles
- No mock LLM inference and APIs
- All APIS must be real and production uses.
- Deafult LLM model is GPT 5.4 OpenAI.