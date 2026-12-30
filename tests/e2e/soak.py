"""Run a 40-second smoke, five-hour hosted soak or 24-hour pre-launch soak."""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from decimal import Decimal
import json
import os
import time
import uuid
from admission import open_stream
from backup import ROOT, save, restore, inspect_db
from cluster import (
    CONTROL,
    LLM,
    AGENT,
    MCP,
    CHAT,
    TASK,
    TOOL,
    compose,
    ready,
    eventually,
    sql,
    token,
)
from single import request, issue, revoke

NODES = [
    f"{role}-{i}" for role in ("control", "llm", "mcp", "agent") for i in (1, 2)
] + ["database"]
KINDS = ["json", "stream", "tool", "task", "denied"]


def resources(name):
    # Inspect the main process only. The Docker host can expose a shared cgroup.
    fields = (
        compose("exec", "-T", name, "cat", "/proc/1/stat").rsplit(")", 1)[1].split()
    )
    return name, dict(
        cpu_ticks=int(fields[11]) + int(fields[12]),
        start=fields[19],
        rss_kib=int(fields[21]) * os.sysconf("SC_PAGE_SIZE") // 1024,
    )


def sample():
    with ThreadPoolExecutor(4) as pool:
        return dict(pool.map(resources, NODES))


def exercise(kind, key, i):
    if kind == "json":
        assert (
            request("/v1/chat/completions", key, CHAT, port=LLM[i])["usage"][
                "total_tokens"
            ]
            == 1200
        )
    elif kind == "stream":
        assert "[DONE]" in request(
            "/v1/chat/completions", key, dict(CHAT, stream=True), port=LLM[i]
        )
    elif kind == "tool":
        assert "result" in request("/mcp/github", key, TOOL, port=MCP[i])
    elif kind == "task":
        task = request(
            "/api/v1/tasks",
            key,
            TASK,
            202,
            {"Idempotency-Key": str(uuid.uuid4())},
            port=AGENT[i],
        )
        route = "/api/v1/tasks/" + task["task_id"] + "/cancel"
        assert request(route, key, {}, port=AGENT[1 - i])["state"] == "canceled"
    elif kind == "denied":
        hidden = dict(TOOL, params=dict(TOOL["params"], name="github__merge_pr"))
        request("/mcp/github", key, hidden, 403, port=MCP[i])
    else:
        assert kind == "disconnect"
        open_stream(key).close()


def run(smoke=False, five_hours=False):
    if not __debug__ or (smoke and five_hours):
        raise ValueError("select one profile and enable Python assertions")
    duration = 40 if smoke else 18000 if five_hours else 86400
    interval = 2 if smoke else 4
    prefix = "smoke" if smoke else "hosted" if five_hours else "soak"
    folder = ROOT / (prefix + "-" + uuid.uuid4().hex)
    folder.mkdir(mode=0o700)
    print("Evidence", folder.name, flush=True)
    eventually(ready)
    eventually(
        lambda: sql("SELECT count(*) FROM celestia.outbox WHERE sent_at IS NULL") == "0"
    )
    baseline = inspect_db()
    counts = Counter()
    samples = []
    events = folder / "requests.jsonl"
    start = time.monotonic()
    start_utc = int(time.time())
    check_at = rotate_at = start
    grant = None
    issued = 0
    n = 0
    try:
        with events.open("x", buffering=1) as log:
            while time.monotonic() - start < duration:
                now = time.monotonic()
                if now >= rotate_at:
                    identity = token()
                    if grant:
                        revoke(identity, grant["id"], port=CONTROL[1])
                    grant = issue(identity, port=CONTROL[0])
                    issued += 1
                    rotate_at = now + 2700
                if now >= check_at:
                    values = sample()
                    samples.append(values)
                    with (folder / "resources.jsonl").open("a") as output:
                        output.write(json.dumps([int(now - start), values]) + "\n")
                    check_at += 16 if smoke else 300
                    if len(samples) % 12 == 1:
                        print("Elapsed", int(now - start), dict(counts), flush=True)
                kind = "disconnect" if n % 900 == 10 else KINDS[n % len(KINDS)]
                before = time.monotonic()
                try:
                    exercise(kind, grant["key"], (n // len(KINDS)) % 2)
                    counts[kind] += 1
                    outcome = "ok"
                except (OSError, AssertionError, ValueError, KeyError) as failure:
                    counts["errors"] += 1
                    outcome = type(failure).__name__
                log.write(
                    json.dumps(
                        [
                            int(before - start),
                            kind,
                            outcome,
                            round(1000 * (time.monotonic() - before), 2),
                        ]
                    )
                    + "\n"
                )
                n += 1
                time.sleep(
                    max(
                        0,
                        min(start + duration, start + n * interval) - time.monotonic(),
                    )
                )
    finally:
        if grant:
            revoke(token(), grant["id"], port=CONTROL[1])
    elapsed = time.monotonic() - start
    checkpoint = save()
    _, restore_seconds = restore(checkpoint)
    final = inspect_db()
    posted = final["posted"] - baseline["posted"]
    pending = final["pending"] - baseline["pending"]
    spent = Decimal(final["spent"]) - Decimal(baseline["spent"])
    summary = dict(
        full=duration == 86400,
        duration_seconds=duration,
        issued=issued,
        revoked=final["revoked"] - baseline["revoked"],
        start_utc=start_utc,
        elapsed=elapsed,
        scheduled=n,
        counts=dict(counts),
        posted=posted,
        pending=pending,
        spent=str(spent),
        restore_seconds=restore_seconds,
        checkpoint=checkpoint.name,
        samples=len(samples),
        clock_ticks=os.sysconf("SC_CLK_TCK"),
    )
    (folder / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary), flush=True)
    assert elapsed >= duration and n == duration // interval
    assert issued == summary["revoked"]
    assert (
        posted == counts["json"] + counts["stream"]
        and spent == Decimal("0.0036") * posted
    )
    assert pending == counts["disconnect"] and all(counts[k] for k in KINDS)
    assert all(len({s[node]["start"] for s in samples}) == 1 for node in NODES)
    assert counts["errors"] == 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    profile = parser.add_mutually_exclusive_group()
    profile.add_argument("--smoke", action="store_true")
    profile.add_argument("--five-hours", action="store_true")
    run(**vars(parser.parse_args()))
