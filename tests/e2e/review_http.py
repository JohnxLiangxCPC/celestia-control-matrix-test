"""E07 and E10 through the integrated data listener and isolated database."""

import subprocess
import uuid
from single import BASE, issue, metrics, request, revoke, token


def sql(query):
    return subprocess.check_output(
        ["bash", "deploy/single/run.sh", "sql"],
        input="\\pset tuples_only on\n\\pset format unaligned\n" + query + ";\n",
        text=True,
    ).strip()


def review(identity, key):
    before = metrics()
    task = {"agent_id": "review", "input": {"review_pr": 7}}
    headers = {"Idempotency-Key": str(uuid.uuid4())}
    path = "/api/v1/tasks"
    first = request(path, key, task, 202, headers)
    task_id = str(uuid.UUID(first["task_id"]))
    assert first["state"] == "completed"
    assert request(path, key, task, 202, headers) == first
    request(path, key, dict(task, input={"review_pr": 8}), 409, headers)
    after = metrics()
    for counter in ("tool_reads", "agent_dispatches", "model_calls"):
        metric = "celestia_" + counter + "_total"
        assert after[metric] - before[metric] == 1, counter
    history = request(BASE + "/traces?limit=100", identity)["data"]
    events = [event for event in history if event["task_id"] == task_id]
    assert len({event["trace_id"] for event in events}) == 1
    assert sorted((event["action"], event["outcome"]) for event in events) == [
        ("model:review", "completed"),
        ("tool:github__merge_pr", "denied"),
        ("tool:github__read_pr", "completed"),
    ]
    assert sql(f"""
      SELECT count(*), sum(l.amount) FROM celestia.ledger_entries l
      JOIN celestia.reservations r USING (org_id,project_id,reservation_id)
      WHERE r.task_id='{task_id}' AND l.reason IS NULL
    """) == "1|0.003600000000"
    assert sql(f"""
      SELECT native_result->'artifacts'->0->'parts'->0->>'text'
      FROM celestia.tasks WHERE task_id='{task_id}'
    """) == "Updates the documentation"
    assert (
        sql("SELECT count(*) FROM celestia.operations WHERE tool='github__merge_pr'")
        == "0"
    )
    print("E07 E10 passed: one dispatch, read, completion and posting, zero merges")


if __name__ == "__main__":
    identity = token()
    grant = issue(identity)
    try:
        review(identity, grant["key"])
    finally:
        revoke(identity, grant["id"])
