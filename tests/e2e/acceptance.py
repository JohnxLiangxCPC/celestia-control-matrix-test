"""Single-host fault injections. Run only with an isolated Compose database."""

from concurrent.futures import ThreadPoolExecutor, wait
from contextlib import contextmanager
import hashlib
import json
import os
import secrets
import subprocess
import time
import uuid

from review_http import review, sql
from single import BASE, DATA, ORG, client, metrics, request, revoke, token, Request


def eventually(check):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        if check():
            return
        time.sleep(0.1)
    raise AssertionError("Expected state did not arrive")


def revision(identity, current, operation, version, draft=None):
    body = {"reason": "synthetic drills", "confirm": True}
    if draft:
        body["draft"] = draft
    response = request(
        f"{BASE}/revisions/{version}/{operation}",
        identity,
        body,
        headers={"If-Match": f'"{current}"'},
    )
    number = response["revision"]
    assert number == current + 1
    eventually(
        lambda: request(f"{BASE}/revisions/{number}/status", identity)["applied"]
    )
    return number


def prepare(identity):
    sql("""
        INSERT INTO celestia.price_versions
        SELECT org_id,project_id,'cap-v1','capacity','mock-text','USD',
               now()-interval '1 day',now()+interval '30 days',0.0001,0,0
        FROM celestia.projects ON CONFLICT DO NOTHING
    """)
    scope = request(BASE + "/current", identity)
    draft = scope["draft"]
    draft["providers"]["capacity"] = draft["providers"]["local"]
    draft["routes"]["capacity"] = [
        dict(draft["routes"]["review"][0], provider="capacity", rate_id="cap-v1")
    ]
    draft["routes"]["lost-ack"] = draft["routes"]["review"]
    if not any(t["name"] == "github__lost_write" for t in draft["tools"]):
        draft["tools"].append(dict(draft["tools"][0], name="github__lost_write"))
    grants = ["model:capacity", "model:lost-ack", "tool:github__lost_write"]
    policy = draft["policies"][0]
    policy["allow"] = sorted(set(policy["allow"] + grants))
    previous = scope["revision"]
    latest = revision(identity, previous, "publish", previous + 1, draft)
    data = request(
        BASE + "/keys",
        identity,
        {
            "reason": "exercise fault fixtures",
            "principal": ORG,
            "permissions": policy["allow"],
            "expires_ms": int(time.time() + 900) * 1000,
            "confirm": True,
        },
        headers={"Idempotency-Key": str(uuid.uuid4())},
    )
    return previous, latest, data


def tenant(identity):
    other = "bbbbbbbb-0000-0000-0000-000000000000"
    identifier = uuid.uuid4()
    prefix = f"ct.{other}.{other}.{identifier}"
    key = prefix + "." + secrets.token_hex(32)
    verifier = hashlib.sha256(key.encode()).hexdigest()
    sql(f"""
       INSERT INTO celestia.api_keys(org_id,project_id,key_id,principal,prefix,verifier,permissions,expires_at)
       VALUES ('{other}','{other}','{identifier}','{other}','{prefix}',decode('{verifier}','hex'),
               ARRAY['model:review'],now()+interval '1 minute')
    """)
    try:
        n = metrics()["celestia_model_calls_total"]
        request(BASE.replace(ORG, other) + "/session", identity, expected=404)
        request("/v1/chat/completions", key, chat(), 404, {"x-org-id": ORG})
        assert metrics()["celestia_model_calls_total"] == n
    finally:
        sql(
            f"UPDATE celestia.api_keys SET revoked_at=now() WHERE key_id='{identifier}'"
        )
    print("E01 passed")


def chat(model="review"):
    return {"model": model, "messages": [{"role": "user", "content": "synthetic"}]}


@contextmanager
def paused_settlement():
    # Settlement inserts a usage event before locking budget windows.
    # Reservation transactions continue on the remaining pool connections.
    with subprocess.Popen(
        ["bash", "deploy/single/run.sh", "sql"],
        text=True,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
    ) as psql:
        try:
            psql.stdin.write(
                "BEGIN; SET LOCAL idle_in_transaction_session_timeout='30s'; "
                "LOCK celestia.usage_events IN ACCESS EXCLUSIVE MODE;\n\\echo locked\n"
            )
            psql.stdin.flush()
            assert psql.stdout.readline().strip() == "locked"
            yield
        finally:
            psql.communicate("ROLLBACK;\n", timeout=10)
            assert psql.returncode == 0


def cap(grant):
    identifier = str(uuid.UUID(grant["id"]))
    sql(f"""
      INSERT INTO celestia.budget_windows(org_id,project_id,rank,subject_id,starts_at,ends_at,currency,ceiling)
      VALUES ('{ORG}','{ORG}',2,'{identifier}',now()-interval '1 day',now()+interval '1 day','USD',1)
    """)

    def reserve(_):
        return request(
            "/v1/chat/completions", grant["key"], chat("capacity"), (200, 429)
        )

    with ThreadPoolExecutor(max_workers=100) as pool:
        with paused_settlement():
            futures = [pool.submit(reserve, n) for n in range(100)]
            eventually(lambda: sum(f.done() for f in futures) >= 90)
            assert sum(f.done() and f.result() == 429 for f in futures) == 90
            assert (
                sql(f"""SELECT held=1, spent=0, ceiling-held-spent>=0
                FROM celestia.budget_windows WHERE subject_id='{identifier}'""")
                == "t|t|t"
            )
        wait(futures)
        assert sum(f.result() == 200 for f in futures) == 10
    assert sql(f"""SELECT held=0,spent=1 FROM celestia.budget_windows
                  WHERE subject_id='{identifier}'""") == "t|t"
    print("E02 passed: 10 admitted, 90 denied, 1.00 held then posted")


