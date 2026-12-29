"""Global admission, owner loss and graceful shutdown in a disposable cluster."""

from concurrent.futures import ThreadPoolExecutor
import json
import time
import uuid
from urllib.request import Request

from cluster import (
    CONTROL,
    LLM,
    AGENT,
    MCP,
    CHAT,
    TASK,
    TOOL,
    compose,
    eventually,
    ready,
    sql,
    token,
)
from single import ORG, issue, revoke, request, client


def open_stream(key):
    path = f"http://127.0.0.1:{LLM[0]}/v1/chat/completions"
    stream = client.open(
        Request(
            path,
            json.dumps(dict(CHAT, stream=True)).encode(),
            {"Content-Type": "application/json", "Authorization": "Bearer " + key},
        ),
        timeout=15,
    )
    assert b"hello" in stream.readline()
    return stream


def lease():
    query = "SELECT node_id FROM celestia.job_leases WHERE job='recovery' AND expires_at>now()"
    node = sql(query)
    assert node in ("control-1", "control-2")
    other = 1 if node == "control-1" else 0
    start = time.monotonic()
    try:
        compose("stop", node)
        identity = token()
        grant = issue(identity, port=CONTROL[other])
        try:
            eventually(lambda: sql(query) == f"control-{other+1}", 15)
            for port in LLM:
                request("/v1/models", grant["key"], port=port)
            eventually(
                lambda: sql(
                    "SELECT count(*) FROM celestia.outbox WHERE sent_at IS NULL"
                )
                == "0",
                10,
            )
            print("Lease takeover and delivery in %.2fs" % (time.monotonic() - start))
        finally:
            revoke(identity, grant["id"], port=CONTROL[other])
    finally:
        compose("start", node)
        eventually(ready)


def tasks(key):
    route = "/api/v1/tasks"
    ids = [{"Idempotency-Key": str(uuid.uuid4())} for _ in range(20)]

    def create(i):
        return request(route, key, TASK, (202, 429), ids[i], port=AGENT[i % 2])

    with ThreadPoolExecutor(10) as pool:
        statuses = list(pool.map(create, range(20)))
    accepted = [i for i, s in enumerate(statuses) if s == 202]
    assert len(accepted) == 16, statuses
    for i in accepted:
        task = request(route, key, TASK, 202, ids[i], port=AGENT[1 - i % 2])
        request(route + "/" + task["task_id"] + "/cancel", key, {}, port=AGENT[i % 2])
    retried = request(route, key, TASK, 202, ids[statuses.index(429)], port=AGENT[0])
    request(route + "/" + retried["task_id"] + "/cancel", key, {}, port=AGENT[1])


def rates(grant):
    kid = str(uuid.UUID(grant["id"]))
    for action, count, tokens in (
        ("model", 119, 0),
        ("model", 1, 142800),
        ("tool", 119, 0),
    ):
        while time.time() % 60 > 54:
            time.sleep(1)
        sql(f"""INSERT INTO celestia.rate_windows VALUES
        ('{ORG}','{ORG}','{kid}','{action}',date_trunc('minute',now()),{count},{tokens})
        ON CONFLICT (org_id,project_id,key_id,action,window_start)
        DO UPDATE SET calls=excluded.calls,tokens=excluded.tokens""")

        def call(i):
            if action == "tool":
                return request(
                    "/mcp/github", grant["key"], TOOL, (200, 429), port=MCP[i]
                )
            return request(
                "/v1/chat/completions", grant["key"], CHAT, (200, 429), port=LLM[i]
            )

        with ThreadPoolExecutor(2) as pool:
            assert sorted(pool.map(call, range(2))) == [200, 429]


def run():
    eventually(ready)
    lease()
    identity = token()
    grant = issue(identity, port=CONTROL[0])
    try:
        tasks(grant["key"])
        try:
            with open_stream(grant["key"]) as stream:
                compose("stop", "llm-1")
                assert b"[DONE]" in stream.read()
        finally:
            compose("start", "llm-1")
            eventually(ready)
        rates(grant)
    finally:
        revoke(identity, grant["id"], port=CONTROL[1])
    print("Global task slots, RPM, TPM, tool rates and graceful SSE drain passed")


if __name__ == "__main__":
    run()
