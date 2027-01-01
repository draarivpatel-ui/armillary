#!/usr/bin/env python3
"""Generate invented token-use archives and independently compute their smaller reports."""
import json
import sys
from pathlib import Path

T = 1_790_000_000_000
MAX_SAFE = 9_007_199_254_740_991
OWN_USAGE_ADAPTERS = {("test", "1"), ("claude-code", "1.9.2")}

def obs(i, sem, inp, out, at="default"):
    x = {"id": f"u{i}", "semantics": sem}
    if at == "default": at = T + i * 1000
    if at is not None: x["at"] = at
    if inp is not None: x["input_tokens"] = inp
    if out is not None: x["output_tokens"] = out
    return x

def msg(i, at=0):
    return {"id": f"m{i}", "at": T + at * 1000, "role": "user" if i == 0 else "assistant", "text": f"invented {i}"}

def session(native, kind="delta", agent="test-a", model="m1", project="/p/a", started=T, status="done", parent=None, version="1", rewrite=0):
    shapes = {
        "delta": [obs(0, "delta", 100, 20), obs(1, "delta", 150, 30)],
        "cumulative": [obs(0, "cumulative", 100, 20), obs(1, "cumulative", 250, 50)],
        "partial": [obs(0, "cumulative", 100, None), obs(1, "cumulative", 250, None)],
        "falling": [obs(0, "cumulative", 200, 30), obs(1, "cumulative", 100, 40)],
        "mixed": [obs(0, "delta", 100, 20), obs(1, "cumulative", 250, 50)],
        "unknown": [obs(0, "unknown", 100, 20)],
        "undated": [obs(0, "delta", 80, 10, None)],
        "huge": [obs(0, "delta", MAX_SAFE, 1)],
    }
    return {
        "native_id": native, "agent_id": agent, "project_root": project, "model": model, "status": status,
        "started_at": started, "ended_at": started + 5000, "parent_native": parent, "rewrite_prefix": rewrite,
        "adapter_id": "test", "adapter_version": version, "messages": [msg(0), msg(1, 1)], "observations": shapes.get(kind, []),
    }

def fork_pair(witness=True):
    parent, child = session("parent", "cumulative"), session("child", "cumulative", parent="parent")
    child["observations"] = [obs(2, "cumulative", 300, 60), obs(3, "cumulative", 360, 75)]
    child["started_at"] = T + 2000
    child["messages"][0]["id"] = parent["messages"][0]["id"] if witness else "child-first"
    return [parent, child]


def claude(native, model="sonnet", version="1.4.0", started=T, parent=None):
    s = session(native, "delta", agent="claude-code", model=model, started=started, parent=parent, version=version)
    s["adapter_id"] = "claude-code"
    return s

def shared_messages():
    return [
        {"id": "q1", "at": T + 1000, "role": "user", "text": "question"},
        {"id": "a1", "at": T + 2000, "role": "assistant", "text": "shared answer"},
    ]

def with_own(base, tag, start):
    return base + [
        {"id": "q" + tag, "at": T + start * 1000, "role": "user", "text": "question " + tag},
        {"id": "a" + tag, "at": T + (start + 1) * 1000, "role": "assistant", "text": "answer " + tag},
    ]

