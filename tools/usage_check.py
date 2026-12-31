#!/usr/bin/env python3
"""Independent checker for Armillary's cross-session usage report.

With --generate it writes deterministic invented transcript archives. With --check it reads those
transcripts (never the Rust archive) and writes the report it expects. The aggregation rules are
written out here a second time on purpose: cumulative means neighbouring differences, delta means
steps, unknown or partially missing data is not counted as if it were precise, and a continuation
that shares parent messages starts from the parent's total at the continuation point.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import random
import sys
from pathlib import Path

BASE = 1_791_504_000_000
HOUR = 3_600_000
DAY = 86_400_000
MAX_SAFE = 9_007_199_254_740_991


def obs(event, semantics, input_tokens, output_tokens, at):
    return {
        "id": event,
        "semantics": semantics,
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "at": at,
    }


def msg(native, at, text):
    return {"id": native, "at": at, "role": "user", "text": text}


def session(native, agent, project, model, started, ended, observations, messages, parent=None, rewrite_prefix=0):
    return {
        "native_id": native,
        "agent_id": agent,
        "project_root": project,
        "model": model,
        "status": "done" if ended is not None else "working",
        "started_at": started,
        "ended_at": ended,
        "parent_native": parent,
        "rewrite_prefix": rewrite_prefix,
        "messages": messages,
        "observations": observations,
    }


def ordinary(kind, native, rng, agent, project, model):
    start = BASE + rng.randrange(0, 36) * HOUR + rng.randrange(0, 50) * 60_000
    count = rng.randrange(1, 5)
    both = rng.randrange(10) < 8
    observations = []
    messages = []
    total_in = rng.randrange(20, 160)
    total_out = rng.randrange(3, 40)
    for n in range(count):
        at = start + n * rng.randrange(5, 15) * HOUR
        event = f"{native}-u{n}"
        if kind == "delta":
            inp = rng.randrange(20, 200) if both or n % 2 == 0 else None
            out = rng.randrange(3, 50) if both or n % 2 == 1 else None
        else:
            total_in += rng.randrange(20, 200)
            total_out += rng.randrange(3, 50)
            inp = total_in if both or n % 2 == 0 else None
            out = total_out if both or n % 2 == 1 else None
        observations.append(obs(event, kind, inp, out, at))
        messages.append(msg(f"{native}-m{n}", at, f"message {n}"))
    return session(native, agent, project, model, start, observations[-1]["at"], observations, messages)


def filler(native, rng, number):
    agent = ["test-a", "test-b"][rng.randrange(2)]
    project = [None, "/p/alpha", "/p/beta"][rng.randrange(3)]
    model = [None, "model-x", "model-y"][rng.randrange(3)]
    return ordinary("delta" if number % 2 == 0 else "cumulative", native, rng, agent, project, model)


def make_case(number):
    rng = random.Random(71_000_000 + number * 97_531)
    pattern = number % 13
    sessions = []
    removed = []

    if pattern == 0:
        # A rewritten delta transcript: the first import is a prefix, the final transcript is complete.
        s = ordinary("delta", "rewrite", rng, "test-a", "/p/alpha", "model-x")
        s["rewrite_prefix"] = max(1, len(s["observations"]) - 1)
        sessions.append(s)
    elif pattern == 1:
        # A cumulative stream spanning midnight in at least some common time zones.
        start = BASE + 20 * HOUR
        observations = [
            obs("mid-u0", "cumulative", 100, 10, start),
            obs("mid-u1", "cumulative", 180, 18, start + 3 * HOUR),
            obs("mid-u2", "cumulative", 330, 33, start + 6 * HOUR),
        ]
        messages = [msg(f"mid-m{n}", o["at"], f"midnight {n}") for n, o in enumerate(observations)]
        sessions.append(session("midnight", "test-a", "/p/alpha", "model-x", start, observations[-1]["at"], observations, messages))
    elif pattern == 2:
        s = ordinary("delta", "unknown", rng, "test-a", "/p/alpha", "model-x")
        for o in s["observations"]:
            o["semantics"] = "unknown"
        sessions.append(s)
    elif pattern == 3:
        start = BASE + rng.randrange(48) * HOUR
        sessions.append(session("none", "test-a", "/p/alpha", "model-x", start, start + HOUR, [], [msg("none-m0", start, "no usage")]))
    elif pattern == 4:
        s = ordinary("delta", "undated", rng, "test-a", "/p/alpha", "model-x")
        s["observations"][0]["at"] = None
        sessions.append(s)
    elif pattern == 5:
        s = ordinary("delta", "inconsistent", rng, "test-a", "/p/alpha", "model-x")
        if len(s["observations"]) == 1:
            s["observations"].append(obs("inconsistent-u1", "delta", 40, 4, s["observations"][0]["at"] + HOUR))
        s["observations"][0]["output_tokens"] = None
        sessions.append(s)
    elif pattern in (6, 7):
        start = BASE + (number % 5) * DAY + 8 * HOUR
        parent_observations = [
            obs("parent-u0", "cumulative", 100, 10, start),
            obs("parent-u1", "cumulative", 200, 20, start + HOUR),
            obs("parent-u2", "cumulative", 350, 35, start + 10 * HOUR),
        ]
        parent_messages = [
            msg("shared-m0", start, "shared zero"),
            msg("shared-m1", start + HOUR, "shared one"),
            msg("parent-later", start + 10 * HOUR, "parent later"),
        ]
        sessions.append(session("parent", "test-a", "/p/alpha", "model-x", start, start + 10 * HOUR, parent_observations, parent_messages))
        if pattern == 6:
            child_observations = [
                obs("fork-u0", "cumulative", 220, 22, start + 3 * HOUR),
                obs("fork-u1", "cumulative", 280, 28, start + 27 * HOUR),
            ]
            child_messages = [
                msg("shared-m0", start, "shared zero"),
                msg("shared-m1", start + HOUR, "shared one"),
                msg("fork-own", start + 3 * HOUR, "fork own"),
            ]
            sessions.append(session("fork", "test-a", "/p/alpha", "model-x", start + 150 * 60_000, child_observations[-1]["at"], child_observations, child_messages, parent="parent"))
        else:
            child_observations = [
                obs("sub-u0", "cumulative", 15, 2, start + 3 * HOUR),
                obs("sub-u1", "cumulative", 45, 7, start + 27 * HOUR),
            ]
            child_messages = [msg("sub-m0", start + 3 * HOUR, "subagent own")]
            sessions.append(session("subagent", "test-b", "/p/alpha", "model-y", start + 150 * 60_000, child_observations[-1]["at"], child_observations, child_messages, parent="parent"))
    elif pattern == 8:
        s = ordinary("delta", "removed", rng, "test-a", "/p/alpha", "model-x")
        sessions.append(s)
        removed.append("removed")
    elif pattern == 9:
        s = ordinary("delta", "mixed", rng, "test-a", "/p/alpha", "model-x")
        s["observations"][0]["semantics"] = "cumulative"
        sessions.append(s)
    elif pattern == 10:
        sessions.append(ordinary("delta", "dim-a", rng, "test-a", "/p/alpha", "model-x"))
        sessions.append(ordinary("delta", "dim-b", rng, "test-b", "/p/beta", "model-y"))
    elif pattern == 11:
        # The first running total is only known after midnight. Its pre-midnight part cannot be split
        # honestly; later neighbouring increments still can.
        start = BASE + 20 * HOUR
        observations = [
            obs("late-u0", "cumulative", 100, 10, start + 5 * HOUR),
            obs("late-u1", "cumulative", 150, 15, start + 8 * HOUR),
        ]
        messages = [msg(f"late-m{n}", o["at"], f"late {n}") for n, o in enumerate(observations)]
        sessions.append(session("late-cumulative", "test-a", "/p/alpha", "model-x", start, observations[-1]["at"], observations, messages))
    elif pattern == 12:
        # The child is filtered by a model its parent does not have. The baseline still has to come
        # from the parent, or the inherited running total is counted as child use.
        start = BASE + (number % 5) * DAY + 8 * HOUR
        parent_observations = [
            obs("split-parent-u0", "cumulative", 100, 10, start),
            obs("split-parent-u1", "cumulative", 200, 20, start + HOUR),
            obs("split-parent-u2", "cumulative", 350, 35, start + 10 * HOUR),
        ]
        parent_messages = [
            msg("split-shared-m0", start, "shared zero"),
            msg("split-shared-m1", start + HOUR, "shared one"),
            msg("split-parent-later", start + 10 * HOUR, "parent later"),
        ]
        sessions.append(session("split-parent", "test-a", "/p/alpha", "model-x", start, start + 10 * HOUR, parent_observations, parent_messages))
        child_observations = [
            obs("split-child-u0", "cumulative", 220, 22, start + 3 * HOUR),
            obs("split-child-u1", "cumulative", 280, 28, start + 27 * HOUR),
        ]
        child_messages = [
            msg("split-shared-m0", start, "shared zero"),
            msg("split-shared-m1", start + HOUR, "shared one"),
            msg("split-child-own", start + 3 * HOUR, "child own"),
        ]
        sessions.append(session("split-child", "test-b", "/p/alpha", "model-y", start + 150 * 60_000, child_observations[-1]["at"], child_observations, child_messages, parent="split-parent"))
    else:
        # A falling cumulative stream is ambiguous, not negative use.
        start = BASE + rng.randrange(48) * HOUR
        observations = [
            obs("fall-u0", "cumulative", 100, 10, start),
            obs("fall-u1", "cumulative", 180, 18, start + HOUR),
            obs("fall-u2", "cumulative", 90, 20, start + 2 * HOUR),
        ]
        messages = [msg(f"fall-m{n}", o["at"], f"fall {n}") for n, o in enumerate(observations)]
        sessions.append(session("falling", "test-a", "/p/alpha", "model-x", start, observations[-1]["at"], observations, messages))

    fillers = 1 + number % 3
    for n in range(fillers):
        sessions.append(filler(f"fill-{number}-{n}", rng, number + n))

    mode = number % 5
    filt = {"agent": None, "project": None, "model": None, "status": None, "pinned": None, "from": None, "to": None}
    if mode == 1:
        filt["agent"] = "test-a"
    elif mode == 2:
        filt["project"] = "/p/alpha"
    elif mode == 3:
        filt["model"] = "model-x"
    elif mode == 4:
        filt["from"] = BASE + 8 * HOUR + (number % 4) * DAY
        filt["to"] = filt["from"] + 30 * HOUR
    if pattern == 12:
        filt.clear()
        filt.update({"agent": None, "project": None, "model": "model-y", "status": None, "pinned": None, "from": None, "to": None})
    return {"case": number, "filter": filt, "removed": removed, "sessions": sessions}


def local_day(at):
    return dt.datetime.fromtimestamp(at / 1000).date().isoformat()


def in_time(at, filt):
    return (filt.get("from") is None or at >= filt["from"]) and (filt.get("to") is None or at <= filt["to"])


def session_in_view(s, filt):
    if filt.get("from") is None and filt.get("to") is None:
        return True
    if any(o.get("at") is not None and in_time(o["at"], filt) for o in s["observations"]):
        return True
    start = s.get("started_at")
    end = s.get("ended_at") if s.get("ended_at") is not None else start
    if start is not None and end is not None:
        return (filt.get("from") is None or end >= filt["from"]) and (filt.get("to") is None or start <= filt["to"])
    if start is not None:
        return filt.get("to") is None or start <= filt["to"]
    return False


def consistent(observations, key):
    seen = None
    for o in observations:
        present = o.get(key) is not None
        if seen is None:
            seen = present
        elif seen != present:
            return False
    return True


def monotonic(observations, baseline, key):
    before = baseline
    for o in observations:
        now = o.get(key)
        if now is not None:
            if before is not None and now < before:
                return False
            before = now
    return True


def baseline_at(parent, fork_at):
    baseline = {"input_tokens": None, "output_tokens": None}
    for o in parent["observations"]:
        if o.get("at") is not None and o["at"] <= fork_at:
            for key in baseline:
                if o.get(key) is not None:
                    baseline[key] = o[key]
    return baseline


def increments(s, sessions_by_native):
    observations = s["observations"]
    if not observations:
        return []
    semantics = {o.get("semantics") for o in observations}
    if len(semantics) != 1 or semantics.pop() not in ("delta", "cumulative"):
        return []
    semantics = observations[0]["semantics"]
    if any(o.get("at") is None for o in observations):
        return []

    baseline = {"input_tokens": None, "output_tokens": None}
    if semantics == "cumulative" and s.get("parent_native") in sessions_by_native:
        parent = sessions_by_native[s["parent_native"]]
        parent_semantics = {o.get("semantics") for o in parent["observations"]}
        child_first = s["messages"][0].get("id") if s["messages"] else None
        parent_first = parent["messages"][0].get("id") if parent["messages"] else None
        if child_first is not None and child_first == parent_first and parent_semantics == {"cumulative"}:
            baseline = baseline_at(parent, observations[0]["at"])

    input_known = consistent(observations, "input_tokens")
    output_known = consistent(observations, "output_tokens")
    if semantics == "delta":
        return [
            {
                "at": o["at"],
                "input_tokens": o.get("input_tokens") if input_known else None,
                "output_tokens": o.get("output_tokens") if output_known else None,
            }
            for o in observations
        ]

    input_known = input_known and monotonic(observations, baseline["input_tokens"], "input_tokens")
    output_known = output_known and monotonic(observations, baseline["output_tokens"], "output_tokens")
    previous = dict(baseline)
    out = []
    for index, o in enumerate(observations):
        inc = {"at": o["at"], "input_tokens": None, "output_tokens": None}
        first_day_known = index != 0 or (
            s.get("started_at") is not None and local_day(s["started_at"]) == local_day(o["at"])
        )
        for key, known in (("input_tokens", input_known), ("output_tokens", output_known)):
            now = o.get(key)
            if now is not None:
                before = previous.get(key)
                step = now - before if before is not None else now
                # The first value of an independent running total can straddle midnight without saying
                # how. Count it only when the session is known to have started that same local day.
                if index == 0 and before is None and not first_day_known and step != 0:
                    step = None
                inc[key] = step
                previous[key] = now
        if not input_known:
            inc["input_tokens"] = None
        if not output_known:
            inc["output_tokens"] = None
        out.append(inc)
    return out


def expected(case):
    filt = case["filter"]
    removed = set(case["removed"])
    sessions = []
    for s in case["sessions"]:
        if s["native_id"] in removed:
            continue
        if filt.get("agent") is not None and s["agent_id"] != filt["agent"]:
            continue
        if filt.get("project") is not None and s.get("project_root") != filt["project"]:
            continue
        if filt.get("model") is not None and s.get("model") != filt["model"]:
            continue
        if filt.get("status") is not None and s.get("status") != filt["status"]:
            continue
        sessions.append(s)
    # A continuation baseline is not part of the answer's filter. A child whose model or agent is
    # selected still inherited the parent's running total even when the parent itself is filtered out.
    sessions_by_native = {s["native_id"]: s for s in case["sessions"] if s["native_id"] not in removed}

    rows = {}
    counted = set()
    total = 0
    for s in sessions:
        if not session_in_view(s, filt):
            continue
        total += 1
        session_counted = False
        for inc in increments(s, sessions_by_native):
            if not in_time(inc["at"], filt):
                continue
            if inc["input_tokens"] is None and inc["output_tokens"] is None:
                continue
            key = (local_day(inc["at"]), s.get("project_root"), s["agent_id"], s.get("model"))
            row = rows.setdefault(key, {"input_tokens": None, "output_tokens": None, "sessions": set()})
            for token_key in ("input_tokens", "output_tokens"):
                if inc[token_key] is not None:
                    value = (row[token_key] or 0) + inc[token_key]
                    row[token_key] = value if value <= MAX_SAFE else None
            row["sessions"].add(s["native_id"])
            session_counted = True
        if session_counted:
            counted.add(s["native_id"])

    def sort_key(item):
        (day, project, agent, model), _row = item
        return (day, project is not None, project or "", agent, model is not None, model or "")

    out_rows = []
    total_input = None
    total_output = None
    for (day, project, agent, model), row in sorted(rows.items(), key=sort_key):
        for token_key, total_name in (("input_tokens", "input"), ("output_tokens", "output")):
            if row[token_key] is not None:
                if token_key == "input_tokens":
                    total_input = (total_input or 0) + row[token_key]
                else:
                    total_output = (total_output or 0) + row[token_key]
        out_rows.append(
            {
                "day": day,
                "project_root": project,
                "agent_id": agent,
                "model": model,
                "input_tokens": row["input_tokens"],
                "output_tokens": row["output_tokens"],
                "sessions": len(row["sessions"]),
            }
        )
    with_usage = len(counted)
    return {
        "rows": out_rows,
        "input_tokens": total_input,
        "output_tokens": total_output,
        "sessions_with_usage": with_usage,
        "sessions_total": total,
        "sessions_without_usage": max(0, total - with_usage),
    }


def generate(root, count):
    root.mkdir(parents=True, exist_ok=True)
    for number in range(count):
        case = make_case(number)
        (root / f"case-{number:03}.json").write_text(json.dumps(case, indent=2, sort_keys=True) + "\n")


def check(root):
    out = {}
    for path in sorted(root.glob("case-*.json")):
        case = json.loads(path.read_text())
        out[path.stem] = expected(case)
    (root / "expected.json").write_text(json.dumps(out, indent=2, sort_keys=True) + "\n")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("--generate", type=int)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    if args.generate is not None:
        generate(args.root, args.generate)
    if args.check:
        check(args.root)
    if args.generate is None and not args.check:
        parser.error("choose --generate or --check")


if __name__ == "__main__":
    main()
