#!/usr/bin/env python3
"""Run Hermes v1.1.2's own _dedupe_display_generations over one invented state.db."""
import json
import os
import sqlite3
import subprocess
import sys
import types

upstream = os.environ.get("HERMES_UPSTREAM")
if not upstream:
    print("HERMES_UPSTREAM is not set", file=sys.stderr)
    sys.exit(2)
pinned = "d8778557d325ba4ad5c7da02ec9717c7e7b72e66"
head = subprocess.check_output(["git", "-C", upstream, "rev-parse", "HEAD"], text=True).strip()
if head != pinned:
    print(f"upstream commit {head} is not pinned {pinned}", file=sys.stderr)
    sys.exit(2)
sys.path.insert(0, upstream)

utils = types.ModuleType("utils")
def safe_json_loads(text, default=None, *_args, **_kwargs):
    try:
        return json.loads(text)
    except Exception:
        return default
utils.safe_json_loads = safe_json_loads
sys.modules["utils"] = utils

from persistence.sqlite.conversation._store.messages import _dedupe_display_generations

class Holder:
    pass

def main():
    conn = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
    conn.row_factory = sqlite3.Row
    rows = [dict(r) for r in conn.execute("SELECT * FROM messages WHERE session_id = 's1' ORDER BY id ASC")]
    conn.close()
    members = {}
    first = {}
    shown = _dedupe_display_generations(Holder(), rows, drop_removed=True, members=members, first_ids=first)
    json.dump({
        "ids": [r["id"] for r in shown],
        "rows": [{"id": r["id"], "content": r["content"], "active": r["active"], "compacted": r["compacted"]} for r in shown],
        "first": {str(k): v for k, v in first.items()},
    }, sys.stdout, separators=(",", ":"))
    sys.stdout.write("\n")

if __name__ == "__main__":
    main()