def claude_copy_case(kind):
    shared = shared_messages()
    if kind == "prefix":
        parent, child = claude("parent", started=T), claude("child", started=T + 1000)
        parent["messages"], child["messages"] = shared, shared + with_own([], "c", 3)
    elif kind == "disjoint":
        parent, child = claude("parent", started=T), claude("child", started=T + 1000)
        parent["messages"], child["messages"] = with_own(shared, "p", 3), with_own(shared, "c", 5)
    elif kind == "equal":
        parent, child = claude("first", started=T), claude("second", started=T + 1000)
        parent["messages"] = child["messages"] = shared
    else:
        parent, child = claude("parent", started=T), claude("helper", started=T + 1000, parent="parent")
        parent["messages"], child["messages"] = with_own(shared, "p", 3), with_own(shared, "h", 5)
    if kind == "helper":
        parent["adapter_version"] = child["adapter_version"] = "1.9.2"
    parent["observations"] = [obs(2, "delta", 100, 12)]
    child["observations"] = [obs(2, "delta", 100, 12)]
    if kind in ("disjoint", "helper"):
        parent["observations"].append(obs(4, "delta", 20, 2))
    if kind in ("prefix", "disjoint", "helper"):
        child["observations"].append(obs(4 if kind == "prefix" else 6, "delta", 40 if kind != "helper" else 10, 6 if kind != "helper" else 1))
    return [child, parent]

def one_case(i):
    k, n = i % 26, f"c{i:03d}"
    sessions, removed, pins, filt = [session(n, "delta")], [], [], {}
    if k == 1: sessions = [session(n, "cumulative")]
    elif k == 2: sessions = [session(n, "partial")]
    elif k == 3: sessions = [session(n, "falling")]
    elif k == 4: sessions = [session(n, "mixed")]
    elif k == 5: sessions = [session(n, "unknown")]
    elif k == 6: sessions = [session(n, "none")]
    elif k == 7: sessions = [session(n, "delta", rewrite=1)]
    elif k == 8: sessions, removed = [session(n), session("gone")], ["gone"]
    elif k == 9: sessions = fork_pair(True)
    elif k == 10:
        sessions = fork_pair(False)
        sessions[1]["observations"] = [obs(2, "delta", 30, 5)]
        sessions[1]["adapter_version"] = "2"
    elif k == 11:
        sessions = fork_pair(True)
        sessions[1]["observations"] = [obs(2, "cumulative", 300, 60, None), obs(3, "cumulative", 360, 75)]
    elif k == 20:
        sessions = fork_pair(True)
        sessions[1]["observations"] = [obs(2, "delta", 30, 5)]
    elif k == 12:
        sessions = [session(n, agent="test-a", version="1.1.0")]
        sessions[0]["adapter_id"] = "amp"
    elif k == 13:
        sessions = [session(n, agent="amp", version="1.1.1")]
        sessions[0]["adapter_id"] = "amp"
    elif k == 14: sessions = [session(n, agent="aider")]
    elif k == 15:
        sessions, filt = [session("a-one"), session("b-one", agent="test-b")], {"agent": "test-a"}
    elif k == 16:
        sessions, filt = [session("in", project="/p/in"), session("out", project="/p/out")], {"project": "/p/in"}
    elif k == 17:
        sessions = [session("before", started=T - 10000), session("inside", started=T + 1000), session("after", started=T + 10000)]
        filt = {"from": T, "to": T + 5000}
    elif k == 18:
        sessions = [session("yes", model="mx", status="working"), session("no", model="mx"), session("other-model", status="working")]
        filt = {"model": "mx", "statuses": ["working", "done"]}
    elif k == 19:
        sessions, pins, filt = [session("pinned"), session("plain")], ["pinned"], {"pinned": True}
    elif k == 21:
        sessions = [session("huge-a", "huge"), session("huge-b", "huge"), session("huge-c", "huge")]
    elif k == 22: sessions = claude_copy_case("prefix")
    elif k == 23: sessions = claude_copy_case("disjoint")
    elif k == 24: sessions = claude_copy_case("equal")
    elif k == 25: sessions = claude_copy_case("helper")
    return {"sessions": sessions, "removed": removed, "pins": pins, "filter": filt}

def unique(observations):
    out, seen = [], set()
    for o in observations:
        if o["id"] not in seen:
            seen.add(o["id"]); out.append(o)
    return out

def version_at_least(v, want=(1, 1, 1)):
    try: got = [int(x) for x in str(v or "").split(".")]
    except ValueError: return False
    return (got + [0, 0, 0])[:3] >= list(want)

