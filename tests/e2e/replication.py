"""E11 and matched HTTP transactions on independent synthetic databases."""

from concurrent.futures import ThreadPoolExecutor
import uuid
import subprocess
import single
from admission import open_stream
from cluster import (
    CONTROL,
    LLM,
    MCP,
    AGENT,
    CHAT,
    TASK,
    TOOL,
    compose,
    ready,
    eventually,
    sql,
    token,
)
from single import ORG, issue, request, revoke


def single_sql(query):
    return subprocess.check_output(
        ["bash", "deploy/single/run.sh", "sql"],
        input="\\pset tuples_only on\n\\pset format unaligned\n" + query + ";\n",
        text=True,
    ).strip()


def compare(replica):
    if replica:
        admin, model, tools, agent = CONTROL[0], LLM[0], MCP[1], AGENT[0]
        identity = token()
        db = sql
    else:
        admin = model = tools = agent = None
        identity = single.token()
        db = single_sql
    grant = issue(identity, port=admin)
    key = grant["key"]
    kid = str(uuid.UUID(grant["id"]))
    try:
        name = request("/v1/models", key, port=model)["data"][0]["id"]
        marker = "sk-" + "x" * 32
        blocked = "SELECT COUNT(*) FROM celestia.audit_events WHERE action='input.blocked' AND changes::jsonb=jsonb_build_object('rule','credential')"
        before = int(db(blocked))
        request(
            "/v1/chat/completions",
            key,
            dict(CHAT, messages=[dict(role="user", content=marker)]),
            403,
            port=model,
        )
        request(
            "/mcp/github",
            key,
            dict(TOOL, params=dict(TOOL["params"], arguments={"pr": marker})),
            403,
            port=tools,
        )
        assert int(db(blocked)) == before + 2
        usage = request("/v1/chat/completions", key, CHAT, port=model)["usage"][
            "total_tokens"
        ]
        stream = request(
            "/v1/chat/completions", key, dict(CHAT, stream=True), port=model
        )
        tool = request("/mcp/github", key, TOOL, port=tools)["result"]["content"][0][
            "text"
        ]
        task = request(
            "/api/v1/tasks",
            key,
            TASK,
            202,
            {"Idempotency-Key": str(uuid.uuid4())},
            port=agent,
        )
        end = request(
            "/api/v1/tasks/" + task["task_id"] + "/cancel", key, {}, port=agent
        )["state"]
        ledger = db(
            f"""SELECT count(*)=2 AND sum(amount)=0.0072 AND count(DISTINCT reservation_id)=2
        FROM celestia.reservations JOIN celestia.ledger_entries USING(org_id,project_id,reservation_id)
        WHERE key_id='{kid}' AND state='posted'"""
        )
    finally:
        revoke(identity, grant["id"], port=admin)
    request("/v1/models", key, expected=401, port=model)
    return (name, usage, "[DONE]" in stream, tool, end, ledger)


def restart():
    identity = token()
    grant = issue(identity, port=CONTROL[0])
    kid = str(uuid.UUID(grant["id"]))
    key = grant["key"]
    try:
        sql(
            f"""INSERT INTO celestia.budget_windows
        (org_id,project_id,rank,subject_id,starts_at,ends_at,currency,ceiling)
        VALUES ('{ORG}','{ORG}',2,'{kid}',now()-interval '1 day',now()+interval '1 day','USD',0.036)"""
        )
        try:
            with open_stream(key):
                compose("kill", "-s", "SIGKILL", "llm-1")
            assert (
                sql(f"SELECT state FROM celestia.reservations WHERE key_id='{kid}'")
                == "dispatched"
            )
        finally:
            compose("start", "llm-1")
            eventually(ready)

        def compete(i):
            return request(
                "/v1/chat/completions", key, CHAT, (200, 429), port=LLM[i % 2]
            )

        with ThreadPoolExecutor(16) as pool:
            statuses = list(pool.map(compete, range(100)))
        assert statuses.count(200) == 9 and statuses.count(429) == 91
        assert sql(f"""SELECT held=0.0036 AND spent=0.0324 AND spent+held=ceiling
            FROM celestia.budget_windows WHERE rank=2 AND subject_id='{kid}'""") == "t"
        eventually(
            lambda: sql(
                f"""SELECT count(*)=10 AND count(*) FILTER (WHERE state='pending')=1
                AND count(*) FILTER (WHERE state='posted')=9
                FROM celestia.reservations WHERE key_id='{kid}'"""
            )
            == "t"
        )
        assert (
            sql(
                f"""SELECT count(*)=9 AND count(DISTINCT reservation_id)=9 AND sum(amount)=0.0324
        FROM celestia.reservations JOIN celestia.ledger_entries USING(org_id,project_id,reservation_id)
        WHERE key_id='{kid}'"""
            )
            == "t"
        )
    finally:
        revoke(identity, grant["id"], port=CONTROL[1])
    print("E11: one interrupted hold, nine charges, 91 budget denials, total USD 0.036")


if __name__ == "__main__":
    eventually(ready)
    integrated = compare(False)
    assert integrated == (
        "review",
        1200,
        True,
        "Synthetic PR changes documentation",
        "canceled",
        "t",
    )
    assert compare(True) == integrated
    print(
        "Matched model, usage, SSE completion, tool result, task cancellation, charge and revocation"
    )
    restart()
