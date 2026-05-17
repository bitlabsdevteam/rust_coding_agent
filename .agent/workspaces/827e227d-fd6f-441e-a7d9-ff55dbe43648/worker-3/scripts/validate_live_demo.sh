#!/usr/bin/env bash

set -euo pipefail

TASK_TYPE="${1:-html}"

python3 - "$TASK_TYPE" <<'PY'
import json
import pathlib
import sqlite3
import sys

task_type = sys.argv[1]
expected_file = {
    "html": pathlib.Path("examples/demo/hello.html"),
    "python": pathlib.Path("examples/demo/loop.py"),
}.get(task_type)

if expected_file is None:
    print(f"Unknown task type: {task_type}")
    print("Usage: scripts/validate_live_demo.sh [html|python]")
    sys.exit(2)

db_path = pathlib.Path(".agent/store/runs.sqlite")
if not db_path.exists():
    print("Run store is missing. Execute a live demo first.")
    sys.exit(1)

conn = sqlite3.connect(db_path)
try:
    row = conn.execute(
        "select run_id, mode, summary, changed_files_json, verification_passed "
        "from runs order by started_at desc limit 1"
    ).fetchone()
finally:
    conn.close()

if row is None:
    print("No runs recorded. Execute a live demo first.")
    sys.exit(1)

run_id, mode_json, summary, changed_files_json, verification_passed = row
mode = json.loads(mode_json)
changed_files = json.loads(changed_files_json or "[]")

errors = []
if mode != "execute":
    errors.append(f"latest run mode was {mode!r}, expected 'execute'")
if verification_passed != 1:
    errors.append("latest run did not pass verification")
if str(expected_file) not in changed_files:
    errors.append(f"expected changed file {expected_file} not recorded in latest run")
if not expected_file.exists():
    errors.append(f"expected output file {expected_file} does not exist")

run_dir = pathlib.Path(".agent/runs") / run_id
for required in ["working-memory.md", "plan.md", "summary.md"]:
    if not (run_dir / required).exists():
        errors.append(f"missing markdown artifact: {(run_dir / required)}")

if errors:
    print("Live demo validation failed:")
    for error in errors:
        print(f"- {error}")
    sys.exit(1)

print("Live demo validation passed.")
print(f"run_id={run_id}")
print(f"summary={summary}")
print(f"changed_files={', '.join(changed_files) if changed_files else '(none)'}")
print(f"run_dir={run_dir}")
PY