def stream_metrics(observations):
    observations = unique(observations)
    if not observations: return "unknown", None, None
    sems = {o["semantics"] for o in observations}
    sem = sems.pop() if len(sems) == 1 else "unknown"
    answer = {}
    for key in ("input_tokens", "output_tokens"):
        values = [o[key] for o in observations if key in o]
        missing = any(key not in o for o in observations)
        if sem not in ("delta", "cumulative") or not values or (sem == "delta" and missing): answer[key] = None
        elif sem == "delta": answer[key] = sum(values)
        else:
            total = None
            fell = False
            for value in values:
                if total is not None and value < total: fell = True
                total = value
            answer[key] = None if fell else total
    return sem, answer["input_tokens"], answer["output_tokens"]

def clear_totals(s):
    sem, inp, out = stream_metrics(s["observations"])
    if s.get("adapter_id") == "amp" and not version_at_least(s.get("adapter_version", "1")): return "unknown", None, None
    return sem, inp, out

def own_usage_adapter(s):
    return (s.get("adapter_id", "test"), s.get("adapter_version", "1")) in OWN_USAGE_ADAPTERS

def same_print(a, b):
    return all(a.get(k) == b.get(k) for k in ("id", "role", "at", "text"))

def strict_prefix(shorter, longer):
    a, b = shorter.get("messages", []), longer.get("messages", [])
    return bool(a) and len(a) < len(b) and all(same_print(x, y) for x, y in zip(a, b))

def answer_key(m):
    if m.get("role") != "assistant": return None
    if m.get("id"): return ("id", m["id"])
    if m.get("at") is not None and m.get("text"):
        return ("words", m["at"], m["text"])
    return None

def choose_copy_owner(sessions, indexes):
    parents = []
    for child in indexes:
        for parent in indexes:
            if parent != child and sessions[child].get("parent_native") == sessions[parent]["native_id"]:
                parents.append(parent)
    if parents: return sorted(parents, key=lambda i: sessions[i]["native_id"])[0]
    strict = [i for i in indexes if all(j == i or strict_prefix(sessions[i], sessions[j]) for j in indexes)]
    if len(strict) == 1: return strict[0]
    return min(indexes, key=lambda i: (sessions[i].get("started_at") is None, sessions[i].get("started_at") or 0, sessions[i]["native_id"]))

def copy_decisions(sessions):
    indexes = [i for i, s in enumerate(sessions) if s.get("adapter_id") == "claude-code"]
    by_answer = {}
    for i in indexes:
        seen = set()
        for m in sessions[i].get("messages", []):
            key = answer_key(m)
            if key and key not in seen:
                seen.add(key)
                by_answer.setdefault(key, []).append((i, m))
    deductions, unknown_model = {}, set()
    for places in by_answer.values():
        first = {}
        for i, m in places:
            first.setdefault(i, m)
        if len(first) < 2: continue
        holders = sorted(first)
        model_owner = choose_copy_owner(sessions, holders)
        counted = []
        for i in holders:
            at = first[i].get("at")
            if at is not None and any(o.get("at") == at for o in sessions[i].get("observations", [])):
                counted.append(i)
            if (i != model_owner and sessions[i].get("model") == sessions[model_owner].get("model")
                    and (i in counted or not version_at_least(sessions[i].get("adapter_version", "1"), (1, 9, 2)))):
                unknown_model.add(sessions[i]["native_id"])
        if len(counted) < 2: continue
        owner = choose_copy_owner(sessions, counted)
        owner_at = first[owner].get("at")
        owner_amounts = [
            (o.get("input_tokens"), o.get("output_tokens"))
            for o in sessions[owner].get("observations", []) if o.get("at") == owner_at
        ]
        for i in counted:
            if i == owner: continue
            native = sessions[i]["native_id"]
            used = deductions.setdefault(native, set())
            at = first[i].get("at")
            candidates = [n for n, o in enumerate(sessions[i].get("observations", [])) if o.get("at") == at and n not in used]
            if not candidates: continue
            exact = [n for n in candidates if (sessions[i]["observations"][n].get("input_tokens"), sessions[i]["observations"][n].get("output_tokens")) in owner_amounts]
            if exact: used.add(exact[0])
    return deductions, unknown_model

