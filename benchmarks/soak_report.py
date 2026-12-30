"""Validate a completed soak or smoke run, producing aggregate data only."""

import argparse
from collections import Counter, defaultdict
from decimal import Decimal
from hashlib import sha256
import json
import math
from pathlib import Path
import statistics


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def read_rows(path):
    return [json.loads(row) for row in path.read_text().splitlines()]


def calculate(folder, smoke=False, five_hours=False):
    totals = json.loads((folder / "summary.json").read_text())
    require(not (smoke and five_hours), "ambiguous evidence class")
    duration = 40 if smoke else 18000 if five_hours else 86400
    interval = 2 if smoke else 4
    # Old summaries predate the explicit duration. They can never count as hosted soaks.
    declared = totals.get("duration_seconds", 86400 if totals["full"] else 40)
    require(
        declared == duration and totals["full"] is (duration == 86400),
        "wrong evidence class",
    )
    if five_hours or "duration_seconds" in totals:
        require(
            totals["issued"] == totals["revoked"] == math.ceil(duration / 2700),
            "credential rotation mismatch",
        )
    events = read_rows(folder / "requests.jsonl")
    samples = read_rows(folder / "resources.jsonl")
    require(
        totals["elapsed"] >= duration
        and len(events) == totals["scheduled"] == duration // interval,
        "incomplete schedule",
    )
    require(
        len(samples) == totals["samples"]
        and len(samples) >= (2 if smoke else 59 if five_hours else 280),
        "insufficient process data",
    )
    require(
        samples[0][0] < 10 and samples[-1][0] >= duration - (25 if smoke else 360),
        "incomplete sampling period",
    )
    counts = Counter()
    paths = defaultdict(list)
    previous = 0
    for i, (at, kind, status, elapsed) in enumerate(events):
        expected = (
            "disconnect"
            if i % 900 == 10
            else ("json", "stream", "tool", "task", "denied")[i % 5]
        )
        require(
            previous <= at < duration
            and kind == expected
            and (smoke or abs(at - i * interval) <= 30),
            "out-of-order traffic or wrong mix",
        )
        require(
            status == "ok" and elapsed >= 0 and math.isfinite(elapsed),
            "unexpected transaction outcome",
        )
        previous = at
        paths[kind].append(elapsed)
        counts[kind] += 1
    require(
        events[-1][0] >= duration - interval - 1 and counts == totals["counts"],
        "missing final requests or count mismatch",
    )
    require(
        totals["posted"] == counts["stream"] + counts["json"]
        and totals["pending"] == counts["disconnect"],
        "accounting mismatch",
    )
    require(
        Decimal(totals["spent"]) == Decimal("0.0036") * totals["posted"],
        "unexpected ledger total",
    )
    require(0 < totals["restore_seconds"] <= 180, "restore outside drill objective")
    latencies = {}
    for kind, times in paths.items():
        ordered = sorted(times)
        latencies[kind] = {
            f"p{q}": ordered[math.ceil(len(times) * q / 100) - 1] for q in (50, 95, 99)
        }
    nodes = {}
    width = 1 if smoke else 12
    elapsed = samples[-1][0] - samples[0][0]
    require(
        all(
            0 < b[0] - a[0] < (30 if smoke else 360)
            for a, b in zip(samples, samples[1:])
        ),
        "resource sampling gap",
    )
    for node in samples[0][1]:
        values = [s[1][node] for s in samples]
        require(len({v["start"] for v in values}) == 1, "process restarted")
        require(
            all(a["cpu_ticks"] <= b["cpu_ticks"] for a, b in zip(values, values[1:])),
            "CPU counter regressed",
        )
        rss = [v["rss_kib"] for v in values]
        nodes[node] = dict(
            peak_kib=max(rss),
            early_median_kib=statistics.median(rss[:width]),
            late_median_kib=statistics.median(rss[-width:]),
            average_cores=round(
                (values[-1]["cpu_ticks"] - values[0]["cpu_ticks"])
                / totals["clock_ticks"]
                / elapsed,
                6,
            ),
        )
    require(
        set(nodes)
        == {
            f"{role}-{i}" for role in ("llm", "mcp", "agent", "control") for i in (1, 2)
        }
        | {"database"},
        "unexpected process inventory",
    )
    fields = (
        "full",
        "start_utc",
        "elapsed",
        "scheduled",
        "counts",
        "posted",
        "pending",
        "spent",
        "restore_seconds",
        "samples",
    )
    return dict(
        **{k: totals[k] for k in fields},
        duration_seconds=duration,
        revoked=totals.get("revoked"),
        main_processes=nodes,
        transaction_ms=latencies,
        sha256={
            name: sha256((folder / name).read_bytes()).hexdigest()
            for name in ("summary.json", "requests.jsonl", "resources.jsonl")
        },
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("folder", type=Path)
    profile = parser.add_mutually_exclusive_group()
    profile.add_argument("--smoke", action="store_true")
    profile.add_argument("--five-hours", action="store_true")
    args = parser.parse_args()
    report = calculate(**vars(args))
    print(json.dumps(report, sort_keys=True, indent=2))
    if args.five_hours:
        import os

        if os.getenv("GITHUB_ACTIONS") == "true":
            # Only aggregate, validated numeric fields leave the ephemeral runner.
            metrics = {
                k: report[k]
                for k in (
                    "elapsed",
                    "scheduled",
                    "posted",
                    "pending",
                    "revoked",
                    "samples",
                    "restore_seconds",
                )
            }
            print(
                "::notice title=Hosted stability::"
                + json.dumps(metrics, separators=(",", ":"))
            )
            with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
                summary.write("## Five-hour synthetic stability\n\n")
                for key, value in metrics.items():
                    summary.write(f"- {key} = {value}\n")
                summary.write(
                    "\n| Process | Early RSS KiB | Late RSS KiB | Peak KiB | Average cores |\n|---|---:|---:|---:|---:|\n"
                )
                for name, v in sorted(report["main_processes"].items()):
                    summary.write(
                        f"| {name} | {v['early_median_kib']} | {v['late_median_kib']} | {v['peak_kib']} | {v['average_cores']} |\n"
                    )