def streaming(key):
    before = metrics()
    raw = json.dumps(dict(chat(), stream=True)).encode()
    with client.open(
        Request(
            DATA + "/v1/chat/completions",
            raw,
            {"Content-Type": "application/json", "Authorization": "Bearer " + key},
        ),
        timeout=10,
    ) as stream:
        assert b"hello" in stream.readline()
    eventually(
        lambda: metrics()["celestia_pending_reconciliation"]
        > before["celestia_pending_reconciliation"]
    )
    after = metrics()
    assert (
        after["celestia_model_calls_total"] == before["celestia_model_calls_total"] + 1
    )
    assert (
        after["celestia_stream_cancellations_total"]
        == before["celestia_stream_cancellations_total"] + 1
    )
    print("E03 passed")


def reconcile(identity):
    path = BASE + "/reconciliations"
    queue = request(path + "?filter=unassigned", identity)
    assert queue["counts"]["unassigned"] > 0
    item = queue["data"][0]
    target = path + "/" + item["id"]
    before = request(BASE + "/balances", identity)
    change = dict(
        assignee=ORG,
        next_action="verify_usage",
        due_in_minutes=60,
        reason="local drill",
        confirm=True,
    )
    headers = {"If-Match": '"0"'}
    saved = request(target, identity, change, headers=headers, method="PATCH")
    assert saved["version"] == 1
    request(target, identity, change, expected=412, headers=headers, method="PATCH")
    assert request(BASE + "/balances", identity) == before
    mine = request(path + "?filter=mine", identity)
    assert any(r["id"] == item["id"] and r["version"] == 1 for r in mine["data"])
    print("Pending ownership verified without changing balances")


def replay(key):
    response = request("/v1/chat/completions", key, chat("lost-ack"))
    identifier = str(uuid.UUID(response["id"]))
    assert sql(f"""
      SELECT count(*),sum(l.amount) FROM celestia.ledger_entries l
      JOIN celestia.reservations r USING (org_id,project_id,reservation_id)
      WHERE r.request_id='{identifier}' AND reason IS NULL
    """) == "1|0.003600000000"
    print("E04 passed")


def tools(key):
    meta = {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
    }
    message = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/list",
        "params": {"_meta": meta},
    }
    listing = request("/mcp/github", key, message)
    assert "github__merge_pr" not in json.dumps(listing)
    before = metrics()["celestia_tool_writes_total"]
    message.update(method="tools/call")
    message["params"].update(name="github__merge_pr", arguments={"pr": 7})
    request("/mcp/github", key, message, 403)
    assert metrics()["celestia_tool_writes_total"] == before
    identifier = str(uuid.uuid4())
    message["params"]["name"] = "github__lost_write"
    for _ in range(2):
        request("/mcp/github", key, message, 503, {"Idempotency-Key": identifier})
    assert metrics()["celestia_tool_writes_total"] == before + 1
    assert (
        sql(
            f"SELECT outcome FROM celestia.operations WHERE operation_id='{identifier}'"
        )
        == "unknown"
    )
    print("E05 E06 passed")
    meta["io.modelcontextprotocol/protocolVersion"] = "invalid"
    message["params"]["name"] = "github__read_pr"
    assert "error" in request("/mcp/github", key, message)
    before = metrics()["celestia_model_calls_total"]
    request("/v1/chat/completions", key, dict(chat(), unsupported=True), 400)
    assert metrics()["celestia_model_calls_total"] == before
    print("E12 passed")


def cancel(key):
    created = request(
        "/api/v1/tasks",
        key,
        {"agent_id": "review", "input": {"scenario": "cancel-race"}},
        202,
        {"Idempotency-Key": str(uuid.uuid4())},
    )
    task = str(uuid.UUID(created["task_id"]))
    path = "/api/v1/tasks/" + task
    assert request(path + "/cancel", key, {})["state"] == "completed"
    assert request(path, key)["state"] == "completed"
    assert (
        sql(
            f"SELECT count(*) FROM celestia.audit_events WHERE resource='{task}' AND action='task.stale'"
        )
        == "1"
    )
    print("E08 passed")


def main():
    if os.getenv("CELESTIA_DRILLS") != "1":
        raise SystemExit("Use a disposable CELESTIA_DRILLS=1 Compose stack")
    identity = token()
    tenant(identity)
    previous, latest, grant = prepare(identity)
    key = grant["key"]
    try:
        limited = request(
            BASE + "/keys",
            identity,
            {
                "reason": "capacity drill",
                "principal": ORG,
                "permissions": ["model:capacity"],
                "expires_ms": int(time.time() + 900) * 1000,
                "confirm": True,
            },
            headers={"Idempotency-Key": str(uuid.uuid4())},
        )
        try:
            cap(limited)
        finally:
            revoke(identity, limited["id"])
        streaming(key)
        reconcile(identity)
        replay(key)
        tools(key)
        cancel(key)
        review(identity, key)
    finally:
        revoke(identity, grant["id"])
        revision(identity, latest, "rollback", previous)
    request("/v1/models", key, expected=401)
    print("E09 passed")


if __name__ == "__main__":
    main()
