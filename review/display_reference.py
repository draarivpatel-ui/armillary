#!/usr/bin/env python3
"""Run Hermes v1.1.2's own _dedupe_display_generations for one invented row set."""
import json
import os
import sys
import types

upstream = os.environ.get("HERMES_UPSTREAM")
if not upstream:
    print("HERMES_UPSTREAM is not set", file=sys.stderr)
    sys.exit(2)
sys.path.insert(0, upstream)

# persistence.sqlite._schema imports only safe_json_loads from utils at module import time.
# Supplying that one symbol avoids importing Hermes' YAML configuration stack in this reference harness.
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
    with open(sys.argv[1], "r", encoding="utf-8") as f:
        rows = json.load(f)
    for row in rows:
        ident = row.get("display_identity")
        if isinstance(ident, str):
            row["display_identity"] = bytes.fromhex(ident)
    shown = _dedupe_display_generations(Holder(), rows, drop_removed=True)
    json.dump([
        {
            "id": row["id"],
            "content": row["content"],
            "active": row["active"],
            "compacted": row["compacted"],
        }
        for row in shown
    ], sys.stdout, separators=(",", ":"))
    sys.stdout.write("\n")

if __name__ == "__main__":
    main()
