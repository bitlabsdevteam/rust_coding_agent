# Operations Runbook

## Install and Upgrade

Install the packaged CLI locally:

```bash
cargo install --path . --bin agent --force
```

Upgrade by re-running the same command from a newer checkout. The install keeps user state under `.agent/`.

## Required Environment

- `OPENAI_API_KEY`: required for `plan`, `chat`, `exec`, provider-backed `review`, and production smoke with live provider calls.
- `PERPLEXITY_API_KEY`: required only when the `web_search` tool is used.

The CLI also loads `.env` automatically when present.

## Important Config Flags

- `degraded_mutation_mode=false`: provider outages do not mutate files unless explicitly enabled.
- `extension_runtime_enabled=true`: allows runnable registry tools and MCP integrations.
- `secret_redaction_mode=strict`: redacts obvious secrets before Markdown and SQLite persistence.
- `workspace_cleanup_on_exit=true`: removes supervisor integration workspaces after the final review decision.
- `log_format=console|json`: human-readable progress or JSON event lines.

## Failure Classes

- `auth/config error`: missing or invalid provider credentials.
- `transient API outage`: timeouts, 429s, and 5xx provider responses.
- `malformed output`: provider returned unusable JSON or missing structured text.
- `model refusal`: provider rejected the request.
- `provider error`: uncategorized provider-side failure.
- `stale_review_requires_repair`: integration workspace diverged before merge approval.

## Recovery

- Provider outage during `exec`:
  - default behavior is read-only recovery.
  - restore provider access and rerun, or explicitly enable `degraded_mutation_mode=true`.
- Review stale conflict:
  - inspect `.agent/workspaces/<group>/conflicts/<review-item>.md`.
  - run `agent repair <review-item> --reason "..."`
- Store issues:
  - inspect `.agent/store/runs.sqlite`
  - check `schema_migrations`, `provider_failures`, `redaction_events`, and `extension_invocations`
- Secret persistence concern:
  - search `.agent/runs` and `.agent/store/runs.sqlite` after reproduction.
  - with `secret_redaction_mode=strict`, obvious secrets should appear only as `[redacted sensitive line]`.

## Acceptance Smoke

Offline verification:

```bash
scripts/production_smoke.sh --offline
```

Live provider smoke with real credentials:

```bash
export OPENAI_API_KEY=...
scripts/production_smoke.sh --live
```