def countable(s, deductions=()):
    sem, inp, out = clear_totals(s)
    if inp is None or out is None: return None, None
    for index in deductions:
        o = s["observations"][index]
        if "input_tokens" in o: inp = max(0, inp - o["input_tokens"])
        if "output_tokens" in o: out = max(0, out - o["output_tokens"])
    if s.get("parent_native") and not (sem == "delta" and own_usage_adapter(s)): return None, None
    return inp, out

def selected(s, f, pinned):
    start = s.get("started_at")
    return not (
        (f.get("agent") is not None and s["agent_id"] != f["agent"]) or
        (f.get("project") is not None and s.get("project_root") != f["project"]) or
        (f.get("status") is not None and s["status"] != f["status"]) or
        (f.get("statuses") is not None and s["status"] not in f["statuses"]) or
        (f.get("model") is not None and s.get("model") != f["model"]) or
        (f.get("from") is not None and not (start is not None and start >= f["from"])) or
        (f.get("to") is not None and not (start is not None and start <= f["to"])) or
        (f.get("pinned") is not None and (s["native_id"] in pinned) != f["pinned"])
    )

def add_safe(total, add):
    if total is None: return None
    value = total + add
    return value if value <= MAX_SAFE else None

def report(case):
    removed, pinned, filt = set(case.get("removed", [])), set(case.get("pins", [])), case.get("filter", {})
    sessions = [s for s in case["sessions"] if s["native_id"] not in removed]
    deductions, unknown_model = copy_decisions(sessions)
    rows, covered, total = {}, 0, 0
    for s in sessions:
        if not selected(s, filt, pinned): continue
        total += 1
        inp, out = countable(s, deductions.get(s["native_id"], ()))
        if inp is None or out is None: continue
        covered += 1
        model = None if s["native_id"] in unknown_model else s.get("model")
        key = (s["agent_id"], model)
        row = rows.setdefault(key, {"input_tokens": 0, "output_tokens": 0, "sessions": 0})
        row["sessions"] += 1
        row["input_tokens"] = add_safe(row["input_tokens"], inp)
        row["output_tokens"] = add_safe(row["output_tokens"], out)
    return {
        "rows": [
            {"agent_id": a, "model": m, "input_tokens": r["input_tokens"], "output_tokens": r["output_tokens"], "sessions": r["sessions"], "approximate": a == "aider"}
            for (a, m), r in sorted(rows.items(), key=lambda x: (x[0][0], x[0][1] or ""))
        ],
        "sessions_with_usage": covered, "sessions_total": total,
    }

def generate(root, count):
    root.mkdir(parents=True, exist_ok=True)
    for old in root.glob("*.json"): old.unlink()
    for i in range(count): (root / f"case-{i:03d}.json").write_text(json.dumps(one_case(i), indent=2))

def check(root):
    files = sorted(root.glob("case-*.json"))
    assert len(files) == 300, f"expected 300 archives, found {len(files)}"
    expected, seen = {}, set()
    for path in files:
        case = json.loads(path.read_text())
        expected[path.stem] = report(case)
        seen.update((s["agent_id"], s.get("parent_native") is not None) for s in case["sessions"])
    assert any(agent == "amp" for agent, _ in seen) and any(parent for _, parent in seen)
    (root / "expected.json").write_text(json.dumps(expected, indent=2, sort_keys=True))

def main():
    root, args = Path(sys.argv[1]), sys.argv[2:]
    if "--generate" in args: generate(root, int(args[args.index("--generate") + 1]))
    if "--check" in args: check(root)

if __name__ == "__main__":
    main()
