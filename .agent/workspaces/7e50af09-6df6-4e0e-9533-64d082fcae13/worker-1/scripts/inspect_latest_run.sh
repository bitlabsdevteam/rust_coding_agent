#!/usr/bin/env bash

set -euo pipefail

echo "Latest SQLite runs:"
python3 - <<'PY'
import pathlib
import sqlite3

db_path = pathlib.Path(".agent/store/runs.sqlite")
if not db_path.exists():
    print("(run store missing)")
else:
    conn = sqlite3.connect(db_path)
    try:
        rows = conn.execute(
            "select run_id, mode, verification_passed, started_at, finished_at "
            "from runs order by started_at desc limit 5"
        ).fetchall()
    finally:
        conn.close()

    if not rows:
        print("(no runs recorded)")
    else:
        for row in rows:
            print(" | ".join("" if value is None else str(value) for value in row))
PY

echo
echo "Latest markdown run directories:"
if [[ -d ".agent/runs" ]]; then
  find .agent/runs -maxdepth 1 -mindepth 1 -type d | sort | tail -n 5
else
  echo "(no run directories yet)"
fi
