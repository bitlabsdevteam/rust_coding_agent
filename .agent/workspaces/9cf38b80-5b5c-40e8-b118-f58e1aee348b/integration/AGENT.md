# Repository Instructions

- Keep the prototype simple and local-first.
- Default provider behavior is OpenAI Responses API with model `gpt-5.4`.
- Short-term run memory belongs in Markdown files under `.agent/runs/`.
- Long-term audit history belongs in SQLite under `.agent/store/runs.sqlite`.
- Prefer narrow patches and safe shell commands over broad repo rewrites.
- Treat tools, skills, and MCP entries as local manifests first; deeper runtime integration can happen in later sprints.
